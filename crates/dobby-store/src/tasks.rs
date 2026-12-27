//! Tasks, the offers to take them, and what each person wants to hear. Who may do what to a task is
//! decided here, in the same transaction as the change.

mod reminders;

use crate::{DbContext, Store, audit, from_db, from_ms, messages::Fingerprint, to_db, to_ms};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::{MeetingId, MessageId, TaskId, UserId},
    ports::discord::ChannelPlace,
};
use jiff::{SignedDuration, Timestamp, civil::Date};
use rusqlite::{Connection, OptionalExtension, Params, Row, params, types::Type};
use std::{fmt, str::FromStr};

mod removal;

pub(crate) use removal::forget_channel;

/// How many tasks one person may offer another in 24 hours. Deleting a task doesn't make room.
pub const MAX_OFFERS_A_DAY: u32 = 5;
/// A person gets no two DMs with offers closer together than this, whoever the offers are from.
pub const BETWEEN_OFFER_DMS: SignedDuration = SignedDuration::from_hours(3);
/// Of one DM, so that each has its buttons. The rest waits for the next one.
pub const MAX_OFFERS_IN_A_DM: usize = 10;

const DAY: SignedDuration = SignedDuration::from_hours(24);
/// How long finished and declined tasks are kept.
const KEEP_CLOSED: SignedDuration = SignedDuration::from_hours(24 * 30);
/// How long someone sees that their proposal was accepted.
const SHOW_ACCEPTED: SignedDuration = SignedDuration::from_hours(24 * 7);

/// Names a task in a button. A number alone could mean another task after a restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskKey {
    pub id: TaskId,
    created_at: i64,
}

impl fmt::Display for TaskKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.id, self.created_at)
    }
}

impl FromStr for TaskKey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let parts = text.split_once('.').and_then(|(id, created_at)| {
            Some(Self { id: TaskId::new(id.parse().ok()?), created_at: created_at.parse().ok()? })
        });
        parts.ok_or(Error::new(ErrorKind::InvalidInput, "reading a task's key"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskEvent {
    /// The dashboard's ID.
    pub id: String,
    pub title: Sensitive,
}

#[derive(Clone, Debug)]
pub struct NewTask {
    pub title: Sensitive,
    pub by: UserId,
    pub owner: UserId,
    pub due: Option<Date>,
    pub event: Option<TaskEvent>,
    /// Where it was made. A task without a place is never in the digest.
    pub place: Option<ChannelPlace>,
    pub meeting: Option<MeetingId>,
    /// The messages it came from, as they were when they were read.
    pub sources: Vec<(MessageId, Fingerprint)>,
    /// If the messages are from a channel that Dobby remembers: since when it did as the work on them
    /// began, from [`Channels::remembered`](crate::Channels::remembered).
    pub remembered_since: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    /// Nobody has it yet.
    Offered,
    Accepted,
    Done,
    Declined,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferState {
    Waiting,
    Accepted,
    Declined,
    Withdrawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    id: i64,
    pub from: UserId,
    pub to: UserId,
    pub state: OfferState,
    pub sent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub key: TaskKey,
    pub title: Sensitive,
    pub by: UserId,
    /// While it is [`TaskState::Offered`], whom it was offered to.
    pub owner: UserId,
    pub state: TaskState,
    pub due: Option<Date>,
    pub snoozed_until: Option<Date>,
    pub event: Option<Sensitive>,
    pub from_meeting: bool,
    /// The newest one.
    pub offer: Option<Offer>,
}

impl Task {
    /// The offer that nobody answered yet.
    pub fn waiting(&self) -> Option<Offer> {
        self.offer.filter(|offer| offer.state == OfferState::Waiting)
    }
}

/// A person's tasks, those due first at the top.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskList {
    /// Offered to them.
    pub waiting: Vec<Task>,
    pub own: Vec<Task>,
    /// What they offered others: unanswered, declined in the last 30 days, or accepted in the last 7.
    pub proposed: Vec<Task>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reachable {
    pub muted: bool,
    pub dms_closed: bool,
    /// When they last got a DM with offers.
    pub asked_at: Option<Timestamp>,
}

impl Reachable {
    pub fn by_dm(self) -> bool {
        !self.muted && !self.dms_closed
    }
}

#[derive(Clone, Copy)]
pub struct Tasks<'a>(pub(crate) &'a Store);

impl Tasks<'_> {
    /// Adds a task. One that someone makes for themselves is accepted; every other is an offer. From a
    /// meeting, a repeat of the same task is ignored and gives `None`. Refused if one of its messages
    /// was edited or deleted meanwhile, or their channel was turned off.
    pub async fn add(self, new: NewTask, today: Date, now: Timestamp) -> Result<Option<TaskKey>> {
        const CONTEXT: &str = "adding a task";
        self.0
            .transact(CONTEXT, move |db| {
                let meeting = new.meeting.map(MeetingId::get);
                let (by, owner) = (to_db(new.by.get()), to_db(new.owner.get()));
                let title = new.title.expose();
                let due = new.due.map(|due| due.to_string());
                let known = db
                    .prepare_cached(
                        "SELECT 1 FROM tasks AS t WHERE meeting_id = ?1 AND title = ?2 AND due_on IS ?3
                         AND (owner_id = ?4
                             OR EXISTS (SELECT 1 FROM task_offers WHERE task_id = t.id AND to_id = ?4))",
                    )
                    .and_then(|mut find| find.exists(params![meeting, title, due, owner]))
                    .context(CONTEXT)?;
                if known {
                    return Ok(None);
                }
                if sources_gone(db, &new).context(CONTEXT)? {
                    return Err(Error::new(ErrorKind::Conflict, CONTEXT)
                        .told("The message it came from was edited or deleted."));
                }
                if was_forgotten(db, &new).context(CONTEXT)? {
                    return Err(Error::new(ErrorKind::Conflict, CONTEXT)
                        .told("Dobby doesn't remember the channel it came from any more."));
                }
                let is_own = new.by == new.owner && meeting.is_none();
                let state = if is_own { "accepted" } else { "offered" };
                let remind_on = new.due.filter(|_| is_own).and_then(|due| first_reminder(due, today));
                let insert = || {
                    db.execute(
                        "INSERT INTO tasks (title, created_by, owner_id, state, due_on, channel_id,
                             parent_id, meeting_id, event_id, event_title, remind_on, created_at,
                             updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                        params![
                            title,
                            by,
                            owner,
                            state,
                            due,
                            new.place.map(|place| to_db(place.id.get())),
                            new.place.and_then(|place| place.parent).map(|id| to_db(id.get())),
                            meeting,
                            new.event.as_ref().map(|event| &event.id),
                            new.event.as_ref().map(|event| event.title.expose()),
                            remind_on.map(|day| day.to_string()),
                            to_ms(now),
                        ],
                    )?;
                    let id = db.last_insert_rowid();
                    for (message, seen) in &new.sources {
                        db.execute(
                            "INSERT OR IGNORE INTO task_sources VALUES (?1, ?2, ?3)",
                            params![id, to_db(message.get()), seen.0],
                        )?;
                    }
                    record(db, now, new.by, "task.add", TaskId::new(id))?;
                    Ok(id)
                };
                let id = TaskId::new(insert().context(CONTEXT)?);
                if !is_own {
                    offer(db, id, new.by, new.owner, now)?;
                }
                Ok(Some(TaskKey { id, created_at: to_ms(now) }))
            })
            .await
    }

    /// The owner offers their task to someone else, and keeps it until that person accepts. Nobody is
    /// asked again while they think about it, or after they said no.
    pub async fn hand_over(
        self,
        key: TaskKey,
        owner: UserId,
        to: UserId,
        now: Timestamp,
    ) -> Result<Task> {
        const CONTEXT: &str = "handing a task over";
        self.0
            .transact(CONTEXT, move |db| {
                owned(db, key, owner)?;
                if owner == to {
                    return Err(Error::new(ErrorKind::InvalidInput, CONTEXT)
                        .told("That task is yours already."));
                }
                let refusal = match earlier_answer(db, key.id, to).context(CONTEXT)? {
                    Some(OfferState::Waiting) => Some("You already asked them."),
                    Some(OfferState::Declined) => Some("They said no to this task."),
                    _ => None,
                };
                if let Some(refusal) = refusal {
                    return Err(Error::new(ErrorKind::Conflict, CONTEXT).told(refusal));
                }
                withdraw(db, key.id).context(CONTEXT)?;
                offer(db, key.id, owner, to, now)?;
                record(db, now, owner, "task.hand_over", key.id).context(CONTEXT)?;
                get(db, key)
            })
            .await
    }

    /// Answers the offer that waits for this person.
    pub async fn answer(
        self,
        key: TaskKey,
        person: UserId,
        accept: bool,
        today: Date,
        now: Timestamp,
    ) -> Result<Task> {
        const CONTEXT: &str = "answering an offered task";
        self.0
            .transact(CONTEXT, move |db| {
                let task = get(db, key)?;
                match task.offer {
                    Some(offer) if offer.to != person => {
                        return Err(Error::new(ErrorKind::NotAllowed, CONTEXT));
                    }
                    Some(Offer { state: OfferState::Waiting, .. }) => {}
                    _ => return Err(Error::new(ErrorKind::Conflict, CONTEXT)),
                }
                let (answer, action) =
                    if accept { ("accepted", "task.accept") } else { ("declined", "task.decline") };
                let write = || {
                    db.execute(
                        "UPDATE task_offers SET state = ?2, answered_at = ?3
                         WHERE task_id = ?1 AND state = 'waiting'",
                        params![key.id.get(), answer, to_ms(now)],
                    )?;
                    if accept {
                        let remind_on = task.due.and_then(|due| first_reminder(due, today));
                        db.execute(
                            "UPDATE tasks SET state = 'accepted', owner_id = ?2, remind_on = ?3,
                                 snoozed_until = NULL, updated_at = ?4 WHERE id = ?1",
                            params![
                                key.id.get(),
                                to_db(person.get()),
                                remind_on.map(|day| day.to_string()),
                                to_ms(now)
                            ],
                        )?;
                    } else {
                        // One that was to be handed over stays with its owner.
                        db.execute(
                            "UPDATE tasks SET state = 'declined', updated_at = ?2
                             WHERE id = ?1 AND state = 'offered'",
                            params![key.id.get(), to_ms(now)],
                        )?;
                    }
                    record(db, now, person, action, key.id)
                };
                write().context(CONTEXT)?;
                get(db, key)
            })
            .await
    }

    pub async fn finish(self, key: TaskKey, owner: UserId, now: Timestamp) -> Result<Task> {
        const CONTEXT: &str = "finishing a task";
        self.0
            .transact(CONTEXT, move |db| {
                owned(db, key, owner)?;
                withdraw(db, key.id).context(CONTEXT)?;
                db.execute(
                    "UPDATE tasks SET state = 'done', remind_on = NULL, snoozed_until = NULL,
                         updated_at = ?2 WHERE id = ?1",
                    params![key.id.get(), to_ms(now)],
                )
                .context(CONTEXT)?;
                record(db, now, owner, "task.done", key.id).context(CONTEXT)?;
                get(db, key)
            })
            .await
    }

    /// No reminder of it before `until`, and one on that day.
    pub async fn snooze(
        self,
        key: TaskKey,
        owner: UserId,
        until: Date,
        now: Timestamp,
    ) -> Result<Task> {
        const CONTEXT: &str = "snoozing a task";
        self.0
            .transact(CONTEXT, move |db| {
                owned(db, key, owner)?;
                db.execute(
                    "UPDATE tasks SET remind_on = ?2, snoozed_until = ?2, updated_at = ?3 WHERE id = ?1",
                    params![key.id.get(), until.to_string(), to_ms(now)],
                )
                .context(CONTEXT)?;
                get(db, key)
            })
            .await
    }

    /// Whose the task with this number is, or whom it was offered to.
    pub async fn owner(self, id: TaskId) -> Result<Option<UserId>> {
        self.0
            .read("reading whose a task is", move |db| {
                db.query_row("SELECT owner_id FROM tasks WHERE id = ?1", [id.get()], |row| {
                    Ok(UserId::new(from_db(row.get(0)?)))
                })
                .optional()
            })
            .await
    }

    /// Every open task, to find those that nobody can look after any more.
    pub async fn open(self) -> Result<Vec<Task>> {
        let filter = "t.state IN ('offered', 'accepted')";
        self.0.read("listing all tasks", move |db| select(db, filter, [])).await
    }

    /// The person's own open task with this number.
    pub async fn own(self, id: TaskId, owner: UserId) -> Result<Task> {
        let found = self
            .0
            .read("reading a task", move |db| {
                let filter = "t.id = ?1 AND t.owner_id = ?2 AND t.state = 'accepted'";
                select(db, filter, params![id.get(), to_db(owner.get())])
            })
            .await?;
        found.into_iter().next().ok_or(no_such_task("reading a task"))
    }

    pub async fn list(self, person: UserId, now: Timestamp) -> Result<TaskList> {
        self.0
            .read("listing tasks", move |db| {
                let person = to_db(person.get());
                Ok(TaskList {
                    waiting: select(db, "o.state = 'waiting' AND o.to_id = ?1", [person])?,
                    own: select(db, "t.owner_id = ?1 AND t.state = 'accepted'", [person])?,
                    proposed: select(
                        db,
                        "t.owner_id <> ?1 AND (
                             (t.created_by = ?1 AND (t.state = 'offered'
                                 OR (t.state = 'declined' AND t.updated_at > ?2)))
                             OR (t.state IN ('accepted', 'done') AND EXISTS (
                                 SELECT 1 FROM task_offers AS a
                                 WHERE a.task_id = t.id AND a.from_id = ?1 AND a.to_id = t.owner_id
                                     AND a.state = 'accepted' AND a.answered_at > ?3)))",
                        [person, to_ms(now - KEEP_CLOSED), to_ms(now - SHOW_ACCEPTED)],
                    )?,
                })
            })
            .await
    }

    /// Takes the offers this person has not been sent, at most [`MAX_OFFERS_IN_A_DM`], and marks them
    /// as sent. So send them now: nobody else gets them. None for someone who doesn't want DMs. After a
    /// restore, `since` leaves out those from before, which may have been sent.
    pub async fn claim_offers(
        self,
        person: UserId,
        since: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Vec<Task>> {
        self.0
            .write("claiming offered tasks", move |db| {
                if !reachable(db, person)?.by_dm() {
                    return Ok(vec![]);
                }
                let mut tasks = select(
                    db,
                    "o.state = 'waiting' AND o.to_id = ?1 AND o.sent_at IS NULL AND o.created_at > ?2",
                    [to_db(person.get()), since.map_or(i64::MIN, to_ms)],
                )?;
                tasks.truncate(MAX_OFFERS_IN_A_DM);
                if !tasks.is_empty() {
                    mark_sent(db, person, &tasks, Some(now))?;
                }
                Ok(tasks)
            })
            .await
    }

    /// The DM was certainly not sent.
    pub async fn release_offers(self, person: UserId, tasks: Vec<Task>) -> Result<()> {
        self.0.write("releasing offered tasks", move |db| mark_sent(db, person, &tasks, None)).await
    }

    pub async fn reachable(self, person: UserId) -> Result<Reachable> {
        self.0.read("reading who wants DMs", move |db| reachable(db, person)).await
    }

    /// Turning them on again also forgets that the person's DMs were closed.
    pub async fn mute(self, person: UserId, muted: bool, now: Timestamp) -> Result<()> {
        self.0
            .write("muting reminders", move |db| {
                db.execute(
                    "INSERT INTO task_people (person_id, muted_at) VALUES (?1, ?2)
                     ON CONFLICT (person_id) DO UPDATE SET muted_at = excluded.muted_at,
                         unreachable_at = iif(excluded.muted_at IS NULL, NULL, unreachable_at)",
                    params![to_db(person.get()), muted.then_some(to_ms(now))],
                )
                .map(drop)
            })
            .await
    }

    /// Their DMs are closed: nothing more is sent, and the last one didn't arrive.
    pub async fn dms_closed(self, person: UserId, now: Timestamp) -> Result<()> {
        self.0
            .write("noting closed DMs", move |db| {
                db.execute(
                    "INSERT INTO task_people (person_id, unreachable_at) VALUES (?1, ?2)
                     ON CONFLICT (person_id) DO UPDATE SET
                         unreachable_at = excluded.unreachable_at, asked_at = NULL",
                    params![to_db(person.get()), to_ms(now)],
                )
                .map(drop)
            })
            .await
    }
}

/// The day before the due date, or on it if that is too late. A person who accepts a task today needs
/// no reminder today.
fn first_reminder(due: Date, today: Date) -> Option<Date> {
    let before = due.yesterday().ok().filter(|day| *day > today);
    before.or(Some(due).filter(|due| *due > today))
}

fn no_such_task(context: &'static str) -> Error {
    Error::new(ErrorKind::NotFound, context)
        .told("You have no task with that number. `/task list` shows yours.")
}

fn record(
    db: &Connection,
    now: Timestamp,
    by: UserId,
    action: &'static str,
    id: TaskId,
) -> rusqlite::Result<()> {
    audit::insert(db, now, Some(by), action, ("task", id.get()), "done")
}

fn offer(db: &Connection, id: TaskId, from: UserId, to: UserId, now: Timestamp) -> Result<()> {
    const CONTEXT: &str = "offering a task";
    let recent: u32 = db
        .query_row(
            "SELECT count(*) FROM task_offers WHERE from_id = ?1 AND to_id = ?2 AND created_at > ?3",
            params![to_db(from.get()), to_db(to.get()), to_ms(now - DAY)],
            |row| row.get(0),
        )
        .context(CONTEXT)?;
    // Someone's own tasks from their meeting are for themselves.
    if from != to && recent >= MAX_OFFERS_A_DAY {
        // Not `RateLimited`: that would pass by itself in a minute.
        return Err(Error::new(ErrorKind::NotAllowed, CONTEXT)
            .told("You offered them as many tasks as you can in a day. Try again tomorrow."));
    }
    db.execute(
        "INSERT INTO task_offers (task_id, from_id, to_id, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![id.get(), to_db(from.get()), to_db(to.get()), to_ms(now)],
    )
    .context(CONTEXT)
    .map(drop)
}

fn withdraw(db: &Connection, id: TaskId) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE task_offers SET state = 'withdrawn' WHERE task_id = ?1 AND state = 'waiting'",
        [id.get()],
    )
}

/// What this person said to an earlier offer of this task: to the last one that wasn't taken back.
fn earlier_answer(db: &Connection, id: TaskId, to: UserId) -> rusqlite::Result<Option<OfferState>> {
    db.query_row(
        "SELECT state FROM task_offers WHERE task_id = ?1 AND to_id = ?2 AND state <> 'withdrawn'
         ORDER BY id DESC LIMIT 1",
        params![id.get(), to_db(to.get())],
        |row| Ok(offer_state(&row.get::<_, String>(0)?)),
    )
    .optional()
}

/// Whether a message the task came from was edited or deleted since it was read.
fn sources_gone(db: &Connection, new: &NewTask) -> rusqlite::Result<bool> {
    let channel = new.place.map(|place| to_db(place.id.get()));
    let parent = new.place.and_then(|place| place.parent).map(|id| to_db(id.get()));
    let mut find = db.prepare_cached(
        "SELECT 1 FROM deleted_messages WHERE message_id = ?1
         UNION ALL SELECT 1 FROM message_changes
             WHERE message_id = ?1 OR (kind = 'channel_deleted' AND channel_id IN (?3, ?4))
         UNION ALL SELECT 1 FROM deleted_channels WHERE channel_id IN (?3, ?4)
         UNION ALL SELECT 1 FROM messages WHERE id = ?1 AND content_hash <> ?2",
    )?;
    for (message, seen) in &new.sources {
        if find.exists(params![to_db(message.get()), seen.0, channel, parent])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the channel was turned off since the work on its messages began, even if it is on again.
fn was_forgotten(db: &Connection, new: &NewTask) -> rusqlite::Result<bool> {
    let Some(since) = new.remembered_since else { return Ok(false) };
    let channel = new.place.map(|place| to_db(place.id.get()));
    let parent = new.place.and_then(|place| place.parent).map(|id| to_db(id.get()));
    let is_remembered = db
        .prepare_cached(
            "SELECT 1 FROM memory_channels WHERE channel_id IN (?1, ?2) AND enabled_at = ?3",
        )?
        .exists(params![channel, parent, to_ms(since)])?;
    Ok(!is_remembered)
}

/// By offer, not by task: the task may have been offered to someone else since.
fn mark_sent(
    db: &Connection,
    person: UserId,
    tasks: &[Task],
    at: Option<Timestamp>,
) -> rusqlite::Result<()> {
    let at = at.map(to_ms);
    let mut mark = db.prepare_cached("UPDATE task_offers SET sent_at = ?2 WHERE id = ?1")?;
    for offer in tasks.iter().filter_map(|task| task.offer) {
        mark.execute(params![offer.id, at])?;
    }
    db.execute(
        "INSERT INTO task_people (person_id, asked_at) VALUES (?1, ?2)
         ON CONFLICT (person_id) DO UPDATE SET asked_at = excluded.asked_at",
        params![to_db(person.get()), at],
    )
    .map(drop)
}

fn get(db: &Connection, key: TaskKey) -> Result<Task> {
    const CONTEXT: &str = "reading a task";
    let filter = "t.id = ?1 AND t.created_at = ?2";
    let found = select(db, filter, [key.id.get(), key.created_at]).context(CONTEXT)?;
    let gone = Error::new(ErrorKind::NotFound, CONTEXT).told("That task is gone.");
    found.into_iter().next().ok_or(gone)
}

/// The task, if it is this person's and still open.
fn owned(db: &Connection, key: TaskKey, owner: UserId) -> Result<Task> {
    let task = get(db, key)?;
    if task.owner != owner {
        Err(Error::new(ErrorKind::NotAllowed, "changing a task"))
    } else if task.state == TaskState::Accepted {
        Ok(task)
    } else {
        Err(Error::new(ErrorKind::Conflict, "changing a task"))
    }
}

fn reachable(db: &Connection, person: UserId) -> rusqlite::Result<Reachable> {
    let found = db
        .prepare_cached(
            "SELECT muted_at IS NOT NULL, unreachable_at IS NOT NULL, asked_at FROM task_people
             WHERE person_id = ?1",
        )?
        .query_row([to_db(person.get())], |row| {
            let asked_at = row.get::<_, Option<i64>>(2)?.map(from_ms).transpose()?;
            Ok(Reachable { muted: row.get(0)?, dms_closed: row.get(1)?, asked_at })
        })
        .optional()?;
    Ok(found.unwrap_or_default())
}

/// Tasks `t` with their newest offer `o`.
fn select(db: &Connection, filter: &str, params: impl Params) -> rusqlite::Result<Vec<Task>> {
    let sql = format!(
        "SELECT t.id, t.created_at, t.title, t.created_by, t.owner_id, t.state, t.due_on,
             t.snoozed_until, t.event_title, t.meeting_id IS NOT NULL,
             o.from_id, o.to_id, o.state, o.sent_at IS NOT NULL, o.id
         FROM readable_tasks AS t LEFT JOIN task_offers AS o
             ON o.id = (SELECT max(id) FROM task_offers WHERE task_id = t.id)
         WHERE {filter} ORDER BY t.due_on IS NULL, t.due_on, t.id"
    );
    db.prepare_cached(&sql)?.query_map(params, task)?.collect()
}

fn offer_state(text: &str) -> OfferState {
    match text {
        "waiting" => OfferState::Waiting,
        "accepted" => OfferState::Accepted,
        "declined" => OfferState::Declined,
        _ => OfferState::Withdrawn,
    }
}

fn task(row: &Row<'_>) -> rusqlite::Result<Task> {
    let person = |at: usize| row.get(at).map(|id| UserId::new(from_db(id)));
    let offer = match row.get::<_, Option<String>>(12)? {
        None => None,
        Some(state) => Some(Offer {
            id: row.get(14)?,
            from: person(10)?,
            to: person(11)?,
            state: offer_state(&state),
            sent: row.get(13)?,
        }),
    };
    let created_at = row.get(1)?;
    from_ms(created_at)?;
    Ok(Task {
        key: TaskKey { id: TaskId::new(row.get(0)?), created_at },
        title: row.get::<_, String>(2)?.into(),
        by: person(3)?,
        owner: person(4)?,
        state: match row.get::<_, String>(5)?.as_str() {
            "offered" => TaskState::Offered,
            "accepted" => TaskState::Accepted,
            "done" => TaskState::Done,
            "declined" => TaskState::Declined,
            _ => TaskState::Cancelled,
        },
        due: date(row, 6)?,
        snoozed_until: date(row, 7)?,
        event: row.get::<_, Option<String>>(8)?.map(Sensitive::from),
        from_meeting: row.get(9)?,
        offer,
    })
}

fn date(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<Date>> {
    let text: Option<String> = row.get(at)?;
    text.map(|text| {
        text.parse().map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(at, Type::Text, Box::new(error))
        })
    })
    .transpose()
}

#[cfg(test)]
mod tests;
