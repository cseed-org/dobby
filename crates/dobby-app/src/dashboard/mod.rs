//! The officer dashboard's client, the cache and limits in front of it, and following its changes.

mod client;
mod feed;
mod limits;
mod shared;

pub use client::{Access, Client, Connection};
pub use shared::Shared;

use crate::Feature;
use dobby_core::ports::dashboard::Ref;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(feed::Feed)]
}

/// "Sam, Kim".
pub(crate) fn names(refs: &[Ref]) -> String {
    refs.iter().map(|it| it.name.expose()).collect::<Vec<_>>().join(", ")
}
