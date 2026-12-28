//! What Dobby tells the dashboard about itself every minute, and what the dashboard answers.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// It never holds text that anyone wrote, nor an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotStatus {
    pub version: String,
    pub started_at: Timestamp,
    /// Dobby has no practice mode, which `null` says.
    pub practice_mode: Option<bool>,
    /// Each name once, and at most ten.
    pub checks: Vec<Check>,
}

/// Whether one part works.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    Heard(BotAnswer),
    /// The dashboard is older than this call.
    TooOld,
    /// The token was revoked or has ended, or whoever made it may not make one any more.
    KeyRefused,
    /// The token has other permissions too, so the dashboard can't tell whose it is. Whatever Dobby's own
    /// permissions cover still works.
    NotOnlyDobbys,
    /// Cloudflare Access answered in the dashboard's place.
    StoppedAtTheDoor,
}

/// What a newer dashboard adds is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAnswer {
    /// A word for each group of routes that this dashboard has.
    #[serde(default)]
    pub features: Vec<String>,
    /// The name of the club's time zone.
    #[serde(default, rename = "clubTimezone")]
    pub club_time_zone: Option<String>,
    #[serde(default)]
    pub key: Option<KeyInfo>,
}

/// About the token that Dobby came with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyInfo {
    /// `None` if it never ends.
    pub expires_at: Option<Timestamp>,
}
