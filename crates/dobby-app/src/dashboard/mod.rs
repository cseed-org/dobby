//! The officer dashboard's client, the cache and limits in front of it, following its changes, and
//! telling it how Dobby is.

mod checks;
mod client;
mod feed;
mod limits;
mod shared;
pub mod status;

pub use checks::Checks;
pub use client::{Access, Client, Connection};
pub use shared::Shared;

use crate::{App, Feature};
use dobby_core::{Error, ErrorKind, Result, ports::dashboard::Ref};
use dobby_store::RESTORED_AT;

const RESTORE_NOTED: &str = "restore_noted";

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(feed::Feed)]
}

/// The last restore, if this part of Dobby has not looked at everything since. What it told people
/// between the backup and the restore is not in the database, so it first notes what is there and tells
/// nobody, and then calls [`restore_noted`].
pub(crate) async fn new_restore(app: &App, part: &str) -> Result<Option<String>> {
    let store = &app.services.store;
    let Some(at) = store.settings().get(&RESTORED_AT).await? else { return Ok(None) };
    let (at, noted) = (at.to_string(), store.notices().get(RESTORE_NOTED, part).await?);
    Ok(noted.is_none_or(|noted| noted.value != at).then_some(at))
}

pub(crate) async fn restore_noted(app: &App, part: &str, restore: &str) -> Result<()> {
    let notices = app.services.store.notices();
    notices.claim(RESTORE_NOTED, part, restore, None, app.now()).await.map(drop)
}

/// Whether a DM that failed like this should be sent again by the next round.
pub(crate) const fn send_again(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::RateLimited | ErrorKind::NotConfigured)
}

/// One person's trouble doesn't end a round for the others. Keeps the first error after which the round
/// is worth repeating; every other one is only logged, or it would stop all rounds from now on.
pub(crate) fn go_on(first: &mut Option<Error>, error: Error) {
    tracing::warn!(%error, "someone could not be told");
    if error.kind().may_pass() || error.kind() == ErrorKind::NotConfigured {
        first.get_or_insert(error);
    }
}

/// "Sam, Kim".
pub(crate) fn names(refs: &[Ref]) -> String {
    refs.iter().map(|it| it.name.expose()).collect::<Vec<_>>().join(", ")
}
