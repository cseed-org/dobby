use super::*;
use crate::{MessageChange, testing::store};
use dobby_core::ports::discord::MessageRef;

const SAM: UserId = UserId::new(1);
const ROBIN: UserId = UserId::new(2);
const ADA: UserId = UserId::new(u64::MAX);
const TODAY: &str = "2026-12-26";

fn day(text: &str) -> Date {
    text.parse().unwrap()
}

/// Seconds after noon UTC of the day the tests are on.
fn at(seconds: i64) -> Timestamp {
    "2026-12-26T12:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_secs(seconds)
}

fn new(title: &str, owner: UserId) -> NewTask {
    NewTask {
        title: title.into(),
        by: SAM,
        owner,
        due: Some(day("2026-12-30")),
        event: None,
        place: Some(ChannelPlace { id: ChannelId::new(7), parent: Some(ChannelId::new(70)) }),
        meeting: None,
        sources: vec![],
    }
}

async fn add(store: &Store, new: NewTask) -> TaskKey {
    store.tasks().add(new, day(TODAY), at(0)).await.unwrap().unwrap()
}

async fn remind_on(store: &Store, key: TaskKey) -> Option<String> {
    store
        .read("reading a reminder", move |db| {
            let sql = "SELECT remind_on FROM tasks WHERE id = ?1";
            db.query_row(sql, [key.id.get()], |row| row.get(0))
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_task_counts_only_once_its_owner_accepts() {
    let (store, _folder) = store();
    let tasks = store.tasks();
    let key = add(&store, new("Book the room", ROBIN)).await;
    let list = tasks.list(ROBIN, at(1)).await.unwrap();
    assert_eq!((list.waiting.len(), list.own.len()), (1, 0));
    assert_eq!(list.waiting[0].state, TaskState::Offered);
    assert_eq!(tasks.list(SAM, at(1)).await.unwrap().proposed.len(), 1);
    assert_eq!(remind_on(&store, key).await, None);

    for (person, kind) in [(SAM, ErrorKind::NotAllowed), (ADA, ErrorKind::NotAllowed)] {
        let refused = tasks.answer(key, person, true, day(TODAY), at(1)).await.unwrap_err();
        assert_eq!(refused.kind(), kind);
    }
    assert!(tasks.finish(key, ROBIN, at(1)).await.is_err(), "it isn't theirs yet");

    let task = tasks.answer(key, ROBIN, true, day(TODAY), at(1)).await.unwrap();
    assert_eq!((task.state, task.owner), (TaskState::Accepted, ROBIN));
    assert_eq!(remind_on(&store, key).await.unwrap(), "2026-12-29");
    let again = tasks.answer(key, ROBIN, false, day(TODAY), at(2)).await.unwrap_err();
    assert_eq!(again.kind(), ErrorKind::Conflict);

    assert_eq!(tasks.finish(key, SAM, at(3)).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert_eq!(tasks.finish(key, ROBIN, at(3)).await.unwrap().state, TaskState::Done);
    assert_eq!(tasks.finish(key, ROBIN, at(4)).await.unwrap_err().kind(), ErrorKind::Conflict);
    assert_eq!(remind_on(&store, key).await, None);
    let log: Vec<_> = store.audit().latest(9).await.unwrap();
    let log: Vec<_> = log.iter().map(|entry| entry.action.as_str()).collect();
    assert_eq!(log, ["task.done", "task.accept", "task.add"]);
}

#[tokio::test]
async fn a_declined_task_belongs_to_nobody_and_is_shown_to_who_proposed_it_for_a_while() {
    let (store, _folder) = store();
    let tasks = store.tasks();
    let key = add(&store, new("Book the room", ROBIN)).await;
    tasks.answer(key, ROBIN, false, day(TODAY), at(1)).await.unwrap();
    assert_eq!(tasks.list(ROBIN, at(2)).await.unwrap(), TaskList::default());
    let shown = tasks.list(SAM, at(2)).await.unwrap().proposed;
    assert_eq!(shown[0].offer.unwrap().state, OfferState::Declined);
    let later = at(2) + SHOW_DECLINED;
    assert_eq!(tasks.list(SAM, later).await.unwrap(), TaskList::default());
}

#[tokio::test]
async fn a_task_changes_hands_only_when_the_new_owner_accepts() {
    let (store, _folder) = store();
    let tasks = store.tasks();
    let key = add(&store, new("Book the room", SAM)).await;
    assert_eq!(tasks.list(SAM, at(0)).await.unwrap().own.len(), 1, "their own needs no answer");
    let refused = tasks.hand_over(key, ROBIN, ADA, at(1)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed, "it is not Robin's to give");
    assert!(tasks.hand_over(key, SAM, SAM, at(1)).await.is_err());

    let task = tasks.hand_over(key, SAM, ROBIN, at(1)).await.unwrap();
    assert_eq!((task.owner, task.waiting().unwrap().to), (SAM, ROBIN));
    tasks.answer(key, ROBIN, false, day(TODAY), at(2)).await.unwrap();
    let own = tasks.list(SAM, at(2)).await.unwrap().own;
    assert_eq!(own[0].offer.unwrap().state, OfferState::Declined, "Sam sees it and keeps it");

    // Asking someone else takes the first offer back.
    tasks.hand_over(key, SAM, ROBIN, at(3)).await.unwrap();
    tasks.hand_over(key, SAM, ADA, at(4)).await.unwrap();
    let late = tasks.answer(key, ROBIN, true, day(TODAY), at(5)).await.unwrap_err();
    assert_eq!(late.kind(), ErrorKind::NotAllowed);
    let task = tasks.answer(key, ADA, true, day("2026-12-29"), at(5)).await.unwrap();
    assert_eq!(task.owner, ADA);
    assert_eq!(remind_on(&store, key).await.unwrap(), "2026-12-30", "the day before has begun");
    assert!(tasks.own(key.id, SAM).await.is_err());
    assert_eq!(tasks.own(key.id, ADA).await.unwrap().key, key);
}

#[tokio::test]
async fn a_finished_task_can_no_longer_be_taken() {
    let (store, _folder) = store();
    let tasks = store.tasks();
    let key = add(&store, new("Book the room", SAM)).await;
    tasks.hand_over(key, SAM, ROBIN, at(1)).await.unwrap();
    tasks.finish(key, SAM, at(2)).await.unwrap();
    let late = tasks.answer(key, ROBIN, true, day(TODAY), at(3)).await.unwrap_err();
    assert_eq!(late.kind(), ErrorKind::Conflict);
    assert_eq!(tasks.list(ROBIN, at(3)).await.unwrap(), TaskList::default());
}

#[tokio::test]
async fn an_offer_is_claimed_once_and_not_for_someone_who_wants_no_dms() {
    let (store, _folder) = store();
    let tasks = store.tasks();
    add(&store, new("One", ROBIN)).await;
    tasks.mute(ROBIN, true, at(1)).await.unwrap();
    assert_eq!(tasks.claim_offers(ROBIN, None, at(1)).await.unwrap(), []);
    tasks.dms_closed(ROBIN, at(1)).await.unwrap();
    let state = tasks.reachable(ROBIN).await.unwrap();
    assert_eq!(state, Reachable { muted: true, dms_closed: true });
    tasks.mute(ROBIN, false, at(2)).await.unwrap();
    assert!(tasks.reachable(ROBIN).await.unwrap().by_dm());

    assert_eq!(tasks.claim_offers(ROBIN, Some(at(0)), at(2)).await.unwrap(), [], "restored");
    let claimed = tasks.claim_offers(ROBIN, None, at(2)).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(tasks.claim_offers(ROBIN, None, at(2)).await.unwrap(), []);
    tasks.release_offers(claimed).await.unwrap();
    assert_eq!(tasks.claim_offers(ROBIN, None, at(3)).await.unwrap().len(), 1);
}

#[tokio::test]
async fn nobody_can_flood_someone_with_offers() {
    let (store, _folder) = store();
    for number in 0..MAX_OFFERS_A_DAY {
        add(&store, new(&format!("Task {number}"), ROBIN)).await;
    }
    let more = |time| store.tasks().add(new("More", ROBIN), day(TODAY), time);
    assert_eq!(more(at(1)).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert_eq!(
        store.tasks().list(ROBIN, at(1)).await.unwrap().waiting.len(),
        10,
        "nothing is left"
    );
    add(&store, new("For someone else", ADA)).await;
    assert!(more(at(0) + DAY).await.unwrap().is_some());
}

#[tokio::test]
async fn a_task_from_a_meeting_is_added_once_and_always_offered() {
    let (store, _folder) = store();
    let meeting = store.meetings().open(SAM, None, "Weekly".into(), at(0)).await.unwrap();
    let noted = || NewTask { meeting: Some(meeting), ..new("Book the room", SAM) };
    let key = add(&store, noted()).await;
    assert_eq!(store.tasks().add(noted(), day(TODAY), at(9)).await.unwrap(), None);
    let task = store.tasks().list(SAM, at(9)).await.unwrap().waiting.remove(0);
    assert!(task.from_meeting && task.key == key);
}

#[tokio::test]
async fn only_its_owner_or_who_proposed_it_in_vain_can_remove_a_task() {
    let (store, folder) = store();
    let tasks = store.tasks();
    let key = add(&store, new("zanzibar", ROBIN)).await;
    assert_eq!(tasks.remove(key.id, ROBIN, at(1)).await.unwrap_err().kind(), ErrorKind::NotFound);
    tasks.answer(key, ROBIN, true, day(TODAY), at(1)).await.unwrap();
    assert!(tasks.remove(key.id, SAM, at(2)).await.is_err(), "it is Robin's now");
    tasks.remove(key.id, ROBIN, at(2)).await.unwrap();
    for entry in std::fs::read_dir(folder.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(!bytes.windows(8).any(|part| part == b"zanzibar"));
    }
    let next = add(&store, new("Another", ROBIN)).await;
    tasks.remove(next.id, SAM, at(3)).await.unwrap();

    // SQLite gives the number again. An old button names the time too.
    let later = tasks.add(new("Third", ROBIN), day(TODAY), at(4)).await.unwrap().unwrap();
    assert_eq!(later.id, key.id);
    let old = tasks.answer(key, ROBIN, true, day(TODAY), at(5)).await.unwrap_err();
    assert_eq!(old.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn a_changed_source_takes_the_offer_with_it_and_leaves_an_accepted_task_to_its_owner() {
    let (store, _folder) = store();
    let tasks = store.tasks();
    let message = |id| MessageId::new(id);
    let sourced = |title: &str, id| NewTask {
        sources: vec![(message(id), vec![0])],
        place: Some(ChannelPlace { id: ChannelId::new(7), parent: None }),
        ..new(title, ROBIN)
    };
    let offered = add(&store, sourced("Offered", 11)).await;
    let accepted = add(&store, sourced("Accepted", 11)).await;
    let other = add(&store, sourced("Other", 12)).await;
    tasks.answer(accepted, ROBIN, true, day(TODAY), at(1)).await.unwrap();

    let change =
        MessageChange::Deleted(MessageRef { channel: ChannelId::new(7), message: message(11) });
    let pending = store.changes().begin(vec![change], at(2)).await.unwrap();
    let list = tasks.list(ROBIN, at(2)).await.unwrap();
    assert_eq!((list.waiting.len(), list.own.len()), (1, 0), "hidden at once");
    tasks.sources_changed(vec![message(11)]).await.unwrap();
    tasks.sources_changed(vec![message(11)]).await.unwrap();
    store.changes().done(&pending).await.unwrap();

    let list = tasks.list(ROBIN, at(3)).await.unwrap();
    assert_eq!(list.waiting.iter().map(|task| task.key).collect::<Vec<_>>(), [other]);
    assert_eq!(list.own[0].key, accepted);
    let gone = tasks.answer(offered, ROBIN, true, day(TODAY), at(3)).await.unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
    let places = |key: TaskKey| {
        store.read("reading a place", move |db| {
            let sql = "SELECT channel_id FROM tasks WHERE id = ?1";
            db.query_row(sql, [key.id.get()], |row| row.get::<_, Option<i64>>(0))
        })
    };
    assert_eq!(places(accepted).await.unwrap(), None);
    assert_eq!(places(other).await.unwrap(), Some(7), "another message's task is untouched");

    // Without sources, a task was someone's own words and outlives the channel.
    let typed = add(&store, new("Typed", ROBIN)).await;
    tasks.channel_deleted(ChannelId::new(7)).await.unwrap();
    let left = tasks.list(ROBIN, at(4)).await.unwrap().waiting;
    assert_eq!(left.iter().map(|task| task.key).collect::<Vec<_>>(), [typed]);
    assert_eq!(places(typed).await.unwrap(), None);
}

#[test]
fn the_first_reminder_is_the_day_before_or_the_day_itself() {
    let first = |due| first_reminder(day(due), day(TODAY)).map(|day| day.to_string());
    assert_eq!(first("2026-12-28").unwrap(), "2026-12-27");
    assert_eq!(first("2026-12-27").unwrap(), "2026-12-27");
    assert_eq!(first(TODAY), None);
    assert_eq!(first("2026-12-01"), None);
}

#[test]
fn keys_survive_a_button() {
    let key = TaskKey { id: TaskId::new(12), created_at: 34 };
    assert_eq!(key.to_string().parse::<TaskKey>().unwrap(), key);
    for wrong in ["", "12", "12.", "a.1", "1.2.3"] {
        assert!(wrong.parse::<TaskKey>().is_err(), "{wrong}");
    }
}
