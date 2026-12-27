//! Cards that ask for approval, and telling people how it ended.
//!
//! A card shows everything that will happen, then a last message with the buttons. Only that last one
//! changes, so whoever approves second reads the same content as the first.

use crate::{
    App, Caller, Feature,
    command::{Answer, ButtonCall, ButtonHandler, ButtonSpec, FormCall},
    jobs::{JobHandler, JobSpec, Runner, When},
    tool::Effect,
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::{ActionState, ApprovalRule},
    form::Form,
    ids::{ActionId, ChannelId, GuildId, UserId},
    output::{Button, ButtonId, ButtonStyle, Link, Message},
    ports::discord::{Attachment, ChannelPlace, Destination, MessageRef},
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ActionRecord, Approval, ClaimedJob, Nonce, ProposedAction, Setting};
use jiff::SignedDuration;
use serde_json::Value;

/// Where cards go that a second person has to approve. While it is unset, they stay in the channel
/// where someone asked. Change it with [`App::set_approvals_channel`].
pub const APPROVALS_CHANNEL: Setting<Option<ChannelId>> =
    Setting::new("approvals_channel").logged();

const NAME: &str = "confirmations";
const APPROVE: &str = "approve";
const EDIT: &str = "edit";
const SKIP: &str = "skip";

/// Whoever pressed the button is being told right now, so the job leaves it alone.
const BEING_TOLD: SignedDuration = SignedDuration::from_mins(1);
/// Older news is no use to anyone.
const STILL_NEWS: SignedDuration = SignedDuration::from_hours(24);
/// How long the exact content of an action is kept after it ended.
const CONTENT_KEPT: SignedDuration = SignedDuration::from_hours(30 * 24);

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Confirmations)]
}

struct Confirmations;

impl Feature for Confirmations {
    fn name(&self) -> &'static str {
        NAME
    }

    fn buttons(&self) -> Option<ButtonSpec> {
        // For everyone, because the action's own rule says who may approve it.
        Some(ButtonSpec { access: AccessLevel::Guest, handler: Box::new(Card) })
    }

    fn jobs(&self) -> Vec<JobSpec> {
        let job = |name, minutes, handler| JobSpec {
            name,
            when: When::Every(Schedule::Minutes { minutes }),
            missed: MissedRun::RunOnce,
            max_attempts: 1,
            runner: Runner::Everyday,
            handler,
        };
        vec![
            job("tell_ended_actions", 1, Box::new(TellEnded)),
            job("forget_action_content", 60, Box::new(ForgetContent)),
        ]
    }
}

impl App {
    /// Asks for approval of what this write tool would do. Sends the card, and returns what to answer
    /// in the place where they asked.
    ///
    /// What only the requester confirms goes to their DMs, because it can be private. What a second
    /// person approves goes where that person sees it. `files` are what the person attached.
    pub async fn ask_approval(
        &self,
        tool: &str,
        caller: Caller,
        arguments: Value,
        files: Vec<Attachment>,
    ) -> Result<Message> {
        let to = card_place(self, tool, caller).await?;
        let proposed = self.propose_with(tool, caller, arguments, files).await?;
        let sent = send_card(self, &proposed.action, proposed.card, to, caller).await?;
        Ok(match (to, caller.guild) {
            (Destination::Person(_), Some(_)) => Message::new("I sent you a DM to confirm it."),
            // Where it is, not where it was meant to go: a thread may have taken no messages.
            (Destination::Channel(_), guild) if sent.channel != caller.answered_in() => {
                let answer =
                    Message::new(format!("Confirm it on the card in <#{}>.", sent.channel));
                // A DM has no server to link to.
                match guild {
                    Some(guild) => answer.link(link(guild, sent)?),
                    None => answer,
                }
            }
            _ => Message::new("Check the card above. Nothing happens until you approve it."),
        })
    }

    /// Chooses where cards go that a second person has to approve, or with `None` the channel where
    /// someone asked. Refuses a channel that others than officers can read, because cards show drafts.
    /// The caller checks that `by` is an admin.
    pub async fn set_approvals_channel(
        &self,
        channel: Option<ChannelId>,
        by: UserId,
    ) -> Result<()> {
        if let Some(channel) = channel
            && !self.only_officers_see(channel).await?
        {
            return Err(Error::new(ErrorKind::NotAllowed, "choosing the approvals channel").told(
                "Not everyone who can read that channel is an officer. Choose one for officers only.",
            ));
        }
        self.services.store.settings().set(&APPROVALS_CHANNEL, &channel, Some(by), self.now()).await
    }
}

fn link(guild: GuildId, card: MessageRef) -> Result<Link> {
    Link::to_message("Open the card", guild, card.channel, card.message)
}

async fn card_place(app: &App, tool: &str, caller: Caller) -> Result<Destination> {
    let context = "choosing where a card goes";
    let spec = app.registry.tool(tool).ok_or(Error::new(ErrorKind::NotFound, context))?;
    let Effect::Write(ApprovalRule::RequesterAndSecond(_), _) = &spec.effect else {
        return Ok(Destination::Person(caller.user));
    };
    let chosen = approvals_channel(app).await?;
    let channel = match chosen {
        Some(channel) => channel,
        None if caller.guild.is_some() => {
            return Ok(Destination::Channel(caller.answered_in()));
        }
        None => {
            return Err(Error::new(ErrorKind::NotConfigured, context).told(
                "Someone else has to approve this too. Ask me in a channel that other officers see.",
            ));
        }
    };
    if channel != caller.channel {
        let place = [ChannelPlace { id: channel, parent: None }];
        let seen = app.services.discord.visible_channels(caller.user, &place).await?;
        if seen.is_empty() {
            return Err(Error::new(ErrorKind::NotAllowed, context)
                .told("This needs approval in a channel that you can't see. Ask an admin."));
        }
    }
    if chosen.is_some() {
        check_readers(app, channel).await?;
    }
    Ok(Destination::Channel(channel))
}

async fn approvals_channel(app: &App) -> Result<Option<ChannelId>> {
    Ok(app.services.store.settings().get(&APPROVALS_CHANNEL).await?.flatten())
}

/// Asked for each card, because who can read the approvals channel changes after it was chosen. There
/// is no other place to fall back to: more people could read it.
async fn check_readers(app: &App, channel: ChannelId) -> Result<()> {
    if app.only_officers_see(channel).await? {
        return Ok(());
    }
    Err(Error::new(ErrorKind::NotAllowed, "checking who can read a card").told(
        "Not everyone who can read the approvals channel is an officer now. Ask an admin to change that.",
    ))
}

/// Sends the card and remembers where it is. If that fails, the action is cancelled: nobody could
/// approve it.
async fn send_card(
    app: &App,
    action: &ProposedAction,
    content: Message,
    to: Destination,
    caller: Caller,
) -> Result<MessageRef> {
    let actions = app.services.store.actions();
    let send = async {
        let stored = actions.pending(action.id, action.nonce.clone(), app.now()).await?;
        // The number shows which content the buttons belong to.
        let buttons = waiting(app, &stored, &action.nonce)?;
        let card = about(action.id, content).apart().append(buttons);
        let _alone = app.sending_card.lock().await;
        let sent = match to {
            Destination::Person(_) => app.send_dm(caller, &card).await?,
            Destination::Channel(channel) if channel == caller.answered_in() => {
                app.answer_in(caller.channel, caller.thread, &card).await?
            }
            Destination::Channel(_) => app.services.discord.send(to, &card).await?,
        };
        actions.sent(action.id, sent).await?;
        Ok(sent)
    };
    let sent = send.await;
    if sent.is_err() {
        withdraw(app, action.id, action.nonce.clone(), caller.user).await?;
    }
    sent
}

/// Cancels it for its requester, who is told by the caller of this.
async fn withdraw(app: &App, id: ActionId, nonce: Nonce, requester: UserId) -> Result<()> {
    let actions = app.services.store.actions();
    actions.cancel(id, nonce, requester, app.now()).await?;
    actions.told(id, app.now()).await
}

fn number(id: ActionId) -> String {
    format!("**Request {id}**\n")
}

/// With the number of its request, which every message about it starts with.
fn about(id: ActionId, message: Message) -> Message {
    Message::new(number(id)).append(message)
}

/// The last message of a card that can still be approved.
fn waiting(app: &App, action: &ActionRecord, nonce: &Nonce) -> Result<Message> {
    let requester = action.requester;
    let text = match (action.approval, &action.approvers[..]) {
        (ApprovalRule::Requester, _) => "**Shall I?**".to_owned(),
        (ApprovalRule::RequesterAndSecond(_), []) => {
            format!("**Shall I?** <@{requester}> confirms first, then a second officer.")
        }
        (ApprovalRule::RequesterAndSecond(_), _) => {
            format!("<@{requester}> confirmed. **A second officer has to approve it too.**")
        }
    };
    let ends = action.expires_at.as_second();
    let button = |name, label, style| {
        let id = ButtonId::new(NAME, name, &format!("{}:{}", action.id, nonce.as_str()))?;
        Ok::<_, Error>(Button::new(id, label, style))
    };
    let mut message = Message::new(number(action.id))
        .then(text)
        .then(format!("\nThis card works until <t:{ends}:f>."))
        .button(button(APPROVE, "Approve", ButtonStyle::Success)?);
    if fields(app, action)?.is_some() {
        message = message.button(button(EDIT, "Edit", ButtonStyle::Secondary)?);
    }
    Ok(message.button(button(SKIP, "Skip", ButtonStyle::Secondary)?))
}

fn fields(app: &App, action: &ActionRecord) -> Result<Option<Vec<dobby_core::form::Field>>> {
    let Some(Effect::Write(_, tool)) = app.registry.tool(&action.tool).map(|tool| &tool.effect)
    else {
        return Ok(None);
    };
    Ok(tool.fields(&action.parameters.value()?))
}

struct Card;

fn unknown_card() -> Error {
    Error::new(ErrorKind::NotFound, "reading a card's button")
}

fn read(id: &ButtonId) -> Result<(ActionId, Nonce)> {
    let (action, nonce) = id.argument.split_once(':').ok_or_else(unknown_card)?;
    let action = action.parse().map_err(|_| unknown_card())?;
    Ok((ActionId::new(action), Nonce::new(nonce)))
}

/// The action, if this person may edit it.
async fn editable(app: &App, id: &ButtonId, caller: Caller) -> Result<ActionRecord> {
    let (id, nonce) = read(id)?;
    let action = app.services.store.actions().pending(id, nonce, app.now()).await?;
    if action.requester != caller.user {
        return Err(Error::new(ErrorKind::NotAllowed, "editing an action")
            .told("Only the person who asked for this can edit it."));
    }
    Ok(action)
}

#[async_trait]
impl ButtonHandler for Card {
    async fn run(&self, app: &App, call: ButtonCall) -> Result<Answer> {
        let (id, nonce) = read(&call.id)?;
        let (actions, now) = (app.services.store.actions(), app.now());
        let Caller { user, level, .. } = call.caller;
        match &*call.id.action {
            APPROVE => match actions.approve(id, nonce.clone(), user, level, now).await? {
                Approval::NeedsSecond => {
                    let action = actions.pending(id, nonce.clone(), now).await?;
                    Ok(waiting(app, &action, &nonce)?.into())
                }
                Approval::Claimed(claimed) => {
                    let action = claimed.action().clone();
                    // Without buttons. It matters little if this fails.
                    let busy = about(id, Message::new("On it…"));
                    if let Err(error) = app.services.discord.edit(call.message, &busy).await {
                        tracing::warn!(%error, "a card could not be changed");
                    }
                    let (state, result) = app.execute(claimed).await;
                    let result = match &result {
                        Ok(output) => output.message.clone(),
                        Err(error) => failed(state, Some(error)),
                    };
                    show_end(app, &action, call.message, state, result, user).await;
                    Ok(Answer::Handled)
                }
            },
            SKIP => {
                actions.cancel(id, nonce, user, now).await?;
                actions.told(id, now).await?;
                Ok(about(id, ended(ActionState::Cancelled)).into())
            }
            _ => Err(unknown_card()),
        }
    }

    async fn form(&self, app: &App, call: &ButtonCall) -> Result<Option<Form>> {
        if call.id.action != EDIT {
            return Ok(None);
        }
        let action = editable(app, &call.id, call.caller).await?;
        let fields = fields(app, &action)?.ok_or_else(unknown_card)?;
        Form::new(call.id.clone(), "Edit before approving", fields).map(Some)
    }

    /// Makes a new card and closes the old one, so that an approval always covers what it showed.
    async fn submitted(&self, app: &App, call: FormCall) -> Result<Answer> {
        let old = editable(app, &call.id, call.caller).await?;
        let spec = app.registry.tool(&old.tool).ok_or_else(unknown_card)?;
        let Effect::Write(_, tool) = &spec.effect else { return Err(unknown_card()) };
        let to = match old.approval {
            ApprovalRule::Requester => Destination::Person(old.requester),
            ApprovalRule::RequesterAndSecond(_) => {
                let channel = call.caller.channel;
                if approvals_channel(app).await? == Some(channel) {
                    check_readers(app, channel).await?;
                }
                Destination::Channel(channel)
            }
        };
        let arguments = tool.edited(old.parameters.value()?, &call.answers)?;
        // Refuses a bad change while the old card still works.
        let files = app.files_on_card(&old).await?;
        let new = app.propose_with(&old.tool, call.caller, arguments, files).await?;
        let (_, nonce) = read(&call.id)?;
        if let Err(error) = withdraw(app, old.id, nonce, old.requester).await {
            // Someone approved the old one meanwhile.
            withdraw(app, new.action.id, new.action.nonce, old.requester).await?;
            return Err(error);
        }
        match send_card(app, &new.action, new.card, to, call.caller).await {
            Ok(_) => Ok(about(old.id, Message::new("Edited. The new card is below.")).into()),
            // Its buttons don't work any more, so it must not keep them.
            Err(error) => {
                let closed = Message::error(&error).then("\nThis card is closed: ask again.");
                Ok(about(old.id, closed).into())
            }
        }
    }
}

fn failed(state: ActionState, error: Option<&Error>) -> Message {
    let reason = error.map_or("", |error| error.user_text());
    match state {
        ActionState::Failed => {
            Message::new(format!("That didn't work, and nothing was changed. {reason}"))
        }
        // The error says that Dobby can't tell.
        _ => error.map_or_else(|| ended(state), Message::error),
    }
}

/// What to say about an action whose result nobody has any more.
fn ended(state: ActionState) -> Message {
    Message::new(match state {
        ActionState::Done => "Done.",
        ActionState::Failed => "That didn't work, and nothing was changed.",
        ActionState::Cancelled => "Skipped. Nothing was changed.",
        ActionState::Expired => "Nobody approved this in time, so nothing was changed.",
        ActionState::Unknown | ActionState::Pending | ActionState::Executing => {
            ErrorKind::Unsure.user_text()
        }
    })
}

/// Shows the result on the card. If someone else gave the last approval, the requester gets a DM.
/// What fails here is tried again by the job.
async fn show_end(
    app: &App,
    action: &ActionRecord,
    card: MessageRef,
    state: ActionState,
    result: Message,
    approver: UserId,
) {
    let discord = &app.services.discord;
    let result = about(action.id, result);
    let show = async {
        if result.split().len() == 1 {
            discord.edit(card, &result).await?;
        } else {
            discord.edit(card, &about(action.id, ended(state))).await?;
            discord.send(Destination::Channel(card.channel), &result).await?;
        }
        if approver != action.requester {
            tell_requester(app, action, state).await?;
        }
        app.services.store.actions().told(action.id, app.now()).await
    };
    if let Err(error) = show.await {
        tracing::warn!(action = %action.id, %error, "an action's end could not be shown yet");
    }
}

/// Whether the card is in the requester's DMs.
fn is_in_dm(action: &ActionRecord) -> bool {
    action.approval == ApprovalRule::Requester
}

/// Someone whose DMs are closed is not told.
async fn tell_requester(app: &App, action: &ActionRecord, state: ActionState) -> Result<()> {
    let news = Message::new(format!("About request {}, which you made: ", action.id));
    let news = news.append(ended(state));
    let news = match action.card {
        Some(card) if !is_in_dm(action) => {
            news.then(format!("\nThe card is in <#{}>.", card.channel))
        }
        _ => news,
    };
    match app.services.discord.send(Destination::Person(action.requester), &news).await {
        Err(error) if error.kind() == ErrorKind::Unreachable => Ok(()),
        sent => sent.map(drop),
    }
}

/// Closes cards nobody approved in time, and tells people about every end they have not heard of,
/// also after Dobby stopped in the middle.
struct TellEnded;

#[async_trait]
impl JobHandler for TellEnded {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let (actions, now) = (app.services.store.actions(), app.now());
        actions.expire(now).await?;
        for action in actions.untold(now - STILL_NEWS, now - BEING_TOLD).await? {
            if let Err(error) = tell_end(app, &action).await {
                // The others still get their news, and this one is tried again in a minute.
                tracing::warn!(action = %action.id, %error, "a requester was not told yet");
            }
        }
        Ok(())
    }
}

async fn tell_end(app: &App, action: &ActionRecord) -> Result<()> {
    let mut is_told = false;
    if let Some(card) = action.card {
        match app.services.discord.edit(card, &about(action.id, ended(action.state))).await {
            // The card was deleted, or Dobby can't see it any more.
            Err(error) if error.kind().may_pass() => return Err(error),
            // An edit notifies nobody. That is enough only if nothing happened.
            shown => {
                is_told = shown.is_ok() && is_in_dm(action) && action.state == ActionState::Expired;
            }
        }
    }
    if !is_told {
        tell_requester(app, action, action.state).await?;
    }
    app.services.store.actions().told(action.id, app.now()).await
}

struct ForgetContent;

#[async_trait]
impl JobHandler for ForgetContent {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let removed = app.services.store.actions().forget_content(app.now() - CONTENT_KEPT).await?;
        tracing::info!(removed, "removed the content of old actions");
        Ok(())
    }
}
