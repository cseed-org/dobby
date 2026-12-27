//! The officer dashboard's client, and the cache and limits in front of it.

mod client;
mod limits;
mod shared;

pub use client::{Access, Client, Connection};
pub use shared::Shared;

use crate::Feature;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
