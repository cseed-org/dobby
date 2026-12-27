//! Purchase and design requests, filled in by DM. The questions are in [`draft`], what is sent after
//! the approval in [`submit`], and telling people how their request goes in [`follow`].

mod draft;
mod follow;
mod read;
mod submit;

pub(crate) use follow::{Look, follow};

use crate::{
    App, Caller, Feature, HelpEntry,
    command::{CommandCall, CommandHandler, CommandSpec},
    conversation::{
        Conversation, ConversationCall, ConversationHandler, ConversationSpec, OpenConversation,
    },
    jobs::{JobHandler, JobSpec, Runner, When},
    tool::{Effect, ReadTool, ToolCall, ToolOutput, ToolSpec},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    output::{Message, Visibility},
    ports::{
        dashboard::{EventQuery, Reader},
        discord::PostedMessage,
        model::ToolDefinition,
    },
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, OpenRequest};
use draft::{Choice, Draft, Kind, MAX_RECEIPT_BYTES, MAX_RECEIPTS, Outcome, ReceiptAt, Step};
use jiff::{SignedDuration, civil::Date};
use serde::Deserialize;
use serde_json::json;
use twilight_interactions::command::{CommandModel, CommandOption, CreateCommand, CreateOption};

/// A request that nobody goes on with is forgotten after this.
const KEPT: SignedDuration = SignedDuration::from_hours(24);
/// How many coming events people can choose from.
const MAX_EVENTS: usize = 15;
const HOW: &str = "\n-# `back` goes to the question before, `cancel` drops the request.";

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Requests)]
}

#[derive(Clone, Copy)]
struct Requests;

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "request",
    desc = "Ask for a purchase or a design. Dobby goes through it with you"
)]
struct RequestCommand {
    /// What you need
    kind: KindOption,
}

#[derive(Clone, Copy, CommandOption, CreateOption)]
enum KindOption {
    #[option(name = "Purchase or reimbursement", value = "purchase")]
    Purchase,
    #[option(name = "Design", value = "design")]
    Design,
}

impl Feature for Requests {
    fn name(&self) -> &'static str {
        "requests"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![HelpEntry {
            usage: "/request",
            description: "Ask for a purchase, a reimbursement or a design, step by step in a DM",
            access: AccessLevel::Officer,
        }]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::new::<RequestCommand>(AccessLevel::Officer, Visibility::Private, *self)]
    }

    fn conversation(&self) -> Option<ConversationSpec> {
        let handler = ConversationHandler::Open(Box::new(*self));
        Some(ConversationSpec { access: AccessLevel::Officer, handler })
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let start = ToolDefinition {
            name: "start_request",
            description: "Starts a purchase, reimbursement or design request for the person who asks. \
                          Dobby then asks them every question in a DM, so don't ask for details first.",
            parameters: json!({
                "type": "object",
                "properties": {"kind": {"type": "string", "enum": ["purchase", "design"]}},
                "required": ["kind"],
                "additionalProperties": false
            }),
        };
        let effect = Effect::Read(Box::new(*self));
        let start = ToolSpec { definition: start, access: AccessLevel::Officer, effect };
        submit::tools().into_iter().chain([start]).collect()
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "old_requests",
            when: When::Every(Schedule::Minutes { minutes: 60 }),
            missed: MissedRun::RunOnce,
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(*self),
        }]
    }
}

#[async_trait]
impl JobHandler for Requests {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        app.services.store.open_requests().forget(app.now() - KEPT).await.map(drop)
    }
}

#[async_trait]
impl CommandHandler for Requests {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let kind = match call.options::<RequestCommand>()?.kind {
            KindOption::Purchase => Kind::Purchase,
            KindOption::Design => Kind::Design,
        };
        start(app, caller, kind).await
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartArguments {
    kind: Kind,
}

/// It changes nothing on the dashboard, so it needs no approval.
#[async_trait]
impl ReadTool for Requests {
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput> {
        let StartArguments { kind } = submit::parse(call.arguments.0)?;
        start(app, call.caller, kind).await?;
        // The same for everyone: others may read it.
        Ok(Message::new("Let's do that in our DM. The first question is there.").into())
    }

    /// The questions are in the DM already.
    fn visibility(&self) -> Visibility {
        Visibility::Public
    }
}

/// Sends the first question by DM, or the question they stopped at, and returns what to answer where
/// they asked.
async fn start(app: &App, caller: Caller, kind: Kind) -> Result<Message> {
    let requests = app.services.store.open_requests();
    let there = |text: &str| {
        let place = if caller.guild.is_some() { "I sent you a DM. " } else { "" };
        Message::new(format!("{place}{text}"))
    };
    if let Some(open) = requests.get(caller.user).await? {
        let draft = read_draft(&open)?;
        let text = "You have a request that isn't finished. Let's go on with it.\n";
        app.send_dm(caller, &ask(text, &draft)).await?;
        return Ok(there("You have a request there that isn't finished."));
    }
    // Also finds out now, not after twelve questions, whether the dashboard knows them.
    let dashboard = &app.services.dashboard;
    let events = dashboard.events(Reader::Officer(caller.user), &EventQuery::default()).await?;
    // The soonest first.
    let events = events.into_iter().rev().take(MAX_EVENTS);
    let events = events.map(|event| Choice { id: event.id, name: event.name.into_exposed() });
    let (mut accounts, mut funds) = (vec![], vec![]);
    if kind == Kind::Purchase {
        let options = dashboard.request_options(caller.user).await?;
        if options.expense_accounts.is_empty() || options.funds.is_empty() {
            return Err(Error::new(ErrorKind::NotConfigured, "reading what a request can use")
                .told(
                    "The dashboard has no funds or cost accounts to choose from. Ask an admin.",
                ));
        }
        accounts = options.expense_accounts.into_iter().map(Choice::from).collect();
        funds = options.funds.into_iter().map(Choice::from).collect();
    }
    let draft = Draft::new(kind, accounts, funds, events.collect());
    let text = match kind {
        Kind::Purchase => "Dobby will help you buy something! A few questions first.\n",
        Kind::Design => "Dobby will ask the designers for you! A few questions first.\n",
    };
    let asked = app.send_dm(caller, &ask(text, &draft)).await?;
    let content = write_draft(&draft)?;
    requests.start(caller.user, asked.channel, asked.message, content, app.now()).await?;
    Ok(there("Answer the questions there."))
}

fn ask(before: &str, draft: &Draft) -> Message {
    Message::new(format!("{before}{}{HOW}", draft.question()))
}

fn read_draft(open: &OpenRequest) -> Result<Draft> {
    serde_json::from_str(open.content.expose())
        .map_err(|error| Error::internal("reading a stored request").caused_by(error))
}

fn write_draft(draft: &Draft) -> Result<String> {
    serde_json::to_string(draft)
        .map_err(|error| Error::internal("storing a request").caused_by(error))
}

#[async_trait]
impl OpenConversation for Requests {
    async fn owns(&self, app: &App, message: &PostedMessage) -> Result<bool> {
        if message.guild.is_some() || message.author_is_bot {
            return Ok(false);
        }
        let open = app.services.store.open_requests().get(message.author).await?;
        Ok(open.is_some_and(|open| open.channel == message.at.channel))
    }
}

/// How often it reads the request again when another message was faster.
const TRIES: usize = 10;

#[async_trait]
impl Conversation for Requests {
    async fn run(&self, app: &App, call: ConversationCall) -> Result<Option<Message>> {
        let ConversationCall { caller, message, .. } = call;
        let requests = app.services.store.open_requests();
        let today = app.now().to_zoned_datetime(app.time_zone().await?).date();
        for _ in 0..TRIES {
            let Some(open) = requests.get(caller.user).await? else {
                let told = if message.attachments.is_empty() {
                    "That request is finished already, so Dobby did nothing with this message."
                } else {
                    "Dobby was done with that request already, so this file isn't in it. To add it, \
                     skip the card and start again with `/request`."
                };
                return Ok(Some(Message::new(told)));
            };
            let mut draft = read_draft(&open)?;
            // Of messages sent quickly, a later one can be handled first. Files may come in any order.
            let has_files = draft.step == Step::Receipts && !message.attachments.is_empty();
            if message.at.message <= open.last_message && !has_files {
                return Ok(Some(Message::new(
                    "Dobby went on with your later message. This one changed nothing.",
                )));
            }
            let last = open.last_message.max(message.at.message);
            let outcome = match answer(app, &mut draft, &message, today).await? {
                Answered::Told(text) => return Ok(Some(text)),
                Answered::Files(text) => {
                    let content = write_draft(&draft)?;
                    if requests.advance(&open, open.last_message, content, app.now()).await? {
                        return Ok(Some(text));
                    }
                    continue;
                }
                Answered::Outcome(outcome) => outcome,
            };
            match outcome {
                Outcome::Again(problem) => return Ok(Some(ask(&format!("{problem}\n"), &draft))),
                Outcome::Asks => {
                    if requests.advance(&open, last, write_draft(&draft)?, app.now()).await? {
                        return Ok(Some(ask("", &draft)));
                    }
                }
                Outcome::Cancelled => {
                    if requests.close(&open).await? {
                        return Ok(Some(Message::new("Dropped. Nothing was sent.")));
                    }
                }
                Outcome::Complete => {
                    if requests.close(&open).await? {
                        return finish(app, caller, &open, &draft, &message).await.map(Some);
                    }
                }
            }
        }
        Err(Error::new(ErrorKind::RateLimited, "going on with a request"))
    }
}

enum Answered {
    Outcome(Outcome),
    /// Files were added. The question stays.
    Files(Message),
    /// Nothing changed.
    Told(Message),
}

async fn answer(
    app: &App,
    draft: &mut Draft,
    message: &PostedMessage,
    today: Date,
) -> Result<Answered> {
    let text = message.content.expose();
    let told = |text: &str| Ok(Answered::Told(Message::new(text)));
    if message.attachments.is_empty() {
        return Ok(Answered::Outcome(draft.answer(text, today)));
    }
    if draft.step != Step::Receipts {
        return told(match draft.kind {
            Kind::Purchase => {
                "Dobby asks for files at the end. Write this answer again without the file."
            }
            Kind::Design => {
                "Dobby can't pass on files with a design request. Write the answer without it, and \
                 add the file on the dashboard later."
            }
        });
    }
    if draft.receipts.iter().any(|known| known.message == message.at.message) {
        return told("Dobby has these files already.");
    }
    if draft.receipts.len() + message.attachments.len() > MAX_RECEIPTS {
        return told("That would be more than 5 files, so Dobby added none of these.");
    }
    for file in &message.attachments {
        if file.bytes > MAX_RECEIPT_BYTES {
            return told("A file can have at most 10 MB. Dobby added none of these.");
        }
        let bytes = app.services.discord.download(file, MAX_RECEIPT_BYTES).await?;
        if read::file_type(&bytes).is_none() {
            return told(
                "Dobby can only take PDF, PNG, JPEG, HEIC and WebP. It added none of these.",
            );
        }
    }
    draft.receipts.extend(message.attachments.iter().map(|file| ReceiptAt {
        channel: message.at.channel,
        message: message.at.message,
        name: file.name.expose().to_owned(),
        bytes: file.bytes,
    }));
    if text.trim().eq_ignore_ascii_case("done") {
        return Ok(Answered::Outcome(draft.answer(text, today)));
    }
    let count = draft.receipts.len();
    Ok(Answered::Files(Message::new(format!("Dobby has {count} of 5. More? Or write `done`."))))
}

/// Sends the card. If that fails, the request is open again, so that nobody has to answer everything
/// twice.
async fn finish(
    app: &App,
    caller: Caller,
    open: &OpenRequest,
    draft: &Draft,
    message: &PostedMessage,
) -> Result<Message> {
    let asked = match submit::arguments(draft) {
        Ok((tool, arguments)) => app.ask_approval(tool, caller, arguments, vec![]).await,
        Err(error) => Err(error),
    };
    let error = match asked {
        Ok(answer) => return Ok(answer),
        Err(error) => error,
    };
    let requests = app.services.store.open_requests();
    if requests.get(caller.user).await?.is_none() {
        let (content, after) = (write_draft(draft)?, message.at.message.max(open.last_message));
        requests.start(caller.user, open.channel, after, content, app.now()).await?;
    }
    tracing::warn!(%error, "a request's card could not be sent");
    let text = format!("{} Your answers are still here.\n", error.user_text());
    Ok(ask(&text, draft))
}
