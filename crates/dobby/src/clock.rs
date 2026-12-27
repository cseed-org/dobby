//! Whether this machine's clock is right. A Raspberry Pi has no battery for it, so without the internet it
//! starts with a wrong one, and reminders and sign-ins go by it.

use crate::{
    config::{Config, DISCORD_TOKEN},
    setup::live::Live,
};
use jiff::SignedDuration;
use std::time::Duration;
use tokio::sync::watch;

/// After a try that Discord didn't answer, or that found the clock wrong.
const AGAIN: Duration = if cfg!(test) { Duration::from_millis(10) } else { Duration::from_mins(5) };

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

/// Compares it with Discord's after the start, and says in the log when it is wrong.
pub async fn look(config: &Config, stop: watch::Receiver<bool>) {
    // With simulated time, Dobby doesn't go by the machine's clock.
    if config.simulation.clock_file.is_some() {
        return;
    }
    if let Some(what) = stays_wrong(config, stop).await {
        tracing::error!("{what}. Fix: docs/install.md#the-clock");
    }
}

/// `None` when it is right, also when it became right by itself: a machine that just started may set it
/// only some minutes later.
async fn stays_wrong(config: &Config, mut stop: watch::Receiver<bool>) -> Option<String> {
    let live = Live::new(config).ok()?;
    let token = config.secrets.get(DISCORD_TOKEN)?;
    let mut was_wrong = false;
    while !*stop.borrow() {
        let asked = tokio::select! {
            asked = live.clock_ahead(token) => asked,
            _ = stop.changed() => return None,
        };
        match asked {
            Ok(ahead) => {
                let what = wrong(ahead)?;
                if was_wrong {
                    return Some(what);
                }
                was_wrong = true;
            }
            // Another try with this token would end the same way.
            Err(problem) if problem.refused => return None,
            Err(_) => {}
        }
        if let Ok(Err(_)) = tokio::time::timeout(AGAIN, stop.changed()).await {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    /// Discord says that this machine is an hour slow, the first `times`.
    async fn an_hour_slow(times: u64) -> Option<String> {
        let (folder, discord) = (tempfile::tempdir().unwrap(), MockServer::start().await);
        for (hours, times) in [(1, times), (0, u64::MAX)] {
            let time = jiff::Timestamp::now() + SignedDuration::from_hours(hours);
            let date = time.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string();
            let answer =
                ResponseTemplate::new(200).set_body_json(json!({})).insert_header("Date", &*date);
            let mock = Mock::given(path("/api/v10/gateway")).respond_with(answer);
            if times > 0 {
                mock.up_to_n_times(times).mount(&discord).await;
            }
        }
        let file = folder.path().join("dobby.toml");
        let (data, uri) = (folder.path().display(), discord.uri());
        std::fs::write(&file, format!("data_dir = '{data}'\n[discord]\napi_url = '{uri}'\n"))
            .unwrap();
        std::fs::create_dir(folder.path().join("secrets")).unwrap();
        std::fs::write(folder.path().join("secrets/discord-token"), "synthetic").unwrap();
        let config = Config::load(Some(&file)).unwrap();
        let (_keep, stop) = watch::channel(false);
        stays_wrong(&config, stop).await
    }

    #[tokio::test]
    async fn only_a_clock_that_stays_wrong_is_named() {
        assert_eq!(an_hour_slow(0).await, None);
        assert_eq!(an_hour_slow(1).await, None, "it was set after the start");
        assert!(an_hour_slow(2).await.unwrap().contains("minutes slow"));
    }
}
