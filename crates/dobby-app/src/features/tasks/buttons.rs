//! The buttons on a task. Each press checks again whose task it is.

use super::{propose, rules, text, today};
use crate::{
    App,
    command::{Answer, ButtonCall, ButtonHandler},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    output::{ButtonStyle, Message},
};
use dobby_store::tasks::{Task, TaskKey};
use jiff::ToSpan;
use std::collections::BTreeMap;

/// Days a task can be snoozed for, and what the button says.
const SNOOZES: [(i64, &str); 3] = [(1, "Tomorrow"), (3, "In 3 days"), (7, "In a week")];
/// Discord allows 25 buttons, and one goes back.
const MAX_PEOPLE: usize = 24;

pub(super) struct Buttons;

#[async_trait]
impl ButtonHandler for Buttons {
    async fn run(&self, app: &App, call: ButtonCall) -> Result<Answer> {
        let (me, now, today) = (call.caller.user, app.now(), today(app).await?);
        let tasks = app.services.store.tasks();
        let (task, rest) =
            call.id.argument.split_once('/').unwrap_or((call.id.argument.as_str(), ""));
        let key = || task.parse::<TaskKey>();
        let named = |what: &str, task: &Task| {
            Message::new(format!("{what} **{}**.", text::plain(task.title.expose())))
        };
        let news = match call.id.action.as_str() {
            "accept" => named("You took", &tasks.answer(key()?, me, true, today, now).await?),
            "decline" => named("You declined", &tasks.answer(key()?, me, false, today, now).await?),
            "done" => named("Done:", &tasks.finish(key()?, me, now).await?),
            "later" => {
                let days = SNOOZES.iter().find(|(days, _)| days.to_string() == rest);
                let (days, _) =
                    days.ok_or(Error::new(ErrorKind::InvalidInput, "snoozing a task"))?;
                let task = tasks.snooze(key()?, me, today.saturating_add(days.days()), now).await?;
                named("Snoozed", &task)
            }
            "give" => {
                let to = rest.parse().map_err(|error| {
                    Error::new(ErrorKind::InvalidInput, "handing a task over").caused_by(error)
                })?;
                propose::hand_over(app, key()?, me, to).await?
            }
            "mute" => {
                tasks.mute(me, true, now).await?;
                return text::reminders_set(app, me, false).await.map(Answer::from);
            }
            "back" => Message::default(),
            "snooze" => return ask_until(&tasks.own(key()?.id, me).await?).map(Answer::from),
            "reassign" => {
                let task = tasks.own(key()?.id, me).await?;
                return ask_whom(app, &task).await.map(Answer::from);
            }
            _ => return Err(Error::new(ErrorKind::NotFound, "pressing a task's button")),
        };
        text::overview(app, me, news).await.map(Answer::from)
    }
}

fn back(message: Message) -> Result<Message> {
    Ok(message.button(text::button("back", "", "Back", ButtonStyle::Secondary)?))
}

fn ask_until(task: &Task) -> Result<Message> {
    let title = text::plain(task.title.expose());
    let mut message = Message::new(format!("When should Dobby remind you of **{title}** again?"));
    for (days, label) in SNOOZES {
        let argument = format!("{}/{days}", task.key);
        message = message.button(text::button("later", &argument, label, ButtonStyle::Primary)?);
    }
    back(message)
}

/// Offers the active officers the dashboard knows. A name that two of them have is left out.
async fn ask_whom(app: &App, task: &Task) -> Result<Message> {
    let mut people: BTreeMap<String, Vec<(UserId, String)>> = BTreeMap::new();
    match app.services.dashboard.officers().await {
        Ok(officers) => {
            for officer in officers {
                if let Some(id) =
                    officer.discord_id.filter(|id| officer.active && *id != task.owner)
                {
                    let name = officer.name.into_exposed();
                    people.entry(rules::normal(&name)).or_default().push((id, name));
                }
            }
        }
        Err(error) => tracing::warn!(%error, "the officers to choose from could not be read"),
    }
    let mut choices = vec![];
    for same_name in people.into_values() {
        if let [person] = same_name.as_slice() {
            choices.push(person.clone());
        }
    }
    let title = text::plain(task.title.expose());
    let mut message = Message::new(format!(
        "Who should take over **{title}**? It stays yours until they accept. Dobby doesn't notify \
         them, so tell them yourself.\nFor anyone who isn't here, use \
         `/task reassign number:{} owner:`.",
        task.key.id
    ));
    for (id, name) in choices.iter().take(MAX_PEOPLE) {
        let argument = format!("{}/{id}", task.key);
        message = message.button(text::button("give", &argument, name, ButtonStyle::Primary)?);
    }
    back(message)
}
