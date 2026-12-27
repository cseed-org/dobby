//! The weekly digest.

use crate::Feature;
use dobby_core::{ids::ChannelId, schedule::Schedule};
use dobby_store::Setting;

/// Where the digest goes. Dobby's page sets it together with [`DIGEST_SCHEDULE`], or clears both.
pub const DIGEST_CHANNEL: Setting<ChannelId> = Setting::new("digest_channel");

/// When, always a `Schedule::Week` in the club's time zone. A static, for `When::Setting`.
pub static DIGEST_SCHEDULE: Setting<Schedule> = Setting::new("digest_schedule");

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
