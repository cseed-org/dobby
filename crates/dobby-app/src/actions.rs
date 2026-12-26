//! Running approved changes. Lane A adds the cards and buttons that propose and approve them; this
//! is the only way to a tool that writes.

use crate::{
    App, Caller,
    tool::{Effect, ToolCall, ToolOutput},
};
use dobby_core::{
    Error, ErrorKind, Result,
    action::{ActionOutcome, ActionState},
    ids::ChannelId,
};
use dobby_store::ClaimedAction;

impl App {
    /// Runs the action once, with exactly the approved parameters, and records how it ended. The
    /// requester's access is checked again: it may have changed since they asked.
    ///
    /// `Unknown` means it may have happened. Say so, and never run it again.
    pub async fn execute(
        &self,
        claimed: ClaimedAction,
        shown_in: ChannelId,
    ) -> Result<(ActionState, Result<ToolOutput>)> {
        let result = self.run_approved(&claimed, shown_in).await;
        let outcome = ActionOutcome::of(&result);
        let external_id = result.as_ref().ok().and_then(|output| output.external_id.clone());
        if let Err(error) = &result {
            tracing::warn!(action = %claimed.action().id, ?outcome, %error, "an action failed");
        }
        let actions = self.services.store.actions();
        let state = actions.finish(claimed, outcome, external_id, self.now()).await?;
        Ok((state, result))
    }

    async fn run_approved(
        &self,
        claimed: &ClaimedAction,
        shown_in: ChannelId,
    ) -> Result<ToolOutput> {
        let action = claimed.action();
        let context = "executing an action";
        let refuse = |kind| Error::new(kind, context);
        let tool = self.registry.tool(&action.tool).ok_or_else(|| refuse(ErrorKind::NotFound))?;
        // Nothing has run yet, so a failed lookup here certainly changed nothing.
        let level = self
            .access_level(action.requester, None)
            .await
            .map_err(|error| refuse(ErrorKind::NotAllowed).caused_by(error))?;
        if tool.effect != Effect::Write(action.approval) || tool.access > level {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        let arguments = action
            .parameters
            .value()
            .map_err(|error| refuse(ErrorKind::InvalidInput).caused_by(error))?;
        let caller = Caller { user: action.requester, level, channel: shown_in, guild: None };
        tool.handler.run(self, ToolCall { caller, arguments }).await
    }
}
