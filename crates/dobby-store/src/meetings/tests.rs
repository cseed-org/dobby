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
        request: None,
        draft: None,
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

/// One that ended and whose draft is made.
async fn with_draft(store: &Store, draft: &str) -> MeetingId {
    let meetings = store.meetings();
    let request = DraftRequest { key: "synthetic-key".into(), restricted: false };
    let id = meetings.open(here()).await.unwrap().unwrap();
    meetings.announced(id, MessageId::new(7)).await.unwrap();
    meetings.end(id, at(150)).await.unwrap();
    meetings.draft_requested(id, request.clone()).await.unwrap();
    meetings.draft_made(id, draft.into()).await.unwrap();
    let waiting = meetings.without_notes().await.unwrap();
    let waiting = waiting.iter().find(|meeting| meeting.id == id).unwrap();
    assert_eq!((&waiting.request, waiting.draft.as_deref()), (&Some(request), Some(draft)));
    id
}

#[tokio::test]
async fn an_abandoned_draft_is_known_until_the_dashboard_knows_too() {
    let (store, _folder) = store();
    let meetings = store.meetings();
    let filed = with_draft(&store, "draft-1").await;
    assert!(meetings.finish(filed, true).await.unwrap());
    let given_up = with_draft(&store, "draft-2").await;
    assert!(meetings.give_up(given_up).await.unwrap());
    assert!(
        !meetings.give_up(given_up).await.unwrap()
            && !meetings.finish(given_up, true).await.unwrap()
    );
    let cancelled = with_draft(&store, "draft-3").await;
    meetings.channel_deleted(HERE, at(160)).await.unwrap();
    let abandoned = |meeting, draft: &str, was_deleted| AbandonedDraft {
        meeting,
        organizer: SAM,
        draft: draft.into(),
        ended_at: at(150),
        was_deleted,
    };
    let all = [abandoned(given_up, "draft-2", false), abandoned(cancelled, "draft-3", true)];
    assert_eq!(meetings.abandoned().await.unwrap(), all);
    for draft in all {
        meetings.forget_draft(draft.meeting).await.unwrap();
    }
    assert!(meetings.abandoned().await.unwrap().is_empty());
    let find = "SELECT count(*) FROM meetings
                WHERE coalesce(draft_key, draft_restricted, draft_id) IS NOT NULL";
    let kept = store.read("a test", |db| db.query_row(find, [], |row| row.get::<_, i64>(0)));
    assert_eq!(kept.await.unwrap(), 0);
}

fn notes() -> UnsentNotes {
    let result = MeetingResult {
        starts_at: None,
        ends_at: Some(at(150)),
        attendee_ids: vec![],
        summary: "The quokka comes.".into(),
        gaps: vec!["Synthetic".into()],
        items: vec![],
    };
    UnsentNotes { key: "synthetic-key".into(), made_from: vec![1, 2], result }
}

#[tokio::test]
async fn finished_notes_are_in_no_file_once_they_are_sent_expired_or_without_a_channel() {
    let (store, folder) = store();
    let meetings = store.meetings();
    let in_a_file = || {
        std::fs::read_dir(folder.path()).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            bytes.windows(6).any(|part| part == b"quokka")
        })
    };
    for way in 0..3 {
        with_draft(&store, "draft-1").await;
        meetings.keep_notes("draft-1", notes(), at(500)).await.unwrap();
        assert_eq!(meetings.unsent_notes("draft-1", at(499)).await.unwrap(), Some(notes()));
        assert_eq!(meetings.unsent_notes("draft-1", at(500)).await.unwrap(), None);
        assert_eq!(meetings.unsent_notes("draft-2", at(400)).await.unwrap(), None);
        meetings.delete_expired_notes(at(499)).await.unwrap();
        assert!(in_a_file(), "it was looked for in the right place");
        match way {
            0 => meetings.delete_notes("draft-1").await.unwrap(),
            1 => meetings.delete_expired_notes(at(500)).await.unwrap(),
            _ => meetings.channel_deleted(HERE, at(160)).await.unwrap(),
        }
        assert!(!in_a_file(), "{way}");
        meetings.channel_deleted(HERE, at(160)).await.unwrap();
    }
}

#[tokio::test]
async fn finished_notes_are_not_in_a_backup() {
    let (store, folder) = store();
    store.meetings().keep_notes("draft-1", notes(), at(500)).await.unwrap();
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    let bytes = std::fs::read(&copy).unwrap();
    assert!(!bytes.windows(6).any(|part| part == b"quokka"));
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

#[tokio::test]
async fn who_started_it_hears_once_that_it_waits_or_lost_its_channel() {
    let (store, _folder) = store();
    let meetings = store.meetings();
    let open = meetings.open(here()).await.unwrap().unwrap();
    assert!(meetings.hears_of_wait(open).await.unwrap());
    assert!(!meetings.hears_of_wait(open).await.unwrap());
    // Nobody was promised anything yet.
    meetings.channel_deleted(HERE, at(110)).await.unwrap();
    assert_eq!(meetings.must_hear().await.unwrap(), []);

    with_draft(&store, "draft-1").await;
    let ended = meetings.open(new(THREAD)).await.unwrap().unwrap();
    meetings.announced(ended, MessageId::new(7)).await.unwrap();
    meetings.end(ended, at(150)).await.unwrap();
    meetings.channel_deleted(HERE, at(160)).await.unwrap();
    assert_eq!(meetings.must_hear().await.unwrap(), [(ended, SAM)]);
    meetings.heard(ended).await.unwrap();
    assert_eq!(meetings.must_hear().await.unwrap(), []);
}
