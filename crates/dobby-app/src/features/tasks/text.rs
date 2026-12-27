//! What people read about tasks. Short and plain.

use super::{ACCESS, offers, today};
use crate::App;
use dobby_core::{
    Error, Result,
    ids::UserId,
    output::{Button, ButtonId, ButtonStyle, Message},
};
use dobby_store::tasks::{OfferState, Task, TaskKey, TaskState};
use jiff::civil::Date;
use std::collections::{BTreeMap, btree_map::Entry};

/// How many of each kind [`overview`] has buttons for: Discord allows 25 on a message.
const OFFERS_WITH_BUTTONS: usize = 4;
const TASKS_WITH_BUTTONS: usize = 5;
const MAX_LINES: usize = 10;

/// Also for someone whose DMs were closed once: Dobby doesn't try again by itself.
const REMINDERS_OFF: &str = "Reminders are off. `/task reminders on:True` turns them on.";

/// Someone's words in a line of Dobby's: what looks like formatting, a mention or a link stays text.
pub(in crate::features) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if "\\*_~`|<>[]".contains(character) {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

/// Without line breaks, which could look like a line of Dobby's own, and cut after so many characters.
pub(in crate::features) fn one_line(text: &str, max_chars: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max_chars {
        return line;
    }
    let short: String = line.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{short}…")
}

/// The people in a message, each looked up once.
#[derive(Default)]
pub(in crate::features) struct Names {
    known: BTreeMap<UserId, String>,
    otherwise: Option<&'static str>,
}

impl Names {
    /// Says this when Discord doesn't answer. For a reply about what is done already: an error would
    /// make the person do it again.
    fn or(otherwise: &'static str) -> Self {
        Self { otherwise: Some(otherwise), ..Self::default() }
    }

    pub(in crate::features) async fn of(&mut self, app: &App, person: UserId) -> Result<&str> {
        match self.known.entry(person) {
            Entry::Occupied(known) => Ok(known.into_mut()),
            Entry::Vacant(new) => {
                let member = match (app.services.discord.member(person).await, self.otherwise) {
                    (Ok(member), _) => member,
                    (Err(error), Some(otherwise)) => {
                        tracing::warn!(%error, "a reply leaves out a name");
                        return Ok(otherwise);
                    }
                    (Err(error), None) => return Err(error),
                };
                let name = member.map(|member| plain(member.display_name.expose()));
                Ok(new.insert(name.unwrap_or_else(|| "someone who left".into())))
            }
        }
    }
}

/// `Fri, Jan 2`, with the year if it isn't this one.
pub(in crate::features) fn date(date: Date, today: Date) -> String {
    let year = if date.year() == today.year() { "" } else { ", %Y" };
    date.strftime(&format!("%a, %b %-d{year}")).to_string()
}

pub(in crate::features) fn due(due: Option<Date>, today: Date) -> String {
    match due {
        None => "no due date".into(),
        Some(due) if due == today => "due today".into(),
        Some(due) if due < today => format!("was due {}", date(due, today)),
        Some(due) if today.tomorrow().is_ok_and(|tomorrow| due == tomorrow) => {
            "due tomorrow".into()
        }
        Some(due) => format!("due {}", date(due, today)),
    }
}

/// `#12 **Book the room**, due tomorrow, for Spring mixer`
pub(in crate::features) fn line(task: &Task, today: Date) -> String {
    let mut line =
        format!("#{} **{}**, {}", task.key.id, plain(task.title.expose()), due(task.due, today));
    if let Some(event) = &task.event {
        line.push_str(&format!(", for {}", plain(event.expose())));
    }
    line
}

pub(super) fn button(
    action: &str,
    argument: &str,
    label: &str,
    style: ButtonStyle,
) -> Result<Button> {
    Ok(Button::new(ButtonId::new("tasks", action, argument)?, label, style))
}

fn for_task(action: &str, key: TaskKey, label: &str, style: ButtonStyle) -> Result<Button> {
    button(action, &key.to_string(), &format!("{label} #{}", key.id), style)
}

pub(in crate::features) fn mute_button() -> Result<Button> {
    button("mute", "", "Stop these DMs", ButtonStyle::Secondary)
}

fn answer_buttons(message: Message, task: &Task) -> Result<Message> {
    Ok(message
        .button(for_task("accept", task.key, "Accept", ButtonStyle::Success)?)
        .button(for_task("decline", task.key, "Decline", ButtonStyle::Secondary)?))
}

pub(in crate::features) fn owner_buttons(message: Message, task: &Task) -> Result<Message> {
    Ok(message
        .button(for_task("done", task.key, "Done", ButtonStyle::Success)?)
        .button(for_task("snooze", task.key, "Snooze", ButtonStyle::Secondary)?)
        .button(for_task("reassign", task.key, "Reassign", ButtonStyle::Secondary)?))
}

/// Names who asks as Discord does too: a nickname alone could be someone else's name.
async fn offer_line(app: &App, names: &mut Names, task: &Task, today: Date) -> Result<String> {
    let offer = task.offer.ok_or(Error::internal("describing an offer"))?;
    let from = format!("{} <@{}>", names.of(app, offer.from).await?, offer.from);
    let how = if offer.from == task.owner && offer.to != task.owner {
        format!("{from} asks you to take it over")
    } else if task.from_meeting {
        format!("proposed by {from} after a meeting")
    } else {
        format!("proposed by {from}")
    };
    Ok(format!("\n- {} ({how})", line(task, today)))
}

/// The DM that asks.
pub(super) async fn offer_dm(app: &App, tasks: &[Task], today: Date) -> Result<Message> {
    let mut names = Names::default();
    let mut text =
        if tasks.len() == 1 { "Will you take this task?" } else { "Will you take these tasks?" }
            .to_owned();
    for task in tasks {
        text.push_str(&offer_line(app, &mut names, task, today).await?);
    }
    text.push_str(
        "\n\nIf you accept, Dobby reminds you by DM the day before and on the day. The weekly digest \
         can list it.",
    );
    let message = tasks.iter().try_fold(Message::new(text), answer_buttons)?;
    Ok(message.button(mute_button()?))
}

/// Everything about a person's tasks, after a line about what just happened.
pub(super) async fn overview(app: &App, person: UserId, news: Message) -> Result<Message> {
    let (tasks, today) = (app.services.store.tasks(), today(app).await?);
    let list = tasks.list(person, app.now()).await?;
    let mut names = Names::or("someone");
    let mut text = String::new();
    let mut section = |title: &str, lines: Vec<String>, all: usize| {
        if lines.is_empty() {
            return;
        }
        text.push_str(&format!("\n\n**{title}**{}", lines.concat()));
        if all > lines.len() {
            text.push_str(&format!("\nand {} more", all - lines.len()));
        }
    };

    let mut lines = vec![];
    for task in list.waiting.iter().take(MAX_LINES) {
        lines.push(offer_line(app, &mut names, task, today).await?);
    }
    section("Waiting for your answer", lines, list.waiting.len());

    let mut lines = vec![];
    for task in list.own.iter().take(MAX_LINES) {
        let mut line = format!("\n- {}", line(task, today));
        if let Some(until) = task.snoozed_until.filter(|until| *until > today) {
            line.push_str(&format!(", snoozed until {}", date(until, today)));
        }
        if let Some(offer) = task.offer {
            let to = names.of(app, offer.to).await?;
            match offer.state {
                OfferState::Waiting => {
                    let unheard = unheard(app, offer.to).await?;
                    line.push_str(&format!(" (you asked {to} to take it over{unheard})"));
                }
                OfferState::Declined => line.push_str(&format!(" ({to} said no)")),
                OfferState::Accepted | OfferState::Withdrawn => {}
            }
        }
        lines.push(line);
    }
    section("Your tasks", lines, list.own.len());

    let mut lines = vec![];
    for task in list.proposed.iter().take(MAX_LINES) {
        let to = names.of(app, task.owner).await?;
        let state = match task.state {
            TaskState::Offered => format!("hasn't answered yet{}", unheard(app, task.owner).await?),
            TaskState::Accepted | TaskState::Done => "took it".to_owned(),
            TaskState::Declined | TaskState::Cancelled => "said no".to_owned(),
        };
        lines.push(format!("\n- {} ({to} {state})", line(task, today)));
    }
    section("You proposed", lines, list.proposed.len());

    if text.is_empty() && news == Message::default() {
        text.push_str("You have no open tasks. `/task new` adds one.");
    }
    if !tasks.reachable(person).await?.by_dm() {
        text.push_str(&format!("\n\n{REMINDERS_OFF}"));
    }
    let mut message = news.then(text);
    for task in list.waiting.iter().take(OFFERS_WITH_BUTTONS) {
        message = answer_buttons(message, task)?;
    }
    for task in list.own.iter().take(TASKS_WITH_BUTTONS) {
        message = owner_buttons(message, task)?;
    }
    Ok(message)
}

pub(super) async fn added(app: &App, task: &Task, today: Date) -> Result<Message> {
    let line = line(task, today);
    if task.waiting().is_none() {
        let is_reminded = app.services.store.tasks().reachable(task.owner).await?.by_dm();
        let when = match task.due {
            _ if !is_reminded => format!("\n{REMINDERS_OFF}"),
            Some(due) if due > today => "\nDobby reminds you by DM before it is due.".to_owned(),
            _ => String::new(),
        };
        return Ok(Message::new(format!(
            "Yours: {line}.{when} The weekly digest can list it. `/task list` shows all."
        )));
    }
    let name = Names::or("them").of(app, task.owner).await?.to_owned();
    let how = how_asked(app, task.owner).await?;
    Ok(Message::new(format!("Proposed to {name}: {line}.\nIt counts once they accept. {how}")))
}

pub(super) async fn handed_over(app: &App, task: &Task, to: UserId) -> Result<Message> {
    let name = Names::or("them").of(app, to).await?.to_owned();
    let (line, how) = (line(task, today(app).await?), how_asked(app, to).await?);
    Ok(Message::new(format!("Offered to {name}: {line}.\nIt stays yours until they accept. {how}")))
}

/// Whether the person hears of an offer, and when.
async fn how_asked(app: &App, person: UserId) -> Result<String> {
    if !app.services.store.tasks().reachable(person).await?.by_dm() {
        return Ok("Dobby can't DM them, so ask them to look in `/task list`.".into());
    }
    let at = offers::next_dm(app, person).await?;
    if at <= app.now() {
        return Ok("Dobby asks them by DM now.".into());
    }
    let at = at.to_zoned_datetime(app.time_zone().await?);
    Ok(format!("Dobby asks them by DM after {}.", at.strftime("%-H:%M")))
}

/// Tells whoever waits for an answer that the person didn't hear of it.
async fn unheard(app: &App, person: UserId) -> Result<&'static str> {
    let by_dm = app.services.store.tasks().reachable(person).await?.by_dm();
    Ok(if by_dm { "" } else { "; Dobby can't DM them" })
}

async fn has_left(app: &App, known: &mut BTreeMap<UserId, bool>, person: UserId) -> bool {
    match known.entry(person) {
        Entry::Occupied(known) => *known.get(),
        Entry::Vacant(new) => {
            let level = app.access_level(person, None).await;
            if let Err(error) = &level {
                tracing::warn!(%error, "whether a task was left behind is not known");
            }
            *new.insert(level.is_ok_and(|level| level < ACCESS))
        }
    }
}

/// Tasks of people who are no officers any more. Only an admin can delete them, and nothing else shows
/// their numbers. One that waits for an answer is still in its proposer's list, unless they left too.
pub(super) async fn left_behind(app: &App) -> Result<String> {
    let mut left = BTreeMap::new();
    let (mut lines, mut all) = (vec![], 0);
    let (mut names, today) = (Names::or("someone"), today(app).await?);
    for task in app.services.store.tasks().open().await? {
        let is_offered = task.state == TaskState::Offered;
        if !has_left(app, &mut left, task.owner).await
            || is_offered && !has_left(app, &mut left, task.by).await
        {
            continue;
        }
        all += 1;
        if lines.len() < MAX_LINES {
            let owner = names.of(app, task.owner).await?;
            lines.push(format!("\n- {} ({owner})", line(&task, today)));
        }
    }
    if lines.is_empty() {
        return Ok(String::new());
    }
    let more = all - lines.len();
    let more = if more > 0 { format!("\nand {more} more") } else { String::new() };
    Ok(format!(
        "\n\n**Left behind** by people who are no officers any more. `/task remove` deletes them.{}{more}",
        lines.concat()
    ))
}

pub(super) async fn reminders_set(app: &App, person: UserId, on: bool) -> Result<Message> {
    let news = if on {
        "Dobby sends you DMs about your tasks again: at most one reminder a day, and none from 21:00 to 9:00."
    } else {
        "Dobby sends you no more DMs about tasks. `/task list` still shows them."
    };
    overview(app, person, Message::new(news)).await
}
