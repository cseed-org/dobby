//! Every feature. Each lane lists its own in its module's `features()`, so nobody edits this file.

pub mod calendar;
pub mod confirmations;
pub mod countdown;
pub mod digest;
pub mod help;
pub mod onboarding;
pub mod reminders;
pub mod requests;
pub mod tasks;

use crate::{Feature, agent, connectors, dashboard, meetings, memory};

/// Every feature, in the order `/help` lists them.
pub fn all() -> Vec<Box<dyn Feature>> {
    [
        help::features(),
        memory::features(),
        agent::features(),
        tasks::features(),
        reminders::features(),
        digest::features(),
        requests::features(),
        calendar::features(),
        countdown::features(),
        dashboard::features(),
        meetings::features(),
        connectors::features(),
        onboarding::features(),
        confirmations::features(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
