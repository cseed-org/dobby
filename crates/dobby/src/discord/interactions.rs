//! Answering commands, buttons and forms, over the short-lived address Discord gives each.

use super::{
    error::send,
    render::{Rendered, first_response, render},
};
use dobby_app::{
    App,
    command::Answer,
    router::{Plan, Request},
};
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    output::{Message, Visibility},
    ports::discord::Destination,
};
use std::time::Duration;
use tokio::time::Instant;
use twilight_http::Client;
use twilight_model::{
    application::interaction::Interaction,
    channel::message::MessageFlags,
    http::interaction::InteractionResponseType,
    id::{Id, marker::ApplicationMarker},
};

/// Discord waits three seconds for the first response, and the way there takes a while.
const TO_PLAN: Duration = Duration::from_secs(2);
/// Discord takes answers for 15 minutes.
const TO_ANSWER: Duration = Duration::from_secs(14 * 60);

/// Where the rest of an answer goes.
struct Reply<'a> {
    http: &'a Client,
    application: Id<ApplicationMarker>,
    token: String,
    user: UserId,
    started: Instant,
}

pub async fn answer(http: &Client, app: &App, interaction: Interaction) {
    let started = Instant::now();
    let (id, application, token) =
        (interaction.id, interaction.application_id, interaction.token.clone());
    let flags = interaction.message.as_ref().and_then(|message| message.flags);
    let pressed_is_private = flags.is_some_and(|flags| flags.contains(MessageFlags::EPHEMERAL));
    let Some(request) = Request::from_interaction(interaction) else { return };
    let user = request.user;
    let plan = tokio::time::timeout(TO_PLAN, app.plan(request)).await.unwrap_or_else(|_| {
        tracing::warn!("a request took too long to check");
        Plan::Refuse(Message::error(&Error::new(ErrorKind::Timeout, "checking a request")))
    });
    let response = first_response(&plan);
    let first = http.interaction(application);
    let first = first.create_response(id, &token, &response);
    if let Err(error) = send("answering a request", first).await {
        // Discord told the person that it failed, so nothing may happen now.
        tracing::warn!(%error, "a request could not be answered in time");
        return;
    }
    let (run, is_private) = match plan {
        Plan::Refuse(_) | Plan::Ask(_) => return,
        Plan::Reply(visibility, run) => (run, visibility == Visibility::Private),
        Plan::Update(run) => (run, pressed_is_private),
    };
    let is_reply = response.kind == InteractionResponseType::DeferredChannelMessageWithSource;
    let reply = Reply { http, application, token, user, started };
    let sent = match run.run(app).await {
        Answer::Message(message) => reply.fill(app, &message, is_private).await,
        // The reply is waiting to be filled in; a pressed message stays.
        Answer::Private(message) if is_reply => reply.fill(app, &message, is_private).await,
        Answer::Private(message) => reply.add(app, &message).await,
        Answer::Handled => Ok(()),
    };
    if let Err(error) = sent {
        tracing::warn!(%error, "an answer could not be sent");
    }
}

impl Reply<'_> {
    /// Puts it in the started reply, or in place of the pressed message. More parts follow it, seen
    /// by the same people.
    async fn fill(&self, app: &App, message: &Message, is_private: bool) -> Result<()> {
        if self.is_late() {
            return self.by_dm(app, message).await;
        }
        let context = "sending an answer";
        let parts = render(message);
        let Some((first, more)) = parts.split_first() else { return Ok(()) };
        let interaction = self.http.interaction(self.application);
        let request = interaction
            .update_response(&self.token)
            .content(Some(&first.content))
            .components(Some(&first.components))
            .allowed_mentions(Some(&first.allowed_mentions));
        send(context, request).await?;
        for part in more {
            self.follow(part, is_private).await?;
        }
        Ok(())
    }

    /// Tells the person alone, in messages of their own.
    async fn add(&self, app: &App, message: &Message) -> Result<()> {
        if self.is_late() {
            return self.by_dm(app, message).await;
        }
        for part in render(message) {
            self.follow(&part, true).await?;
        }
        Ok(())
    }

    async fn follow(&self, part: &Rendered, is_private: bool) -> Result<()> {
        let private = if is_private { MessageFlags::EPHEMERAL } else { MessageFlags::empty() };
        let interaction = self.http.interaction(self.application);
        let request = interaction
            .create_followup(&self.token)
            .content(&part.content)
            .components(&part.components)
            .allowed_mentions(Some(&part.allowed_mentions))
            .flags(part.flags | private);
        send("sending the rest of an answer", request).await
    }

    fn is_late(&self) -> bool {
        self.started.elapsed() > TO_ANSWER
    }

    /// Never to the channel: the answer may be private.
    async fn by_dm(&self, app: &App, message: &Message) -> Result<()> {
        app.services.discord.send(Destination::Person(self.user), message).await.map(drop)
    }
}
