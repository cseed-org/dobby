use super::*;
use crate::testing::{at, store};

const SAM: UserId = UserId::new(1);
const HERE: ChannelId = ChannelId::new(2);
const THREAD: ChannelPlace = ChannelPlace { id: ChannelId::new(21), parent: Some(HERE) };

fn new(place: ChannelPlace) -> NewMeeting {
    NewMeeting {
        organizer: SAM,
        place: Some(place),
        title: "Spring mixer".into(),
        target: Some(NoteTarget::Event("event-1".into())),
        started_at: at(100),
        ends_at: at(200),
    }
}

fn here() -> NewMeeting {
    new(ChannelPlace { id: HERE, parent: None })
}

async fn state(store: &Store, id: MeetingId) -> (String, Option<i64>, Option<i64>) {
    let find = "SELECT state, ended_at, last_message_id FROM meetings WHERE id = ?1";
    let row = move |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
    store.read("a test", move |db| db.query_row(find, [id.get()], row)).await.unwrap()
}

#[tokio::test]
async fn one_is_open_at_a_time_in_a_channel_and_a_thread_is_a_place_of_its_own() {
    let (store, _folder) = store();
    let meetings = store.meetings();
    let first = meetings.open(here()).await.unwrap().unwrap();
    assert_eq!(meetings.open(here()).await.unwrap(), None);
    let thread = meetings.open(new(THREAD)).await.unwrap().unwrap();
    assert!(meetings.announced(first, MessageId::new(7)).await.unwrap());
    let open = meetings.open_in(HERE).await.unwrap().unwrap();
    let expected = Meeting {
        id: first,
        organizer: SAM,
        place: here().place,
        title: "Spring mixer".into(),
        target: here().target,
        started_at: at(100),
        ends_at: at(200),
        first_message: Some(MessageId::new(7)),
        ended_at: None,
        last_message: None,
    };
    assert_eq!(open, expected);
    let in_thread = meetings.open_in(THREAD.id).await.unwrap().unwrap();
    assert_eq!((in_thread.id, in_thread.place), (thread, Some(THREAD)));

    assert_eq!(
        meetings.end(first, at(150)).await.unwrap(),
        Some(Meeting { ended_at: Some(at(150)), ..expected })
    );
    assert_eq!(meetings.open_in(HERE).await.unwrap(), None);
    assert!(meetings.open(here()).await.unwrap().is_some(), "the notes may still be written");
}

#[tokio::test]
async fn the_job_that_ends_it_is_there_as_soon_as_it_is() {
    let (store, _folder) = store();
    let end = |id: MeetingId| {
        Some(NewJob {
            name: "meeting_end",
            key: format!("meeting_end:{id}"),
            occurrence: at(200),
            run_at: at(200),
            payload: serde_json::json!({"meeting": id}),
            max_attempts: 5,
        })
    };
    let keys = async || {
        let keys = store.read("a test", |db| {
            let mut find = db.prepare("SELECT schedule_key FROM jobs")?;
            let keys = find.query_map([], |row| row.get::<_, String>(0))?;
            keys.collect::<rusqlite::Result<Vec<_>>>()
        });
        keys.await.unwrap()
    };
    let id = store.meetings().open_with(here(), end).await.unwrap().unwrap();
    assert_eq!(keys().await, [format!("meeting_end:{id}")]);
    assert_eq!(store.meetings().open_with(here(), end).await.unwrap(), None);
    assert_eq!(keys().await.len(), 1, "none for a meeting that didn't begin");
}

#[tokio::test]
async fn it_ends_once_and_never_later_than_its_time() {
    let (store, _folder) = store();
    let meetings = store.meetings();
    let id = meetings.open(here()).await.unwrap().unwrap();
    meetings.announced(id, MessageId::new(7)).await.unwrap();
    assert!(meetings.end(id, at(900)).await.unwrap().is_some());
    meetings.end_announced(id, MessageId::new(9)).await.unwrap();
    assert_eq!(state(&store, id).await, ("writing".into(), Some(200_000), Some(9)));
    assert_eq!(meetings.end(id, at(150)).await.unwrap(), None);
    meetings.cancel(id, at(150)).await.unwrap();
    assert!(!meetings.announced(id, MessageId::new(8)).await.unwrap());
    assert_eq!(state(&store, id).await, ("writing".into(), Some(200_000), Some(9)));
}

#[tokio::test]
async fn it_waits_for_its_notes_until_they_are_there_or_given_up() {
    let (store, _folder) = store();
    let meetings = store.meetings();
    let mut ids = Vec::new();
    for ended in [160, 150] {
        let id = meetings.open(here()).await.unwrap().unwrap();
        assert!(!meetings.finish(id, true).await.unwrap(), "it is open");
        meetings.announced(id, MessageId::new(7)).await.unwrap();
        meetings.end(id, at(ended)).await.unwrap();
        ids.push(id);
    }
    let waiting = meetings.without_notes().await.unwrap();
    assert_eq!(waiting.iter().map(|it| it.id).collect::<Vec<_>>(), [ids[1], ids[0]]);
    assert!(meetings.finish(ids[0], true).await.unwrap());
    assert!(meetings.finish(ids[1], false).await.unwrap());
    assert!(!meetings.finish(ids[1], true).await.unwrap());
    assert!(meetings.without_notes().await.unwrap().is_empty());
    assert_eq!(state(&store, ids[0]).await.0, "filed");
    assert_eq!(state(&store, ids[1]).await.0, "failed");
}

#[tokio::test]
async fn a_day_has_only_so_many_requests() {
    let (store, _folder) = store();
    let (day, next) = (jiff::civil::date(2026, 12, 26), jiff::civil::date(2026, 12, 27));
    let count = |day, limit| store.meetings().count_request(day, limit);
    assert!(!count(day, 0).await.unwrap());
    assert!(count(day, 2).await.unwrap() && count(day, 2).await.unwrap());
    assert!(!count(day, 2).await.unwrap());
    assert!(count(next, 2).await.unwrap());
    let days = "SELECT count(*) FROM meeting_requests";
    let days = store.read("a test", |db| db.query_row(days, [], |row| row.get::<_, i64>(0)));
    assert_eq!(days.await.unwrap(), 1, "the day before is forgotten");
}

#[tokio::test]
async fn one_that_nobody_was_told_of_is_never_read() {
    let (store, _folder) = store();
    let id = store.meetings().open(here()).await.unwrap().unwrap();
    let ended = store.meetings().end(id, at(150)).await.unwrap().unwrap();
    assert_eq!(ended.first_message, None);
    assert_eq!(state(&store, id).await.0, "cancelled");
}

#[tokio::test]
async fn a_deleted_channel_takes_its_meetings_and_those_of_its_threads() {
    let (store, _folder) = store();
    let meetings = store.meetings();
    let ended = meetings.open(here()).await.unwrap().unwrap();
    meetings.announced(ended, MessageId::new(7)).await.unwrap();
    meetings.end(ended, at(150)).await.unwrap();
    let thread = meetings.open(new(THREAD)).await.unwrap().unwrap();
    let elsewhere = ChannelPlace { id: ChannelId::new(3), parent: None };
    let other = meetings.open(new(elsewhere)).await.unwrap().unwrap();
    meetings.channel_deleted(HERE, at(160)).await.unwrap();
    assert_eq!(state(&store, ended).await, ("cancelled".into(), Some(150_000), None));
    assert_eq!(state(&store, thread).await, ("cancelled".into(), Some(160_000), None));
    assert_eq!(state(&store, other).await.0, "open");
}
