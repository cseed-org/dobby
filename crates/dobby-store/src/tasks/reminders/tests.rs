use crate::{
    Store,
    messages::Fingerprint,
    tasks::{NewTask, TaskKey},
    testing::{at, store},
};
use dobby_core::{
    ids::{ChannelId, MessageId, UserId},
    ports::discord::ChannelPlace,
    visibility::{ChannelAccess, Place, VisibleChannels},
};
use jiff::civil::Date;

const SAM: UserId = UserId::new(1);

fn day(text: &str) -> Date {
    text.parse().unwrap()
}

async fn add(store: &Store, title: &str, due: &str, channel: Option<u64>) -> TaskKey {
    let new = NewTask {
        title: title.into(),
        by: SAM,
        owner: SAM,
        due: Some(day(due)),
        event: None,
        place: channel.map(|id| ChannelPlace { id: ChannelId::new(id), parent: None }),
        meeting: None,
        sources: vec![(
            MessageId::new(due.len() as u64 + channel.unwrap_or(0)),
            Fingerprint(vec![0]),
        )],
        remembered_since: None,
    };
    store.tasks().add(new, day("2026-12-20"), at(0)).await.unwrap().unwrap()
}

/// The titles handed out on this day.
async fn claim(store: &Store, today: &str) -> Vec<String> {
    let claimed = store.tasks().claim_reminders(SAM, day(today)).await.unwrap();
    claimed.into_iter().map(|task| task.title.into_exposed()).collect()
}

#[tokio::test]
async fn a_task_comes_the_day_before_and_on_the_day_and_never_twice() {
    let (store, _folder) = store();
    add(&store, "a", "2026-12-24", None).await;
    assert_eq!(store.tasks().to_remind(day("2026-12-22")).await.unwrap(), []);
    assert!(claim(&store, "2026-12-22").await.is_empty());
    for today in ["2026-12-23", "2026-12-24"] {
        assert_eq!(store.tasks().to_remind(day(today)).await.unwrap(), [SAM]);
        assert_eq!(claim(&store, today).await, ["a"]);
        assert_eq!(store.tasks().to_remind(day(today)).await.unwrap(), []);
        assert!(claim(&store, today).await.is_empty());
    }
    assert!(claim(&store, "2026-12-25").await.is_empty());
}

#[tokio::test]
async fn missed_days_make_one_reminder() {
    let (store, _folder) = store();
    add(&store, "a", "2026-12-24", None).await;
    add(&store, "b", "2026-12-26", None).await;
    assert_eq!(claim(&store, "2026-12-26").await, ["a", "b"]);
    assert!(claim(&store, "2026-12-27").await.is_empty());
}

#[tokio::test]
async fn a_released_reminder_comes_again_the_same_day() {
    let (store, _folder) = store();
    add(&store, "a", "2026-12-24", None).await;
    let today = day("2026-12-23");
    let claimed = store.tasks().claim_reminders(SAM, today).await.unwrap();
    store.tasks().release_reminders(SAM, claimed, today).await.unwrap();
    assert_eq!(claim(&store, "2026-12-23").await, ["a"]);
    assert_eq!(claim(&store, "2026-12-24").await, ["a"]);
}

#[tokio::test]
async fn snoozing_moves_the_next_reminder_and_keeps_the_later_ones() {
    let (store, _folder) = store();
    let key = add(&store, "a", "2026-12-28", None).await;
    store.tasks().snooze(key, SAM, day("2026-12-24"), at(1)).await.unwrap();
    assert!(claim(&store, "2026-12-23").await.is_empty());
    for today in ["2026-12-24", "2026-12-27", "2026-12-28"] {
        assert_eq!(claim(&store, today).await, ["a"], "{today}");
    }
    store.tasks().snooze(key, SAM, day("2026-12-31"), at(2)).await.unwrap();
    assert!(claim(&store, "2026-12-30").await.is_empty());
    assert_eq!(claim(&store, "2026-12-31").await, ["a"], "also after it was due");
    assert!(claim(&store, "2027-01-01").await.is_empty());
}

#[tokio::test]
async fn muted_people_are_left_alone_and_get_one_when_they_want_it_again() {
    let (store, _folder) = store();
    add(&store, "a", "2026-12-24", None).await;
    store.tasks().mute(SAM, true, at(1)).await.unwrap();
    assert_eq!(store.tasks().to_remind(day("2026-12-24")).await.unwrap(), []);
    assert!(claim(&store, "2026-12-24").await.is_empty());
    store.tasks().mute(SAM, false, at(2)).await.unwrap();
    assert_eq!(claim(&store, "2026-12-24").await, ["a"]);
}

#[tokio::test]
async fn after_a_restore_the_days_up_to_it_are_skipped() {
    let (store, _folder) = store();
    add(&store, "past", "2026-12-23", None).await;
    add(&store, "today", "2026-12-24", None).await;
    add(&store, "tomorrow", "2026-12-25", None).await;
    for _ in 0..2 {
        store.tasks().skip_reminders(day("2026-12-24")).await.unwrap();
    }
    assert!(claim(&store, "2026-12-24").await.is_empty());
    assert_eq!(claim(&store, "2026-12-25").await, ["tomorrow"]);
}

#[tokio::test]
async fn the_digest_gets_only_tasks_from_the_channels_it_may_use() {
    let (store, _folder) = store();
    add(&store, "seen", "2026-12-24", Some(7)).await;
    add(&store, "hidden", "2026-12-24", Some(8)).await;
    add(&store, "private", "2026-12-24", None).await;
    add(&store, "later", "2027-02-01", Some(7)).await;
    let finished = add(&store, "finished", "2026-12-24", Some(7)).await;
    store.tasks().finish(finished, SAM, at(1)).await.unwrap();
    add(&store, "deleted", "2026-12-24", Some(9)).await;
    let sql = "INSERT INTO deleted_messages VALUES (19, 9, 0)";
    store.write("deleting a message", move |db| db.execute(sql, [])).await.unwrap();

    let until = day("2026-12-31");
    let mut places = store.tasks().places(until).await.unwrap();
    places.sort_by_key(|place| place.id);
    assert_eq!(places.iter().map(|place| place.id.get()).collect::<Vec<_>>(), [7, 8, 9]);
    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    let open = [7, 9].map(|id| (ChannelId::new(id), access));
    let visible = VisibleChannels::from_access(open);
    let found = store.tasks().due_by(until, &visible).await.unwrap();
    assert_eq!(found.iter().map(|task| task.title.expose()).collect::<Vec<_>>(), ["seen"]);
    assert_eq!(store.tasks().due_by(until, &VisibleChannels::default()).await.unwrap(), []);
}

#[tokio::test]
async fn a_restored_task_is_not_in_the_digest_until_its_message_was_compared() {
    let (store, folder) = store();
    add(&store, "still there", "2026-12-24", Some(7)).await;
    add(&store, "deleted since", "2026-12-24", Some(8)).await;
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    let restored = Store::open(&copy).unwrap();
    restored.finish_restore(at(20)).await.unwrap();

    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    let channels = [7, 8].map(ChannelId::new);
    let visible = VisibleChannels::from_access(channels.map(|id| (id, access)));
    let shown = async |store: &Store| {
        let found = store.tasks().due_by(day("2026-12-31"), &visible).await.unwrap();
        found.into_iter().map(|task| task.title.into_exposed()).collect::<Vec<_>>()
    };
    assert_eq!(shown(&store).await.len(), 2, "without a restore nothing waits");
    assert!(shown(&restored).await.is_empty());
    assert_eq!(restored.tasks().list(SAM, at(21)).await.unwrap().own.len(), 2, "its owner has it");

    let messages = restored.messages();
    messages.checked(channels[0], MessageId::new(0), MessageId::new(17)).await.unwrap();
    messages.delete(channels[1], vec![MessageId::new(18)], at(22)).await.unwrap();
    assert!(messages.unchecked_places().await.unwrap().is_empty());
    assert_eq!(shown(&restored).await, ["still there"]);
    assert_eq!(restored.tasks().list(SAM, at(23)).await.unwrap().own.len(), 2);
}
