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
    };
    assert_eq!(open, expected);
    let in_thread = meetings.open_in(THREAD.id).await.unwrap().unwrap();
    assert_eq!((in_thread.id, in_thread.place), (thread, Some(THREAD)));

    assert_eq!(meetings.end(first, at(150)).await.unwrap(), Some(expected));
    assert_eq!(meetings.open_in(HERE).await.unwrap(), None);
    assert!(meetings.open(here()).await.unwrap().is_some(), "the notes may still be written");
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
