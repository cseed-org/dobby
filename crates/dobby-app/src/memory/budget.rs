//! How often the model may be asked for summaries in a day. Everyone in a remembered channel can cause some, and each
//! costs time on the club's endpoint. The docs name the same numbers (tested).

use crate::App;
use dobby_core::{Result, ids::ChannelId};
use jiff::civil::Date;
use std::collections::BTreeMap;

pub const ALL_PER_DAY: u32 = 300;
/// With its threads, so that a busy channel leaves something for the others.
pub const CHANNEL_PER_DAY: u32 = 150;
/// The summary and the comparison of its decisions, each asked for twice if the first answer can't be used.
/// A conversation begins only if there is room for all of it.
const MOST_FOR_ONE: u32 = 4;

/// What was used of it today, by the club's clock.
pub struct Budget(BTreeMap<ChannelId, u32>);

impl Budget {
    pub async fn today(app: &App) -> Result<Self> {
        Ok(Self(app.services.store.summary_requests().on(day(app).await?).await?))
    }

    /// Whether another conversation of this channel, or of a thread in it, can be summarized today.
    pub fn allows(&self, channel: ChannelId) -> bool {
        let of_channel = self.0.get(&channel).copied().unwrap_or(0);
        let of_all = self.0.values().sum::<u32>();
        of_channel + MOST_FOR_ONE <= CHANNEL_PER_DAY && of_all + MOST_FOR_ONE <= ALL_PER_DAY
    }
}

/// For right before each request, so that one that is cut off counts too.
pub async fn count(app: &App, channel: ChannelId) -> Result<()> {
    app.services.store.summary_requests().count(day(app).await?, channel).await
}

async fn day(app: &App) -> Result<Date> {
    Ok(app.time_zone().await?.to_datetime(app.now()).date())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_channel_never_uses_up_what_the_club_has() {
        let (one, other, third) = (ChannelId::new(1), ChannelId::new(2), ChannelId::new(3));
        let allows = |used: &[(ChannelId, u32)], channel| {
            Budget(used.iter().copied().collect()).allows(channel)
        };
        assert!(allows(&[], one));
        assert!(allows(&[(one, CHANNEL_PER_DAY - MOST_FOR_ONE)], one));
        let full = (one, CHANNEL_PER_DAY - MOST_FOR_ONE + 1);
        assert!(!allows(&[full], one) && allows(&[full], other));
        let rest = ALL_PER_DAY - full.1 - MOST_FOR_ONE;
        assert!(allows(&[full, (other, rest)], third));
        assert!(!allows(&[full, (other, rest + 1)], third), "the club's own limit");
    }

    #[test]
    fn the_docs_name_the_same_numbers() {
        let docs = include_str!("../../../../docs/configuration.md");
        let line = format!(
            "at most {ALL_PER_DAY} times a day for the whole club, and at most {CHANNEL_PER_DAY} of them for one channel"
        );
        assert!(docs.contains(&line), "{line}");
    }
}
