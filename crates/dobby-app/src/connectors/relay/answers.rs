//! From Discord to Instagram. Whoever writes in a relay thread is told what became of it, so nobody
//! believes an answer went out when it did not.

use super::REPLY;
use crate::{
    App,
    connectors::{actions::instagram, answer},
    conversation::{Conversation, ConversationCall, OpenConversation},
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    access::AccessLevel,
    ids::ChannelId,
    output::Message,
    ports::{
        connectors::Service,
        discord::{Destination, PostedMessage},
    },
};
use dobby_store::DmThread;
use jiff::SignedDuration;
use serde_json::{Value, json};

/// Instagram's limit for one message.
const MAX_BYTES: usize = 1000;
/// After this, Instagram refuses answers until the other person writes again.
const WINDOW: SignedDuration = SignedDuration::from_hours(24);
const CONTEXT: &str = "answering an Instagram DM";

fn refuse(kind: ErrorKind, told: &'static str) -> Error {
    Error::new(kind, CONTEXT).told(told)
}

/// The thread, if an answer to the other person is possible now, and that person's ID.
async fn answerable(app: &App, thread: ChannelId) -> Result<(DmThread, String)> {
    let known = app.services.store.dms().thread(thread).await?;
    let known = known.ok_or(refuse(
        ErrorKind::InvalidInput,
        "Dobby can answer an Instagram DM only in that DM's thread.",
    ))?;
    if !known.is_open {
        return Err(refuse(ErrorKind::Conflict, "This conversation is closed."));
    }
    if app.dm_relay().await?.is_none() {
        // Dobby would not notice that they wrote again.
        return Err(refuse(
            ErrorKind::Conflict,
            "The Instagram relay is off, so Dobby can't answer.",
        ));
    }
    let (Some(person), Some(at)) = (known.participant.clone(), known.last_inbound_at) else {
        return Err(refuse(ErrorKind::Conflict, "Dobby doesn't know who to answer here."));
    };
    if app.now() >= at + WINDOW {
        return Err(refuse(
            ErrorKind::Conflict,
            "Instagram allows answers for 24 hours after their last message, and that is over.",
        ));
    }
    Ok((known, person))
}

pub(super) struct Reply;

#[async_trait]
impl WriteTool for Reply {
    fn for_model(&self) -> bool {
        // In its thread, `InThread` answers before the chat does, and elsewhere it can't work.
        false
    }

    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let text = call.arguments.0["text"].as_str().unwrap_or_default();
        if text.trim().is_empty() {
            return Err(refuse(ErrorKind::InvalidInput, "An answer needs a text."));
        }
        if text.len() > MAX_BYTES {
            return Err(refuse(
                ErrorKind::InvalidInput,
                "Instagram allows about 1,000 characters in a message. Shorten it.",
            ));
        }
        // Discord's own notation for mentions, channels, emoji and times.
        if ["<@", "<#", "<:", "<a:", "<t:"].iter().any(|code| text.contains(code)) {
            return Err(refuse(
                ErrorKind::InvalidInput,
                "Mentions and the server's own emoji don't work on Instagram. Leave them out.",
            ));
        }
        let thread = call.caller.channel;
        let (known, person) = answerable(app, thread).await?;
        let card = Message::new("Send this to them on Instagram?").exact(text);
        let parameters = json!({
            "thread": thread.to_string(), "person": person, "text": text,
            "after": known.last_message,
        });
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        Ok(format!("instagram_dm:{}", thread(parameters)?))
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let thread = thread(parameters)?;
        let person = parameters["person"].as_str();
        if answerable(app, thread).await?.1 != person.unwrap_or_default() {
            return Err(refuse(ErrorKind::Conflict, "This thread is about someone else now."));
        }
        let dms = app.services.store.dms();
        if !dms.begin_answer(thread, app.now()).await? {
            return Err(refuse(ErrorKind::Conflict, "Someone else is answering right now."));
        }
        let arguments = json!({"recipient_id": person, "text": parameters["text"]});
        let sent = app.call_service(Service::Instagram, instagram::SEND, arguments).await;
        // From here on, a failure in the database must not look as if nothing was sent.
        if let Err(error) = dms.end_answer(thread).await {
            tracing::warn!(%error, "an Instagram thread stays reserved for a while");
        }
        let news = Message::new(format!("<@{}>", call.requester));
        let text = parameters["text"].as_str().unwrap_or_default();
        match &sent {
            Ok(_) => {
                tell_thread(app, thread, news.then(" answered on Instagram:").exact(text)).await
            }
            Err(error) if !error.kind().had_no_effect() => {
                let news = news.then(
                    " tried to answer, and Dobby can't tell whether it went out. Look on Instagram \
                     before anyone answers again.",
                );
                tell_thread(app, thread, news).await;
            }
            Err(_) => {}
        }
        let id = answer::text(&sent?, &["message_id", "id"]);
        let after = parameters["after"].as_str().map(str::to_owned);
        let message = match dms.close_thread(thread, after, app.now()).await {
            Ok(true) => {
                app.archive_soon(thread).await;
                Message::new("Sent on Instagram. This conversation is closed.")
            }
            Ok(false) => Message::new(
                "Sent on Instagram. They wrote again since you started, so this stays open.",
            ),
            Err(error) => {
                tracing::warn!(%error, "an answered Instagram thread was not closed");
                Message::new("Sent on Instagram.")
            }
        };
        Ok(ToolOutput { message, for_model: None, external_id: id })
    }
}

/// The card is in one officer's DMs, so the others would not know, and might answer too.
async fn tell_thread(app: &App, thread: ChannelId, news: Message) {
    if let Err(error) = app.services.discord.send(Destination::Channel(thread), &news).await {
        tracing::warn!(%error, "an Instagram thread was not told about an answer");
    }
}

fn thread(parameters: &Value) -> Result<ChannelId> {
    let id = parameters["thread"].as_str().and_then(|id| id.parse().ok());
    id.ok_or(Error::new(ErrorKind::InvalidInput, CONTEXT))
}

/// What the person wrote, without a mention of Dobby in front.
fn without_mention(message: &PostedMessage) -> &str {
    let text = message.content.expose().trim();
    if !message.mentions_dobby {
        return text;
    }
    let rest = text.strip_prefix("<@").and_then(|rest| rest.split_once('>'));
    match rest {
        Some((id, rest)) if id.chars().all(|c| c.is_ascii_digit() || c == '!') => rest.trim(),
        _ => text,
    }
}

pub(super) struct InThread;

#[async_trait]
impl OpenConversation for InThread {
    async fn owns(&self, app: &App, message: &PostedMessage) -> Result<bool> {
        Ok(message.parent.is_some()
            && app.services.store.dms().thread(message.at.channel).await?.is_some())
    }
}

#[async_trait]
impl Conversation for InThread {
    async fn run(&self, app: &App, call: ConversationCall) -> Result<Option<Message>> {
        let not_sent = |why: &str| Ok(Some(Message::new(format!("Nothing was sent. {why}"))));
        if call.caller.level < AccessLevel::Officer {
            return not_sent("Only officers can answer Instagram DMs.");
        }
        if !call.message.attachments.is_empty() {
            return not_sent("Dobby can send only text, so answer with a file on Instagram.");
        }
        let arguments = json!({"text": without_mention(&call.message)});
        match app.ask_approval(REPLY, call.caller, arguments, vec![]).await {
            Ok(answer) => Ok(Some(answer)),
            Err(error) => not_sent(error.user_text()),
        }
    }
}
