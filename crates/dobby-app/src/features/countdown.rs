//! What is coming up before an event.

use crate::Feature;
use dobby_core::ids::ChannelId;
use dobby_store::Setting;

/// Where Dobby says that something for an event is late. Unset: nowhere.
pub const LATE_EVENT_CHANNEL: Setting<ChannelId> = Setting::new("late_event_channel").logged();

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
