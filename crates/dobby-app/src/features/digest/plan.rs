//! Where and when the digest is posted.

use crate::app::TIME_ZONE;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::ChannelId,
    schedule::{Schedule, Weekday},
};
use dobby_store::{Setting, SettingChange, Store};
use jiff::{SignedDuration, Timestamp, civil::Time, tz::TimeZone};

// Only DigestPlan changes these two, so that they always fit together.
const DIGEST_CHANNEL: Setting<ChannelId> = Setting::new("digest_channel").logged();
/// For the digest's `When::Setting`.
pub(super) static DIGEST_SCHEDULE: Setting<Schedule> = Setting::new("digest_schedule").logged();

/// Where and when the digest is posted, in the club's time zone. Without one there is no digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigestPlan {
    /// Upcoming events are in the digest only if everyone who can see this channel is an officer.
    /// Dobby's page says so next to the setting.
    pub channel: ChannelId,
    pub day: Weekday,
    pub time: Time,
}

impl DigestPlan {
    pub async fn read(store: &Store) -> Result<Option<Self>> {
        let channel = store.settings().get(&DIGEST_CHANNEL).await?;
        let schedule = store.settings().get(&DIGEST_SCHEDULE).await?;
        Ok(match (channel, schedule) {
            (Some(channel), Some(Schedule::Week { day, time, .. })) => {
                Some(Self { channel, day, time })
            }
            _ => None,
        })
    }

    /// Everything that has to change together, for `Settings::apply`. `zone` is the club's.
    pub fn changes(plan: Option<Self>, zone: &str) -> Result<Vec<SettingChange>> {
        TimeZone::get(zone).map_err(|error| {
            Error::new(ErrorKind::InvalidInput, "planning the digest").caused_by(error)
        })?;
        let Some(Self { channel, day, time }) = plan else {
            return Ok(vec![
                SettingChange::clear(&DIGEST_CHANNEL),
                SettingChange::clear(&DIGEST_SCHEDULE),
            ]);
        };
        let schedule = Schedule::Week { zone: zone.to_owned(), day, time };
        Ok(vec![
            SettingChange::set(&DIGEST_CHANNEL, &channel)?,
            SettingChange::set(&DIGEST_SCHEDULE, &schedule)?,
        ])
    }

    /// When this week's digest was due in the new time zone, if the move jumps over it: its time is
    /// still to come in the old one, and has passed in the new one.
    pub(super) async fn jumped_over(
        store: &Store,
        zone: &str,
        now: Timestamp,
    ) -> Result<Option<Timestamp>> {
        let Some(old) = store.settings().get(&DIGEST_SCHEDULE).await? else { return Ok(None) };
        let Schedule::Week { day, time, .. } = old else { return Ok(None) };
        let new = Schedule::Week { zone: zone.to_owned(), day, time };
        let next = new.next_after(now)?;
        // Otherwise the two are at most about a day apart.
        if next.duration_since(old.next_after(now)?) < super::AT_LEAST_BETWEEN {
            return Ok(None);
        }
        new.next_after(next - SignedDuration::from_hours(8 * 24)).map(Some)
    }

    /// Moves the club to another time zone, and the digest with it: 9:00 stays 9:00.
    pub async fn changes_for_zone(store: &Store, zone: &str) -> Result<Vec<SettingChange>> {
        let mut changes = Self::changes(Self::read(store).await?, zone)?;
        changes.push(SettingChange::set(&TIME_ZONE, &zone.to_owned())?);
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::time;

    #[tokio::test]
    async fn the_digest_is_set_whole_and_moves_with_the_clubs_time_zone() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        let apply = |changes| store.settings().apply(changes, None, Timestamp::UNIX_EPOCH);
        assert_eq!(DigestPlan::read(&store).await.unwrap(), None, "off by default");

        let plan =
            DigestPlan { channel: ChannelId::new(7), day: Weekday::Monday, time: time(9, 0, 0, 0) };
        apply(DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap()).await.unwrap();
        apply(DigestPlan::changes_for_zone(&store, "Europe/Vienna").await.unwrap()).await.unwrap();
        assert_eq!(DigestPlan::read(&store).await.unwrap(), Some(plan));
        let schedule = store.settings().get(&DIGEST_SCHEDULE).await.unwrap().unwrap();
        let next = schedule.next_after("2026-12-26T12:00:00Z".parse().unwrap()).unwrap();
        assert_eq!(next, "2026-12-28T08:00:00Z".parse().unwrap(), "9:00 in Vienna");
        assert_eq!(store.settings().get(&TIME_ZONE).await.unwrap().unwrap(), "Europe/Vienna");
        assert!(DigestPlan::changes(Some(plan), "Mars/Base").is_err());

        // Left half set by something else, it is off.
        apply(vec![SettingChange::clear(&DIGEST_CHANNEL)]).await.unwrap();
        assert_eq!(DigestPlan::read(&store).await.unwrap(), None);
        apply(DigestPlan::changes_for_zone(&store, "UTC").await.unwrap()).await.unwrap();
        assert!(store.settings().get(&DIGEST_SCHEDULE).await.unwrap().is_none());
    }
}
