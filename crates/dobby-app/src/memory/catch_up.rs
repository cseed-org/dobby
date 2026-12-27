//! `/catchup`: what happened lately, put together from the stored summaries when someone asks.

use super::{
    budget::{Budget, Work},
    links::Links,
    sources_for,
};
use crate::{
    App,
    command::{CommandCall, CommandHandler},
};
use async_trait::async_trait;
use dobby_core::{
    Result, ids::ChannelId, output::Message, redaction::Audience, visibility::VisibleChannels,
};
use dobby_store::{Decision, Topic};
use jiff::SignedDuration;
use std::collections::BTreeMap;
use twilight_interactions::command::{CommandModel, CommandOption, CreateCommand, CreateOption};
use twilight_model::id::{Id, marker::ChannelMarker};

const MAX_TOPICS: usize = 6;
const MAX_CLAIMS: usize = 3;
const MAX_DECISIONS: usize = 5;
/// Without a problem, everything older than this is in a summary.
const LATE: SignedDuration = SignedDuration::from_hours(8);
/// Enough to say how many more there are.
const LOOKED_AT: u32 = 100;

/// Catches you up on the channels you can see
#[derive(CommandModel, CreateCommand)]
#[command(name = "catchup", desc = "What happened lately in the channels you can see")]
pub struct CatchUp {
    /// How far back; one day if you leave it out
    period: Option<Period>,
    /// Only this channel and its threads
    channel: Option<Id<ChannelMarker>>,
}

#[derive(Clone, Copy, CommandOption, CreateOption)]
enum Period {
    #[option(name = "1 day", value = 1)]
    Day,
    #[option(name = "3 days", value = 3)]
    ThreeDays,
    #[option(name = "1 week", value = 7)]
    Week,
    #[option(name = "2 weeks", value = 14)]
    TwoWeeks,
    #[option(name = "30 days", value = 30)]
    Month,
}

pub struct CatchUpCommand;

#[async_trait]
impl CommandHandler for CatchUpCommand {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let CatchUp { period, channel } = call.options()?;
        let period = period.unwrap_or(Period::Day);
        let since = app.now() - SignedDuration::from_hours(24 * period.value());
        let links = Links::new(app, caller.guild).await?;

        // The reply is private, so only the asker's own view counts.
        let mut visible = sources_for(app, Audience::Person(caller.user), caller.user).await?;
        if let Some(channel) = channel {
            visible = within(app, visible, ChannelId::new(channel.get())).await?;
        }
        let store = &app.services.store;
        let topics = store.topics().since(&visible, since, LOOKED_AT).await?;
        let decisions = store.decisions().since(&visible, since, LOOKED_AT).await?;
        let waiting = store.messages().unsummarized_since(&visible, since, app.now()).await?;

        if topics.is_empty() && decisions.is_empty() && waiting.is_empty() {
            // The same words whether it was quiet, is not remembered, or can't be seen.
            return Ok(Message::new(format!(
                "Nothing from the last {} in the channels I remember and you can see.",
                period.name()
            )));
        }
        let mut message = Message::new(format!("**The last {}**", period.name()));
        message = show_topics(message, &topics, &links);
        message = show_decisions(message, &decisions, &links);
        if !waiting.is_empty() {
            message = message.then("\n\n**Not summarized yet**");
            // Whatever the reason: the day's limit, a conversation that changed again, or the model.
            let budget = Budget::today(app).await?;
            let is_late = waiting.iter().any(|waiting| {
                let channel = waiting.place.parent.unwrap_or(waiting.place.id);
                app.now().duration_since(waiting.first_sent_at) >= LATE
                    || !budget.allows(Work { channel, is_rebuild: false })
            });
            if is_late {
                message =
                    message.then("\nSummaries are behind. The next ones can take a day or longer.");
            }
            for place in waiting {
                let (id, count) = (place.place.id, place.count);
                let plural = if count == 1 { "" } else { "s" };
                message = message.then(format!("\n- <#{id}>: {count} message{plural}, from here"));
                message = links.cite(message, id, &[place.first]);
            }
        }
        Ok(message)
    }
}

impl Period {
    const fn name(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::ThreeDays => "3 days",
            Self::Week => "week",
            Self::TwoWeeks => "2 weeks",
            Self::Month => "30 days",
        }
    }
}

/// Of what the asker can see, only this channel with its threads.
async fn within(
    app: &App,
    visible: VisibleChannels,
    channel: ChannelId,
) -> Result<VisibleChannels> {
    let places = app.services.store.messages().places().await?;
    let inside: Vec<ChannelId> = places
        .iter()
        .filter(|place| place.id == channel || place.parent == Some(channel))
        .map(|place| place.id)
        .collect();
    Ok(visible.only(&inside))
}

/// The latest conversations, by channel, in the order they happened.
fn show_topics(mut message: Message, topics: &[Topic], links: &Links) -> Message {
    let mut by_place: BTreeMap<ChannelId, Vec<&Topic>> = BTreeMap::new();
    for topic in topics.iter().take(MAX_TOPICS).rev() {
        by_place.entry(topic.place.id).or_default().push(topic);
    }
    for (place, topics) in by_place {
        message = message.then(format!("\n\n<#{place}>"));
        for topic in topics {
            message = message.then(format!("\n**{}**", topic.title.expose()));
            for claim in topic.claims.iter().take(MAX_CLAIMS) {
                message = message.then(format!("\n- {}", claim.text.expose()));
                message = links.cite(message, place, &claim.sources);
            }
        }
    }
    let more = topics.len().saturating_sub(MAX_TOPICS);
    if more > 0 {
        let plural = if more == 1 { "" } else { "s" };
        message = message.then(format!(
            "\n\n{more} earlier conversation{plural} left out. Choose a channel or a shorter time to see more."
        ));
    }
    message
}

fn show_decisions(mut message: Message, decisions: &[Decision], links: &Links) -> Message {
    let open = decisions.iter().filter(|decision| !decision.is_replaced);
    let open: Vec<_> = open.take(MAX_DECISIONS).collect();
    if open.is_empty() {
        return message;
    }
    message = message.then("\n\n**Decisions**");
    for decision in open.iter().rev() {
        let (subject, value) = (decision.subject.expose(), decision.value.expose());
        let status = decision.status.note();
        message = message.then(format!("\n- {subject}: {value}{status}"));
        message = links.cite(message, decision.place.id, &decision.sources);
    }
    message
}
