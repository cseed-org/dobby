use super::*;
use crate::{
    Fingerprint, MessageChange, NewClaim, NewTopic, Quiet,
    testing::{at, posted, seeing, with_messages},
};
use dobby_core::{ids::UserId, ports::discord::MessageRef};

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
    let read = vec![(id, Fingerprint::of(&posted(message, channel, "a")))];
    let added = store
        .topics()
        .add(
            Quiet {
                channel: ChannelId::new(channel),
                main: ChannelId::new(if channel == 21 { 2 } else { channel }),
                enabled_at: 0,
            },
            read,
            vec![topic],
            at(9),
        )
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
async fn a_replaced_decision_never_looks_current_again() {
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

    // Not while the later one's message is being deleted, and not afterwards.
    let (channel, message) = (ChannelId::new(2), MessageId::new(6));
    let gone = MessageChange::Deleted(MessageRef { channel, message });
    let pending = store.changes().begin(vec![gone], at(10)).await.unwrap();
    assert!(shown().await.is_empty());
    store.messages().delete(channel, vec![message], at(10)).await.unwrap();
    store.changes().done(&pending).await.unwrap();
    assert!(shown().await.is_empty());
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

#[tokio::test]
async fn the_decisions_of_a_time_leave_out_replaced_ones() {
    let (store, _folder, [friday, monday, sunday]) = world().await;
    let decisions = store.decisions();
    let found = async |channels: &[u64], from, until| -> (Vec<u64>, Vec<DecisionId>) {
        let time = at(from)..at(until);
        let places = decisions.places_made(time.clone()).await.unwrap();
        let made = decisions.made(&seeing(channels), time, 9).await.unwrap();
        let places = places.iter().map(|place| place.id.get()).collect();
        (places, made.iter().map(|one| one.id).collect())
    };
    assert_eq!(found(&[2, 3], 5, 7).await, (vec![2], vec![monday, friday]));
    assert_eq!(found(&[2, 3], 6, 8).await, (vec![2, 3], vec![sunday, monday]));
    assert_eq!(found(&[2], 5, 8).await.1, [monday, friday], "the other channel is hidden");
    decisions.same_matter(friday, monday).await.unwrap();
    assert_eq!(found(&[2, 3], 5, 6).await, (vec![], vec![]));
    assert_eq!(found(&[2], 5, 8).await.1, [monday]);
}

#[test]
fn a_status_is_named_only_when_it_is_not_settled() {
    use DecisionStatus::{Decided, Proposed, Unclear};
    let notes = [Decided, Proposed, Unclear].map(DecisionStatus::note);
    assert_eq!(notes, ["", " (proposed)", " (unclear)"]);
}

#[tokio::test]
async fn an_outdated_decision_comes_back_only_from_another_message() {
    let messages = [5, 6, 8, 9].map(|id| posted(id, 2, "a")).to_vec();
    let (store, _folder) = with_messages(messages).await;
    let channel = ChannelId::new(2);
    let friday = decide(&store, 2, 5, "Friday").await;
    let monday = decide(&store, 2, 6, "Monday").await;
    store.decisions().same_matter(friday, monday).await.unwrap();
    store.messages().delete(channel, vec![MessageId::new(6)], at(10)).await.unwrap();

    // Its topic is built again, as after an edit of another message in it.
    let remove = "DELETE FROM topics";
    store.write("removing", |db| db.execute(remove, [])).await.unwrap();
    let quiet = Quiet { channel, main: channel, enabled_at: 0 };
    let add = async |ids: &[u64]| {
        let read = ids
            .iter()
            .map(|id| (MessageId::new(*id), Fingerprint::of(&posted(*id, channel.get(), "a"))));
        let read = read.collect();
        let ids: Vec<_> = ids.iter().map(|id| MessageId::new(*id)).collect();
        let decision = NewDecision {
            subject: "Mixer date".into(),
            value: "Friday".into(),
            status: DecisionStatus::Decided,
            sources: ids.clone(),
        };
        let claims = vec![NewClaim { text: "Friday".into(), sources: ids.clone() }];
        let topic = NewTopic { title: "Mixer".into(), claims, decisions: vec![decision] };
        store.topics().add(quiet, read, vec![topic], at(11)).await.unwrap().unwrap().len()
    };
    assert_eq!(add(&[5]).await, 0, "not from its own old message");
    store.write("removing", |db| db.execute(remove, [])).await.unwrap();
    assert_eq!(add(&[5, 8]).await, 1, "a later message says it again");
    assert_eq!(add(&[9]).await, 1);

    // Forgetting the channel leaves no trace of it.
    store.channels().forget([channel].into(), UserId::new(1), at(12)).await.unwrap();
    let left = "SELECT count(*) FROM replaced_sources";
    let left = store.read("counting", |db| db.query_row(left, [], |row| row.get::<_, i64>(0)));
    assert_eq!(left.await.unwrap(), 0);
}
