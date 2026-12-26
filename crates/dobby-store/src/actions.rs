//! Changes waiting for approval, and their single execution. The rules are in
//! [`dobby_core::action`]; here each step is one transaction.

use crate::{DbContext, Store, audit, from_db, from_ms, to_db, to_ms};
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::{ActionEvent, ActionOutcome, ActionState, ApprovalRule, NewAction, Parameters},
    ids::{ActionId, UserId},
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
    pub state: ActionState,
    pub approvers: Vec<UserId>,
    pub expires_at: Timestamp,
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
        let nonce = crate::random_hex()?;
        let approval = serde_json::to_string(&action.approval)
            .map_err(|error| Error::internal("proposing an action").caused_by(error))?;
        self.0
            .write("proposing an action", move |db| {
                db.execute(
                    "INSERT INTO pending_actions
                         (requester_id, tool, target, parameters, approval, nonce, created_at,
                          expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        to_db(action.requester.get()),
                        action.tool,
                        action.target,
                        action.parameters.as_json(),
                        approval,
                        nonce,
                        to_ms(now),
                        to_ms(action.expires_at),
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
                action.state = change(db, id, action.state, ActionEvent::Claim)?;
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
                change(db, id, action.state, ActionEvent::Cancel)?;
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
                let state = change(db, id, state, outcome.event())?;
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
                    let state = change(db, *id, from, event)?;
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
        .context(context)?;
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
) -> Result<ActionState> {
    let context = "changing an action's state";
    let to = from.after(event)?;
    let changed = db
        .execute(
            "UPDATE pending_actions SET state = ?1 WHERE id = ?2 AND state = ?3",
            params![to.as_str(), id.get(), from.as_str()],
        )
        .context(context)?;
    if changed == 1 { Ok(to) } else { Err(Error::new(ErrorKind::Conflict, context)) }
}

fn load(db: &Connection, id: ActionId) -> rusqlite::Result<Option<ActionRecord>> {
    let action = db
        .query_row(
            "SELECT requester_id, tool, target, parameters, approval, state, expires_at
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
        expires_at: from_ms(row.get(6)?)?,
    })
}

fn record(
    db: &Connection,
    now: Timestamp,
    actor: Option<UserId>,
    id: ActionId,
    what: &str,
    outcome: &str,
) -> rusqlite::Result<()> {
    audit::insert(db, now, actor, what, &format!("action:{id}"), outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, store};
    use serde_json::json;

    const ASKER: UserId = UserId::new(1);
    const OFFICER: UserId = UserId::new(2);

    fn action(approval: ApprovalRule) -> NewAction {
        NewAction {
            requester: ASKER,
            tool: "post".into(),
            target: "instagram".into(),
            parameters: Parameters::new(&json!({"caption": "synthetic"})),
            approval,
            expires_at: at(100),
        }
    }

    async fn approve(
        store: &Store,
        card: &ProposedAction,
        who: UserId,
        now: i64,
    ) -> Result<Approval> {
        let level = AccessLevel::Officer;
        store.actions().approve(card.id, card.nonce.clone(), who, level, at(now)).await
    }

    #[tokio::test]
    async fn pressing_approve_twice_runs_it_once() {
        let (store, _folder) = store();
        let card = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
        let (first, second) =
            tokio::join!(approve(&store, &card, ASKER, 2), approve(&store, &card, ASKER, 2));
        let claims: Vec<_> = [first, second].into_iter().filter_map(Result::ok).collect();
        assert_eq!(claims.len(), 1);
        let Some(Approval::Claimed(claimed)) = claims.into_iter().next() else { panic!() };
        assert_eq!(claimed.action().parameters.as_json(), r#"{"caption":"synthetic"}"#);
        assert_eq!(claimed.action().state, ActionState::Executing);
        let done = store.actions().finish(claimed, ActionOutcome::Done, Some("p1".into()), at(3));
        assert_eq!(done.await.unwrap(), ActionState::Done);
        let again = approve(&store, &card, ASKER, 4).await.unwrap_err();
        assert_eq!(again.kind(), ErrorKind::Conflict);

        let log = store.audit().latest(10).await.unwrap();
        assert_eq!(log.len(), 3);
        assert!(!format!("{log:?}").contains("synthetic"));
    }

    #[tokio::test]
    async fn two_people_approve_when_two_are_needed() {
        let (store, _folder) = store();
        let rule = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
        let card = store.actions().propose(action(rule), at(1)).await.unwrap();
        assert!(approve(&store, &card, OFFICER, 2).await.is_err());
        assert!(matches!(approve(&store, &card, ASKER, 2).await, Ok(Approval::NeedsSecond)));
        assert!(approve(&store, &card, ASKER, 3).await.is_err());
        let approval = approve(&store, &card, OFFICER, 3).await.unwrap();
        let Approval::Claimed(claimed) = approval else { panic!() };
        assert_eq!(claimed.action().approvers, [ASKER, OFFICER]);
    }

    #[tokio::test]
    async fn a_wrong_nonce_a_stranger_and_a_late_press_do_nothing() {
        let (store, _folder) = store();
        let card = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
        let wrong = ProposedAction { nonce: Nonce::new("wrong"), ..card.clone() };
        assert_eq!(
            approve(&store, &wrong, ASKER, 2).await.unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            approve(&store, &card, OFFICER, 2).await.unwrap_err().kind(),
            ErrorKind::NotAllowed
        );
        assert_eq!(
            approve(&store, &card, ASKER, 100).await.unwrap_err().kind(),
            ErrorKind::Expired
        );
        let cancel = |by| store.actions().cancel(card.id, card.nonce.clone(), by, at(3));
        assert!(cancel(OFFICER).await.is_err());
        cancel(ASKER).await.unwrap();
        assert!(approve(&store, &card, ASKER, 4).await.is_err());
        assert!(!format!("{card:?}").contains(card.nonce.as_str()));
    }

    #[tokio::test]
    async fn a_late_result_does_not_overwrite_unknown() {
        let (store, _folder) = store();
        let card = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
        let Ok(Approval::Claimed(claimed)) = approve(&store, &card, ASKER, 2).await else {
            panic!()
        };
        store.actions().recover(at(3)).await.unwrap();
        let late = store.actions().finish(claimed, ActionOutcome::Done, None, at(4)).await;
        assert_eq!(late.unwrap_err().kind(), ErrorKind::Conflict);
        let record = store.actions().get(card.id).await.unwrap().unwrap();
        assert_eq!((record.state, record.approvers), (ActionState::Unknown, vec![ASKER]));
        assert_eq!(store.actions().get(ActionId::new(99)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_restart_makes_a_running_action_unknown_and_old_cards_expire() {
        let (store, folder) = store();
        let running =
            store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
        let waiting =
            store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
        approve(&store, &running, ASKER, 2).await.unwrap();
        drop(store);

        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        assert_eq!(store.actions().recover(at(3)).await.unwrap(), [running.id]);
        let state = store.actions().get(running.id).await.unwrap().unwrap().state;
        assert_eq!(state, ActionState::Unknown);
        assert!(approve(&store, &running, ASKER, 4).await.is_err(), "never tried again");
        assert_eq!(store.actions().expire(at(99)).await.unwrap(), []);
        assert_eq!(store.actions().expire(at(100)).await.unwrap(), [waiting.id]);
    }
}
