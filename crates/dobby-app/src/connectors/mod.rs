//! The Composio and Luma clients, and the features that use them.

use crate::Feature;
use dobby_core::ids::ChannelId;
use dobby_store::Setting;

/// Where the Instagram DM relay opens its threads. Unset: the relay is off.
pub const INSTAGRAM_RELAY_CHANNEL: Setting<ChannelId> = Setting::new("instagram_relay_channel");

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
