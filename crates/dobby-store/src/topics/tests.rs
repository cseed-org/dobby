use super::*;
use crate::testing::{at, posted, seeing, with_messages};

fn read(messages: &[(u64, &str)]) -> Vec<(MessageId, Fingerprint)> {
    // Only the time of an edit counts, not the text.
    let of = |(id, text): &(u64, &str)| {
        let mut message = posted(*id, 2, text);
        message.edited_at = (*text == "edited").then(|| at(8));
        (message.at.message, Fingerprint::of(&message))
    };
    messages.iter().map(of).collect()
}

fn topic(title: &str, claim: &str, source: u64) -> NewTopic {
    let sources = vec![MessageId::new(source)];
    NewTopic {
        title: title.into(),
        claims: vec![NewClaim { text: claim.into(), sources: sources.clone() }],
        decisions: vec![NewDecision {
            subject: title.into(),
            value: claim.into(),
            status: DecisionStatus::Decided,
            sources,
        }],
    }
}

const THREAD: Quiet = quiet(21);

const fn quiet(channel: u64) -> Quiet {
    Quiet { channel: ChannelId::new(channel), enabled_at: 0 }
}

#[tokio::test]
async fn a_summary_is_found_only_by_those_who_can_see_its_channel() {
    let (store, _folder) = with_messages(vec![posted(5, 21, "a"), posted(6, 21, "b")]).await;
    let messages = [(5, "a"), (6, "b")];
    let new = vec![topic("Mixer", "It moved to Friday", 6)];
    let added = store.topics().add(THREAD, read(&messages), new, at(9)).await.unwrap();
    assert_eq!(added.unwrap().len(), 1);
    let words = SearchWords::new("When is the mixer?").unwrap();
    let found = store.topics().search(&seeing(&[21]), &words, 5).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].place,
        ChannelPlace { id: THREAD.channel, parent: Some(ChannelId::new(2)) }
    );
    assert_eq!((found[0].title.expose(), found[0].last_message_at), ("Mixer", at(6)));
    assert_eq!(found[0].claims[0].sources, [MessageId::new(6)]);
    assert_eq!(store.topics().since(&seeing(&[21]), at(6), 5).await.unwrap(), found);
    assert!(store.topics().since(&seeing(&[21]), at(7), 5).await.unwrap().is_empty());
    let ids = vec![found[0].id];
    assert_eq!(store.topics().still_readable(&seeing(&[21]), ids.clone()).await.unwrap(), ids);

    // Seeing the channel is not enough for a private thread in it.
    for others in [seeing(&[2, 3]), seeing(&[])] {
        assert!(store.topics().search(&others, &words, 5).await.unwrap().is_empty());
        assert!(store.topics().since(&others, at(0), 5).await.unwrap().is_empty());
        assert!(store.topics().still_readable(&others, ids.clone()).await.unwrap().is_empty());
    }
    let gone = vec![MessageId::new(5)];
    store.messages().delete(THREAD.channel, gone, at(10)).await.unwrap();
    assert!(store.topics().still_readable(&seeing(&[21]), ids).await.unwrap().is_empty());
}

#[tokio::test]
async fn nothing_is_stored_when_a_message_changed_while_the_model_wrote() {
    let (store, _folder) = with_messages(vec![posted(5, 2, "a"), posted(6, 2, "b")]).await;
    let channel = ChannelId::new(2);
    let add = async |messages: &[(u64, &str)]| {
        let new = vec![topic("Mixer", "It moved", 6)];
        store.topics().add(quiet(2), read(messages), new, at(9)).await.unwrap()
    };
    assert_eq!(add(&[(5, "edited"), (6, "b")]).await, None);
    assert_eq!(add(&[(6, "b"), (7, "deleted")]).await, None);
    assert_eq!(add(&[]).await, None);
    let elsewhere = store.topics().add(quiet(3), read(&[(5, "a")]), vec![], at(9));
    assert_eq!(elsewhere.await.unwrap(), None);
    assert_eq!(store.messages().unsummarized(channel, 9).await.unwrap().len(), 2);
    assert!(add(&[(5, "a"), (6, "b")]).await.is_some());
    assert_eq!(add(&[(5, "a"), (6, "b")]).await, None, "once is enough");
}

#[tokio::test]
async fn a_statement_without_a_given_source_is_refused() {
    let (store, _folder) = with_messages(vec![posted(5, 2, "a")]).await;
    let unproven = NewClaim { text: "b".into(), sources: vec![] };
    for bad in [
        topic("a", "b", 6),
        NewTopic { claims: vec![unproven], ..topic("a", "b", 5) },
        NewTopic { claims: vec![], ..topic("a", "b", 5) },
    ] {
        let added = store.topics().add(quiet(2), read(&[(5, "a")]), vec![bad], at(9)).await;
        assert_eq!(added.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    assert!(store.topics().since(&seeing(&[2]), at(0), 5).await.unwrap().is_empty());
}

#[tokio::test]
async fn small_talk_is_noted_and_shown_nowhere() {
    let (store, _folder) = with_messages(vec![posted(5, 2, "lol")]).await;
    assert_eq!(store.messages().to_summarize(at(5), at(0)).await.unwrap(), [quiet(2)]);
    let added = store.topics().add(quiet(2), read(&[(5, "lol")]), vec![], at(9)).await.unwrap();
    assert_eq!(added, Some(vec![]));
    assert!(store.topics().since(&seeing(&[2]), at(0), 5).await.unwrap().is_empty());
    assert!(store.messages().to_summarize(at(9), at(9)).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_summary_made_before_the_channel_was_turned_off_does_not_come_back() {
    let messages = || vec![posted(5, 2, "a"), posted(6, 21, "a")];
    let (store, _folder) = with_messages(messages()).await;
    let begun = store.messages().to_summarize(at(9), at(0)).await.unwrap();
    assert_eq!(begun, [quiet(2), quiet(21)]);
    let (channel, by) = (ChannelId::new(2), dobby_core::ids::UserId::new(1));
    store.channels().forget([channel].into(), by, at(10)).await.unwrap();
    let add = async |place, id| {
        let new = vec![topic("Mixer", "It moved", id)];
        store.topics().add(place, read(&[(id, "a")]), new, at(12)).await.unwrap()
    };
    assert_eq!(add(begun[0], 5).await, None);
    // On again, and the same messages were read from Discord again.
    store.channels().remember([channel].into(), by, at(11)).await.unwrap();
    store.messages().save(messages(), at(11)).await.unwrap();
    assert_eq!(add(begun[0], 5).await, None);
    assert_eq!(add(begun[1], 6).await, None, "the same for its thread");
    let now = store.messages().to_summarize(at(9), at(0)).await.unwrap();
    assert!(add(now[0], 5).await.is_some());
}
