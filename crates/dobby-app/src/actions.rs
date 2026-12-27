//! Proposing changes and running approved ones. The cards' buttons are in
//! [`features::confirmations`](crate::features::confirmations); this is the only way to a tool that
//! writes.

use crate::{
    App, Caller,
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput},
};
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    action::{ActionOutcome, ActionState, NewAction, Parameters},
    output::Message,
};
use dobby_store::{ClaimedAction, ProposedAction};
use jiff::SignedDuration;
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// How long a card can be approved.
const CARD_LIFETIME: SignedDuration = SignedDuration::from_hours(24);
/// A write that takes longer may or may not have happened.
const TIME_LIMIT: Duration = Duration::from_secs(2 * 60);
const EXECUTING: &str = "executing an action";
const UNSURE: &str = "Dobby can't tell whether that worked. Check before you ask for it again.";

/// A stored action and the card that shows it.
#[derive(Debug)]
pub struct Proposed {
    pub action: ProposedAction,
    /// Without buttons. They go on it with [`Message::button`], and so on its last part.
    pub card: Message,
}

fn unsure(error: Error) -> (ActionState, Result<ToolOutput>) {
    (ActionState::Unknown, Err(error.told(UNSURE)))
}

impl App {
    /// Stores a change for approval. Nothing happens until then.
    pub async fn propose(&self, tool: &str, caller: Caller, arguments: Value) -> Result<Proposed> {
        let refuse = |kind| Error::new(kind, "proposing an action");
        let spec = self.registry.tool(tool).ok_or_else(|| refuse(ErrorKind::NotFound))?;
        let Effect::Write(approval, handler) = &spec.effect else {
            return Err(refuse(ErrorKind::NotAllowed));
        };
        if spec.access > caller.level {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        let call = ToolCall { caller, arguments: Hidden(arguments) };
        let Proposal { parameters: Hidden(parameters), card } = handler.prepare(self, call).await?;
        let now = self.now();
        let action = NewAction {
            requester: caller.user,
            tool: tool.to_owned(),
            target: handler.target(&parameters)?,
            parameters: Parameters::new(&parameters),
            approval: *approval,
            expires_at: now + CARD_LIFETIME,
        };
        let action = self.services.store.actions().propose(action, now).await?;
        Ok(Proposed { action, card })
    }

    /// Runs the action once, with exactly the approved parameters, and records how it ended. The
    /// requester's access is checked again: it may have changed since they asked. The work goes on
    /// when the caller stops waiting.
    ///
    /// `Unknown` means it may have happened: never run it again. The error's text says so.
    pub async fn execute(
        self: &Arc<Self>,
        claimed: ClaimedAction,
    ) -> (ActionState, Result<ToolOutput>) {
        let app = Arc::clone(self);
        let work = tokio::spawn(async move { app.execute_and_record(claimed).await });
        work.await.unwrap_or_else(|error| unsure(Error::internal(EXECUTING).caused_by(error)))
    }

    async fn execute_and_record(
        self: Arc<Self>,
        claimed: ClaimedAction,
    ) -> (ActionState, Result<ToolOutput>) {
        let id = claimed.action().id;
        let result = Arc::clone(&self).run_approved(&claimed).await;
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

    async fn run_approved(self: Arc<Self>, claimed: &ClaimedAction) -> Result<ToolOutput> {
        let action = claimed.action();
        let refuse = |kind| Error::new(kind, EXECUTING);
        let tool = self.registry.tool(&action.tool).ok_or_else(|| refuse(ErrorKind::NotFound))?;
        // Nothing has run yet, so a failed lookup here certainly changed nothing.
        let level = self
            .access_level(action.requester, None)
            .await
            .map_err(|error| refuse(ErrorKind::NotAllowed).caused_by(error))?;
        let Effect::Write(approval, handler) = &tool.effect else {
            return Err(refuse(ErrorKind::NotAllowed));
        };
        if *approval != action.approval || tool.access > level {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        let unreadable = |error: Error| refuse(ErrorKind::InvalidInput).caused_by(error);
        let parameters = action.parameters.value().map_err(unreadable)?;
        if handler.target(&parameters).map_err(unreadable)? != action.target {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        let call = ApprovedCall {
            action: action.id,
            key: action.key.clone(),
            requester: action.requester,
            level,
            parameters: Hidden(parameters),
        };
        let (app, name) = (Arc::clone(&self), action.tool.clone());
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
