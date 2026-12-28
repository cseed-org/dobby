use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Only the database can fail like this, and there it can't be made to.
#[tokio::test]
async fn an_error_with_one_meeting_does_not_stop_the_others() {
    let now = Timestamp::UNIX_EPOCH;
    let meeting = |id| Meeting {
        id: MeetingId::new(id),
        organizer: UserId::new(1),
        place: None,
        title: "Weekly".into(),
        target: None,
        started_at: now,
        ends_at: now,
        first_message: None,
        ended_at: Some(now),
        last_message: None,
        request: None,
        draft: None,
    };
    let turns = AtomicU64::new(0);
    let one = |meeting: Meeting| {
        turns.fetch_add(1, Ordering::Relaxed);
        async move {
            if meeting.id == MeetingId::new(1) {
                return Err(Error::new(ErrorKind::Internal, "synthetic"));
            }
            Ok(if meeting.id == MeetingId::new(2) { Next::InAMinute } else { Next::Done })
        }
    };
    let waiting = [1, 2, 3].map(meeting).to_vec();
    let (next_run, failure) = in_turn(waiting, Instant::now(), || now, one).await;
    assert_eq!(turns.load(Ordering::Relaxed), 3);
    assert_eq!(next_run, Some(now + GO_ON), "the soonest");
    assert_eq!(failure.unwrap().kind(), ErrorKind::Internal, "the run still counts as failed");
}
