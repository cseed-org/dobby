use super::*;
use crate::{
    Fingerprint, NewClaim, NewTopic, Quiet,
    testing::{at, posted, seeing, with_messages},
};

/// A decision that rests on one message.
async fn decide(store: &Store, channel: u64, message: u64, value: &str) -> DecisionId {
    let id = MessageId::new(message);
    let decision = NewDecision {
        subject: "Mixer date".into(),
        value: value.into(),
        status: DecisionStatus::Decided,
        sources: vec![id],
    };
    let claims = vec![NewClaim { text: value.into(), sources: vec![id] }];
    let topic = NewTopic { title: "Mixer".into(), claims, decisions: vec![decision] };
    let read = vec![(id, Fingerprint::of(id, "a"))];
    let added = store
        .topics()
        .add(Quiet { channel: ChannelId::new(channel), enabled_at: 0 }, read, vec![topic], at(9))
        .await;
    added.unwrap().unwrap()[0]
}

async fn world() -> (Store, tempfile::TempDir, [DecisionId; 3]) {
    let messages = vec![posted(5, 2, "a"), posted(6, 2, "a"), posted(7, 3, "a")];
    let (store, folder) = with_messages(messages).await;
    let ids = [
        decide(&store, 2, 5, "Friday").await,
        decide(&store, 2, 6, "Monday").await,
        decide(&store, 3, 7, "Sunday").await,
    ];
    (store, folder, ids)
}

#[tokio::test]
async fn a_later_decision_closes_an_earlier_one_until_it_is_deleted() {
    let (store, _folder, [friday, monday, sunday]) = world().await;
    let decisions = store.decisions();
    // Whichever way round, the later one counts.
    decisions.same_matter(monday, friday).await.unwrap();
    // Closing across channels would show one channel in another.
    decisions.same_matter(monday, sunday).await.unwrap();
    decisions.same_matter(monday, monday).await.unwrap();
    let shown = async || -> Vec<(String, bool)> {
        let found = decisions.since(&seeing(&[2]), at(0), 9).await.unwrap();
        found.into_iter().map(|one| (one.value.into_exposed(), one.is_replaced)).collect()
    };
    assert_eq!(shown().await, [("Monday".to_owned(), false), ("Friday".to_owned(), true)]);
    let open = decisions.open_in(ChannelId::new(2), 9).await.unwrap();
    assert_eq!(open.iter().map(|one| one.id).collect::<Vec<_>>(), [monday]);

    let gone = vec![MessageId::new(6)];
    store.messages().delete(ChannelId::new(2), gone, at(10)).await.unwrap();
    assert_eq!(shown().await, [("Friday".to_owned(), false)]);
}

#[tokio::test]
async fn decisions_are_found_only_in_visible_channels() {
    let (store, _folder, [friday, monday, sunday]) = world().await;
    let words = SearchWords::new("the date of the mixer").unwrap();
    let decisions = store.decisions();
    let found = decisions.search(&seeing(&[3]), &words, 9).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].id, found[0].decided_at), (sunday, at(7)));
    assert_eq!(
        (found[0].status, &found[0].sources[..]),
        (DecisionStatus::Decided, &[MessageId::new(7)][..])
    );
    assert_eq!(found[0].place, ChannelPlace { id: ChannelId::new(3), parent: None });
    assert!(decisions.search(&seeing(&[]), &words, 9).await.unwrap().is_empty());
    let all = vec![friday, monday, sunday];
    let still = decisions.still_readable(&seeing(&[2]), all).await.unwrap();
    assert_eq!(still, [friday, monday]);
}

#[test]
fn a_status_is_named_only_when_it_is_not_settled() {
    use DecisionStatus::{Decided, Proposed, Unclear};
    let notes = [Decided, Proposed, Unclear].map(DecisionStatus::note);
    assert_eq!(notes, ["", " (proposed)", " (unclear)"]);
}
