use super::*;
use crate::testing::{at, store};

const SAM: UserId = UserId::new(u64::MAX);
const DM: ChannelId = ChannelId::new(5);

#[tokio::test]
async fn a_value_is_told_once_and_a_new_one_again() {
    let (store, folder) = store();
    let notices = store.notices();
    assert!(notices.claim("late", "e1", "a", Some(SAM), at(1)).await.unwrap());
    assert!(!notices.claim("late", "e1", "a", Some(SAM), at(2)).await.unwrap());
    assert!(notices.claim("other", "e1", "a", None, at(2)).await.unwrap(), "kinds are apart");
    assert!(notices.claim("late", "e1", "b", Some(SAM), at(3)).await.unwrap());
    let known = Notice { id: "e1".into(), value: "b".into(), person: Some(SAM) };
    assert_eq!(notices.get("late", "e1").await.unwrap(), Some(known.clone()));
    assert_eq!(notices.all("late").await.unwrap(), [known]);
    notices.release("late", "e1").await.unwrap();
    assert_eq!(notices.get("late", "e1").await.unwrap(), None);
    assert!(notices.claim("late", "e1", "b", None, at(4)).await.unwrap());

    // After a restart, and after a backup is restored.
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    for file in ["dobby.sqlite3", "copy.sqlite3"] {
        let store = Store::open(&folder.path().join(file)).unwrap();
        assert!(!store.notices().claim("late", "e1", "b", None, at(5)).await.unwrap(), "{file}");
    }
}

#[tokio::test]
async fn only_the_first_list_is_noted_in_silence() {
    let (store, _folder) = store();
    let notices = store.notices();
    assert!(notices.begin("officer", vec!["u1".into()], at(1)).await.unwrap());
    assert!(!notices.begin("officer", vec!["u2".into()], at(2)).await.unwrap());
    assert!(!notices.claim("officer", "u1", "", None, at(3)).await.unwrap());
    assert!(notices.claim("officer", "u2", "", None, at(3)).await.unwrap());
    assert_eq!(notices.all("officer").await.unwrap().len(), 2, "without the mark");
}

#[tokio::test]
async fn of_two_answers_at_the_same_moment_one_counts() {
    let (store, _folder) = store();
    let requests = store.open_requests();
    requests.start(SAM, DM, MessageId::new(10), "{}".into(), at(1)).await.unwrap();
    let read = requests.get(SAM).await.unwrap().unwrap();
    assert_eq!((read.channel, read.last_message, read.updated_at), (DM, MessageId::new(10), at(1)));
    let answer = |id| requests.advance(&read, MessageId::new(id), format!("[{id}]"), at(2));
    let (first, second) = tokio::join!(answer(11), answer(12));
    assert!(first.unwrap() ^ second.unwrap());
    assert!(!requests.close(&read).await.unwrap(), "it went on meanwhile");
    let read = requests.get(SAM).await.unwrap().unwrap();
    let (first, second) = tokio::join!(requests.close(&read), requests.close(&read));
    assert!(first.unwrap() ^ second.unwrap());
    assert_eq!(requests.get(SAM).await.unwrap(), None);
}

#[tokio::test]
async fn a_new_request_is_never_taken_for_the_old_one() {
    let (store, _folder) = store();
    let requests = store.open_requests();
    let start = || requests.start(SAM, DM, MessageId::new(10), "{}".into(), at(1));
    start().await.unwrap();
    let old = requests.get(SAM).await.unwrap().unwrap();
    start().await.unwrap();
    assert!(!requests.advance(&old, MessageId::new(11), "[]".into(), at(1)).await.unwrap());
    assert!(!requests.close(&old).await.unwrap());
}

#[tokio::test]
async fn old_requests_are_forgotten_and_never_in_a_backup() {
    let (store, folder) = store();
    let requests = store.open_requests();
    let content = r#"{"title":"zanzibar"}"#;
    requests.start(SAM, DM, MessageId::new(1), content.into(), at(10)).await.unwrap();
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    assert_eq!(requests.forget(at(10)).await.unwrap(), 0);
    assert_eq!(requests.forget(at(11)).await.unwrap(), 1);
    for file in std::fs::read_dir(folder.path()).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(8).any(|part| part == b"zanzibar"));
    }
}
