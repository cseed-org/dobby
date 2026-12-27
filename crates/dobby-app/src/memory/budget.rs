//! How often the model may be asked for summaries in a day. Everyone in a remembered channel can cause some, and each
//! costs time on the club's endpoint. The docs name the same numbers (tested).

use crate::App;
use dobby_core::{Result, ids::ChannelId};
use dobby_store::RequestCount;
use jiff::civil::Date;
use std::collections::BTreeMap;

pub const ALL_PER_DAY: u32 = 300;
/// With its threads, so that a busy channel leaves something for the others.
pub const CHANNEL_PER_DAY: u32 = 150;
/// For conversations that had a summary before. An edit of an old message is enough to cause one, and new
/// conversations must not wait for those.
pub const REBUILDS_PER_DAY: u32 = 100;
/// The summary and the comparison of its decisions, each asked for twice if the first answer can't be used.
/// A conversation begins only if there is room for all of it.
const MOST_FOR_ONE: u32 = 4;

/// What a request is for.
#[derive(Clone, Copy)]
pub struct Work {
    /// The remembered channel, also for a thread in it.
    pub channel: ChannelId,
    pub is_rebuild: bool,
}

/// What was used of it today, by the club's clock.
pub struct Budget(BTreeMap<ChannelId, RequestCount>);

impl Budget {
    pub async fn today(app: &App) -> Result<Self> {
        Ok(Self(app.services.store.summary_requests().on(day(app).await?).await?))
    }

    /// Whether another conversation like this can be summarized today.
    pub fn allows(&self, work: Work) -> bool {
        let of_channel = self.0.get(&work.channel).map_or(0, |count| count.all);
        let of_all = self.0.values().map(|count| count.all).sum::<u32>();
        let rebuilds = self.0.values().map(|count| count.rebuilds).sum::<u32>();
        of_channel + MOST_FOR_ONE <= CHANNEL_PER_DAY
            && of_all + MOST_FOR_ONE <= ALL_PER_DAY
            && (!work.is_rebuild || rebuilds + MOST_FOR_ONE <= REBUILDS_PER_DAY)
    }
}

/// For right before each request, so that one that is cut off counts too.
pub async fn count(app: &App, work: Work) -> Result<()> {
    let requests = app.services.store.summary_requests();
    requests.count(day(app).await?, work.channel, work.is_rebuild).await
}

pub async fn day(app: &App) -> Result<Date> {
    Ok(app.time_zone().await?.to_datetime(app.now()).date())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_channel_never_uses_up_what_the_club_has() {
        let (one, other, third) = (ChannelId::new(1), ChannelId::new(2), ChannelId::new(3));
        let allows = |used: &[(ChannelId, u32)], channel| {
            let count = |(channel, all): &(ChannelId, u32)| {
                (*channel, RequestCount { all: *all, rebuilds: 0 })
            };
            Budget(used.iter().map(count).collect()).allows(Work { channel, is_rebuild: false })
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
    fn rebuilds_leave_room_for_new_conversations() {
        let (one, other) = (ChannelId::new(1), ChannelId::new(2));
        let allows = |rebuilds, is_rebuild| {
            let count = RequestCount { all: rebuilds, rebuilds };
            Budget([(one, count)].into()).allows(Work { channel: other, is_rebuild })
        };
        let last = REBUILDS_PER_DAY - MOST_FOR_ONE;
        assert!(allows(last, true));
        assert!(!allows(last + 1, true) && allows(last + 1, false));
    }

    #[test]
    fn the_docs_name_the_same_numbers() {
        let docs = include_str!("../../../../docs/configuration.md");
        let line = format!(
            "at most {ALL_PER_DAY} times a day for the whole club, and at most {CHANNEL_PER_DAY} of them for one channel"
        );
        assert!(docs.contains(&line), "{line}");
        let line = format!("At most {REBUILDS_PER_DAY} of the {ALL_PER_DAY} are for conversations");
        assert!(docs.contains(&line), "{line}");
    }
}
