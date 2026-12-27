//! Changes waiting for approval, and their single execution. The rules are in
//! [`dobby_core::action`]; here each step is one transaction.

use crate::{DbContext, Reindex, Store, audit, from_db, from_ms, to_db, to_ms};
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::{ActionEvent, ActionOutcome, ActionState, ApprovalRule, NewAction, Parameters},
    ids::{ActionId, ChannelId, MessageId, UserId},
    ports::discord::MessageRef,
};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::fmt;

const APPROVING: &str = "approving an action";

/// The secret in a card's buttons. It works until the action leaves `pending`. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct Nonce(String);

impl Nonce {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposedAction {
    pub id: ActionId,
    pub nonce: Nonce,
}

/// An action as stored. Cards are made from this, never from what the model said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRecord {
    pub id: ActionId,
    pub requester: UserId,
    pub tool: String,
    pub target: String,
    pub parameters: Parameters,
    pub approval: ApprovalRule,
    /// Names this action to other services, so that a repeat changes nothing. Random.
    pub key: String,
    pub state: ActionState,
    pub approvers: Vec<UserId>,
    /// How many files the card showed.
    pub files: u32,
    pub expires_at: Timestamp,
    /// The message with the buttons, once it was sent.
    pub card: Option<MessageRef>,
}

/// The right to run one action once. Only an approval makes it, and finishing uses it up.
#[derive(Debug)]
pub struct ClaimedAction(ActionRecord);

impl ClaimedAction {
    pub fn action(&self) -> &ActionRecord {
        &self.0
    }
}

#[derive(Debug)]
pub enum Approval {
    /// Recorded; a second person has to approve too.
    NeedsSecond,
    /// That was the last approval. Run it now.
    Claimed(ClaimedAction),
}

#[derive(Clone, Copy)]
pub struct Actions<'a>(pub(crate) &'a Store);

impl Actions<'_> {
    pub async fn propose(self, action: NewAction, now: Timestamp) -> Result<ProposedAction> {
        let (nonce, key) = (crate::random_hex()?, crate::random_hex()?);
        let approval = serde_json::to_string(&action.approval)
            .map_err(|error| Error::internal("proposing an action").caused_by(error))?;
        self.0
            .write("proposing an action", move |db| {
                db.execute(
                    "INSERT INTO pending_actions
                         (requester_id, tool, target, parameters, approval, nonce, created_at,
                          expires_at, key, files)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        to_db(action.requester.get()),
                        action.tool,
                        action.target,
                        action.parameters.as_json(),
                        approval,
                        nonce,
                        to_ms(now),
                        to_ms(action.expires_at),
                        key,
                        action.files,
                    ],
                )?;
                let id = ActionId::new(db.last_insert_rowid());
                record(db, now, Some(action.requester), id, "action.propose", "pending")?;
                Ok(ProposedAction { id, nonce: Nonce(nonce) })
            })
            .await
    }

    pub async fn get(self, id: ActionId) -> Result<Option<ActionRecord>> {
        self.0.read("reading an action", move |db| load(db, id)).await
    }

    /// The action, if a card with this nonce may still change it.
    pub async fn pending(self, id: ActionId, nonce: Nonce, now: Timestamp) -> Result<ActionRecord> {
        self.0.transact("finding a pending action", move |db| pending(db, id, &nonce, now)).await
    }

    /// Remembers where the card is.
    pub async fn sent(self, id: ActionId, card: MessageRef) -> Result<()> {
        self.0
            .write("saving where a card is", move |db| {
                db.execute(
                    "UPDATE pending_actions SET card_channel_id = ?2, card_message_id = ?3
                     WHERE id = ?1",
                    params![id.get(), to_db(card.channel.get()), to_db(card.message.get())],
                )
            })
            .await
            .map(drop)
    }

    /// The actions that ended between these times and whose requesters don't know it yet.
    pub async fn untold(self, from: Timestamp, to: Timestamp) -> Result<Vec<ActionRecord>> {
        self.0
            .read("finding what people were not told", move |db| {
                let ids = db
                    .prepare(
                        "SELECT id FROM pending_actions
                         WHERE told_at IS NULL AND ended_at BETWEEN ?1 AND ?2 ORDER BY ended_at",
                    )?
                    .query_map([to_ms(from), to_ms(to)], |row| row.get(0).map(ActionId::new))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                ids.into_iter().filter_map(|id| load(db, id).transpose()).collect()
            })
            .await
    }

    /// The requester knows how it ended.
    pub async fn told(self, id: ActionId, now: Timestamp) -> Result<()> {
        self.0
            .write("saving that someone was told", move |db| {
                db.execute(
                    "UPDATE pending_actions SET told_at = ?2 WHERE id = ?1",
                    params![id.get(), to_ms(now)],
                )
            })
            .await
            .map(drop)
    }

    /// Removes the content of actions that ended before then, such as a post's text, from the
    /// database's files too. Who did what stays. Returns how many.
    pub async fn forget_content(self, before: Timestamp) -> Result<usize> {
        self.0
            .purge("removing old actions' content", Reindex::Soon, move |db| {
                db.execute(
                    "UPDATE pending_actions SET parameters = '{}'
                     WHERE ended_at < ?1 AND parameters <> '{}'",
                    [to_ms(before)],
                )
            })
            .await
    }

    /// Adds `approver`'s approval. The last one needed also claims the action, in the same
    /// transaction, so it runs once however often the button is pressed.
    pub async fn approve(
        self,
        id: ActionId,
        nonce: Nonce,
        approver: UserId,
        level: AccessLevel,
        now: Timestamp,
    ) -> Result<Approval> {
        self.0
            .transact(APPROVING, move |db| {
                let mut action = pending(db, id, &nonce, now)?;
                action.approval.check(action.requester, &action.approvers, approver, level)?;
                let store = |db: &Connection| {
                    db.execute(
                        "INSERT INTO action_approvals VALUES (?1, ?2, ?3)",
                        params![id.get(), to_db(approver.get()), to_ms(now)],
                    )?;
                    record(db, now, Some(approver), id, "action.approve", "done")
                };
                store(db).context(APPROVING)?;
                action.approvers.push(approver);
                if action.approvers.len() < action.approval.required() {
                    return Ok(Approval::NeedsSecond);
                }
                action.state = change(db, id, action.state, ActionEvent::Claim, now)?;
                db.execute(
                    "INSERT INTO executions (action_id, started_at) VALUES (?1, ?2)",
                    params![id.get(), to_ms(now)],
                )
                .context(APPROVING)?;
                Ok(Approval::Claimed(ClaimedAction(action)))
            })
            .await
    }

    /// The requester takes it back.
    pub async fn cancel(
        self,
        id: ActionId,
        nonce: Nonce,
        by: UserId,
        now: Timestamp,
    ) -> Result<()> {
        self.0
            .transact("cancelling an action", move |db| {
                let action = pending(db, id, &nonce, now)?;
                if action.requester != by {
                    return Err(Error::new(ErrorKind::NotAllowed, "cancelling an action")
                        .told("Only the person who asked for this can cancel it."));
                }
                change(db, id, action.state, ActionEvent::Cancel, now)?;
                record(db, now, Some(by), id, "action.cancel", "cancelled")
                    .context("cancelling an action")
            })
            .await
    }

    /// Records how the execution ended. `external_id` is the result's ID in the other service.
    pub async fn finish(
        self,
        claimed: ClaimedAction,
        outcome: ActionOutcome,
        external_id: Option<String>,
        now: Timestamp,
    ) -> Result<ActionState> {
        self.0
            .transact("finishing an action", move |db| {
                let ActionRecord { id, state, requester, .. } = claimed.0;
                let state = change(db, id, state, outcome.event(), now)?;
                let store = |db: &Connection| {
                    db.execute(
                        "UPDATE executions SET finished_at = ?2, external_id = ?3
                         WHERE action_id = ?1",
                        params![id.get(), to_ms(now), external_id],
                    )?;
                    record(db, now, Some(requester), id, "action.execute", state.as_str())
                };
                store(db).context("finishing an action")?;
                Ok(state)
            })
            .await
    }

    /// For startup, before anything runs: what was executing when Dobby stopped becomes `unknown`.
    /// Returns those, so their requesters can be told.
    pub async fn recover(self, now: Timestamp) -> Result<Vec<ActionId>> {
        self.close("recovering actions", ActionState::Executing, ActionEvent::LoseTrack, now).await
    }

    /// Closes the actions nobody approved in time and returns them.
    pub async fn expire(self, now: Timestamp) -> Result<Vec<ActionId>> {
        self.close("expiring actions", ActionState::Pending, ActionEvent::Expire, now).await
    }

    async fn close(
        self,
        context: &'static str,
        from: ActionState,
        event: ActionEvent,
        now: Timestamp,
    ) -> Result<Vec<ActionId>> {
        self.0
            .transact(context, move |db| {
                let find = || {
                    db.prepare(
                        "SELECT id FROM pending_actions
                         WHERE state = ?1 AND (state = 'executing' OR expires_at <= ?2)",
                    )?
                    .query_map(params![from.as_str(), to_ms(now)], |row| {
                        row.get(0).map(ActionId::new)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
                };
                let ids = find().context(context)?;
                for id in &ids {
                    let state = change(db, *id, from, event, now)?;
                    record(db, now, None, *id, "action.close", state.as_str()).context(context)?;
                }
                Ok(ids)
            })
            .await
    }
}

/// The action, if this nonce may still act on it.
fn pending(db: &Connection, id: ActionId, nonce: &Nonce, now: Timestamp) -> Result<ActionRecord> {
    let context = "finding a pending action";
    let known: Option<String> = db
        .query_row("SELECT nonce FROM pending_actions WHERE id = ?1", [id.get()], |row| row.get(0))
        .optional()
        .context(context)?
        .flatten();
    let action = load(db, id).context(context)?;
    match (known, action) {
        (Some(known), Some(action)) if known == nonce.0 => match action.state {
            ActionState::Pending if now < action.expires_at => Ok(action),
            ActionState::Pending | ActionState::Expired => {
                Err(Error::new(ErrorKind::Expired, context))
            }
            _ => Err(Error::new(ErrorKind::Conflict, context)),
        },
        _ => Err(Error::new(ErrorKind::NotFound, context)),
    }
}

/// Moves the action on, if it is still in the state it was read in.
fn change(
    db: &Connection,
    id: ActionId,
    from: ActionState,
    event: ActionEvent,
    now: Timestamp,
) -> Result<ActionState> {
    let context = "changing an action's state";
    let to = from.after(event)?;
    let changed = db
        .execute(
            "UPDATE pending_actions SET state = ?1, ended_at = ?4 WHERE id = ?2 AND state = ?3",
            params![to.as_str(), id.get(), from.as_str(), to.is_final().then(|| to_ms(now))],
        )
        .context(context)?;
    if changed == 1 { Ok(to) } else { Err(Error::new(ErrorKind::Conflict, context)) }
}

fn load(db: &Connection, id: ActionId) -> rusqlite::Result<Option<ActionRecord>> {
    let action = db
        .query_row(
            "SELECT requester_id, tool, target, parameters, approval, state, expires_at, key,
                    card_channel_id, card_message_id, files
             FROM pending_actions WHERE id = ?1",
            [id.get()],
            |row| read(row, id),
        )
        .optional()?;
    let Some(mut action) = action else { return Ok(None) };
    action.approvers = db
        .prepare(
            "SELECT approver_id FROM action_approvals WHERE action_id = ?1 ORDER BY approved_at",
        )?
        .query_map([id.get()], |row| row.get(0).map(|id| UserId::new(from_db(id))))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(action))
}

fn read(row: &Row<'_>, id: ActionId) -> rusqlite::Result<ActionRecord> {
    let json = |index| -> rusqlite::Result<serde_json::Value> {
        let text: String = row.get(index)?;
        serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)
    };
    let state: String = row.get(5)?;
    Ok(ActionRecord {
        id,
        requester: UserId::new(from_db(row.get(0)?)),
        tool: row.get(1)?,
        target: row.get(2)?,
        parameters: Parameters::new(&json(3)?),
        approval: serde_json::from_value(json(4)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
        state: ActionState::parse(&state).ok_or(rusqlite::Error::InvalidQuery)?,
        approvers: Vec::new(),
        files: row.get(10)?,
        expires_at: from_ms(row.get(6)?)?,
        key: row.get(7)?,
        card: match (row.get(8)?, row.get(9)?) {
            (Some(channel), Some(message)) => Some(MessageRef {
                channel: ChannelId::new(from_db(channel)),
                message: MessageId::new(from_db(message)),
            }),
            _ => None,
        },
    })
}

fn record(
    db: &Connection,
    now: Timestamp,
    actor: Option<UserId>,
    id: ActionId,
    what: &'static str,
    outcome: &'static str,
) -> rusqlite::Result<()> {
    audit::insert(db, now, actor, what, ("action", id.get()), outcome)
}

#[cfg(test)]
mod tests;
