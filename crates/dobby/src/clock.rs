//! Whether this machine's clock is right. A Raspberry Pi has no battery for it, so without the internet it
//! starts with a wrong one, and reminders and sign-ins go by it.

use crate::{
    config::{Config, DISCORD_TOKEN},
    setup::live::Live,
};
use jiff::SignedDuration;
use std::time::Duration;
use tokio::sync::watch;

/// After a try that Discord didn't answer.
const AGAIN: Duration = Duration::from_mins(5);

/// What to say about a clock that is so far ahead. The dashboard's sign-in codes allow 30 seconds.
pub fn wrong(ahead: SignedDuration) -> Option<String> {
    let off = ahead.abs();
    if off <= SignedDuration::from_secs(30) {
        return None;
    }
    let much = match (off.as_secs(), off.as_mins(), off.as_hours()) {
        (seconds, _, _) if seconds < 120 => format!("{seconds} seconds"),
        (_, minutes, _) if minutes < 120 => format!("{minutes} minutes"),
        (_, _, hours) if hours < 48 => format!("{hours} hours"),
        (_, _, hours) => format!("{} days", hours / 24),
    };
    let way = if ahead.is_positive() { "fast" } else { "slow" };
    Some(format!(
        "this machine's clock is {much} {way}, so reminders come at the wrong time and nobody can open \
         Dobby's page"
    ))
}

/// Compares it once with Discord's, as soon as Discord answers, and says in the log when it is wrong.
pub async fn look(config: &Config, mut stop: watch::Receiver<bool>) {
    // With simulated time, Dobby doesn't go by the machine's clock.
    if config.simulation.clock_file.is_some() {
        return;
    }
    let (Ok(live), Some(token)) = (Live::new(config), config.secrets.get(DISCORD_TOKEN)) else {
        return;
    };
    while !*stop.borrow() {
        let asked = tokio::select! {
            asked = live.clock_ahead(token) => asked,
            _ = stop.changed() => return,
        };
        match asked {
            Ok(ahead) => {
                if let Some(what) = wrong(ahead) {
                    tracing::error!("{what}. Fix: docs/install.md#the-clock");
                }
                return;
            }
            // Another try with this token would end the same way.
            Err(problem) if problem.refused => return,
            Err(_) => {}
        }
        if let Ok(Err(_)) = tokio::time::timeout(AGAIN, stop.changed()).await {
            return;
        }
    }
}
