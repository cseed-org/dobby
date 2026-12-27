//! Proposing changes and running approved ones. The cards' buttons are in
//! [`features::confirmations`](crate::features::confirmations); this is the only way to a tool that
//! writes.

use crate::{
    App, Caller,
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput},
};
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    action::{ActionOutcome, ActionState, ApprovalRule, NewAction, Parameters},
    output::Message,
    ports::discord::Attachment,
};
use dobby_store::{ActionRecord, ClaimedAction, ProposedAction};
use jiff::SignedDuration;
use serde_json::Value;
use std::time::Duration;

/// How long a card can be approved.
const CARD_LIFETIME: SignedDuration = SignedDuration::from_hours(24);
/// A write that takes longer may or may not have happened.
const TIME_LIMIT: Duration = Duration::from_secs(2 * 60);
const EXECUTING: &str = "executing an action";
const FILES_GONE: &str = "The files on the card can't be read any more. Ask me again.";
const UNSURE: &str = ErrorKind::Unsure.user_text();

/// A stored action and the card that shows it.
#[derive(Debug)]
pub struct Proposed {
    pub action: ProposedAction,
    /// Without buttons. They go on it with [`Message::button`], and so on its last part.
    pub card: Message,
}

/// A change that was prepared, and is not stored yet.
pub(crate) struct Draft {
    action: NewAction,
    card: Message,
}

impl Draft {
    pub(crate) const fn rule(&self) -> ApprovalRule {
        self.action.approval
    }
}

fn unsure(error: Error) -> (ActionState, Result<ToolOutput>) {
    (ActionState::Unknown, Err(error.told(UNSURE)))
}

impl App {
    /// Stores a change for approval. Nothing happens until then.
    pub async fn propose(&self, tool: &str, caller: Caller, arguments: Value) -> Result<Proposed> {
        let draft = self.draft(tool, caller, arguments, vec![]).await?;
        self.store_draft(draft).await
    }

    /// Prepares a change, with files that the person attached. Who has to approve it can depend on what
    /// it is, so only then is it known where its card may go.
    pub(crate) async fn draft(
        &self,
        tool: &str,
        caller: Caller,
        arguments: Value,
        files: Vec<Attachment>,
    ) -> Result<Draft> {
        let refuse = |kind| Error::new(kind, "proposing an action");
        let spec = self.registry.tool(tool).ok_or_else(|| refuse(ErrorKind::NotFound))?;
        let Effect::Write(_, handler) = &spec.effect else {
            return Err(refuse(ErrorKind::NotAllowed));
        };
        if spec.access > caller.level {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        let call = ToolCall { caller, arguments: Hidden(arguments), files };
        let Proposal { parameters: Hidden(parameters), card } = handler.prepare(self, call).await?;
        let files = u32::try_from(card.files().len())
            .map_err(|error| refuse(ErrorKind::InvalidInput).caused_by(error))?;
        let rule = spec.effect.rule_for(&parameters);
        let action = NewAction {
            requester: caller.user,
            tool: tool.to_owned(),
            target: handler.target(&parameters)?,
            parameters: Parameters::new(&parameters),
            approval: rule.ok_or_else(|| refuse(ErrorKind::NotAllowed))?,
            files,
            expires_at: self.now() + CARD_LIFETIME,
        };
        Ok(Draft { action, card })
    }

    pub(crate) async fn store_draft(&self, draft: Draft) -> Result<Proposed> {
        let Draft { action, card } = draft;
        let action = self.services.store.actions().propose(action, self.now()).await?;
        Ok(Proposed { action, card })
    }

    /// Runs the action once, with exactly the approved parameters, and records how it ended. The
    /// requester's access is checked again: it may have changed since they asked. The work goes on
    /// when the caller stops waiting.
    ///
    /// `Unknown` means it may have happened: never run it again. The error's text says so.
    pub async fn execute(&self, claimed: ClaimedAction) -> (ActionState, Result<ToolOutput>) {
        let app = self.clone();
        let work = self.tasks.spawn(async move { app.execute_and_record(claimed).await });
        work.await.unwrap_or_else(|error| unsure(Error::internal(EXECUTING).caused_by(error)))
    }

    async fn execute_and_record(self, claimed: ClaimedAction) -> (ActionState, Result<ToolOutput>) {
        let id = claimed.action().id;
        let result = self.run_approved(&claimed).await;
        let outcome = ActionOutcome::of(&result);
        let external_id = result.as_ref().ok().and_then(|output| output.external_id.clone());
        if let Err(error) = &result {
            tracing::warn!(action = %id, ?outcome, %error, "an action failed");
        }
        let actions = self.services.store.actions();
        match (actions.finish(claimed, outcome, external_id, self.now()).await, result) {
            (Ok(ActionState::Unknown), Err(error)) => unsure(error),
            (Ok(state), result) => (state, result),
            (Err(error), _) => {
                // The next start turns it into unknown in the database too.
                tracing::error!(action = %id, ?outcome, %error, "an action's end was not recorded");
                unsure(error)
            }
        }
    }

    /// All the files that the card showed, or an error. Read afresh, because the addresses of files in
    /// Discord work only for a day or so.
    pub(crate) async fn files_on_card(&self, action: &ActionRecord) -> Result<Vec<Attachment>> {
        if action.files == 0 {
            return Ok(vec![]);
        }
        let card = match action.card {
            Some(card) => self.services.discord.message(card).await?,
            None => None,
        };
        let files = card.map(|card| card.attachments).unwrap_or_default();
        if u32::try_from(files.len()) != Ok(action.files) {
            return Err(Error::new(ErrorKind::NotFound, "reading a card's files").told(FILES_GONE));
        }
        Ok(files)
    }

    async fn run_approved(&self, claimed: &ClaimedAction) -> Result<ToolOutput> {
        let action = claimed.action();
        let refuse = |kind| Error::new(kind, EXECUTING);
        let tool = self.registry.tool(&action.tool).ok_or_else(|| refuse(ErrorKind::NotFound))?;
        // Nothing has run yet, so a failed lookup here certainly changed nothing.
        let level = self
            .access_level(action.requester, None)
            .await
            .map_err(|error| refuse(ErrorKind::NotAllowed).caused_by(error))?;
        let Effect::Write(_, handler) = &tool.effect else {
            return Err(refuse(ErrorKind::NotAllowed));
        };
        if tool.access > level {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        let unreadable = |error: Error| refuse(ErrorKind::InvalidInput).caused_by(error);
        let parameters = action.parameters.value().map_err(unreadable)?;
        // The approvals that were given have to be those that these parameters need.
        if tool.effect.rule_for(&parameters) != Some(action.approval) {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        if handler.target(&parameters).map_err(unreadable)? != action.target {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        // Without them it would do something else than the card showed.
        let files = self
            .files_on_card(action)
            .await
            .map_err(|error| refuse(ErrorKind::InvalidInput).told(FILES_GONE).caused_by(error))?;
        let call = ApprovedCall {
            action: action.id,
            key: action.key.clone(),
            requester: action.requester,
            level,
            parameters: Hidden(parameters),
            files,
        };
        let (app, name) = (self.clone(), action.tool.clone());
        // In a task of its own, so that a panic ends only this action.
        let mut work = tokio::spawn(async move {
            match app.registry.tool(&name).map(|tool| &tool.effect) {
                Some(Effect::Write(_, handler)) => handler.run(&app, call).await,
                _ => Err(Error::new(ErrorKind::NotFound, EXECUTING)),
            }
        });
        match tokio::time::timeout(TIME_LIMIT, &mut work).await {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => {
                Err(Error::internal("executing an action: it broke").caused_by(error))
            }
            Err(_) => {
                work.abort();
                Err(refuse(ErrorKind::Timeout))
            }
        }
    }
}
