use crate::{
    MESSAGES_KEPT, MessageChange, SearchWords,
    testing::{at, posted, seeing, with_messages},
};
use dobby_core::{
    ids::{ChannelId, MessageId},
    ports::discord::{MessageRef, PostedMessage},
};

fn ids(messages: &[super::StoredMessage]) -> Vec<u64> {
    messages.iter().map(|message| message.at.message.get()).collect()
}

#[tokio::test]
async fn a_search_sees_only_visible_readable_and_recent_messages() {
    let messages = vec![
        posted(1, 2, "the mixer moved"),
        posted(2, 3, "a mixer elsewhere"),
        posted(3, 21, "mixers in a thread"),
        posted(4, 2, "nothing"),
    ];
    let (store, _folder) = with_messages(messages).await;
    let words = SearchWords::new("mixer").unwrap();
    let search = async |channels: &[u64], now| {
        let found = store.messages().search(&seeing(channels), &words, now, 9).await.unwrap();
        let mut ids = ids(&found);
        ids.sort_unstable();
        ids
    };
    assert_eq!(search(&[2], at(10)).await, [1]);
    assert_eq!(search(&[2, 3, 21], at(10)).await, [1, 2, 3]);
    assert!(search(&[], at(10)).await.is_empty());
    assert!(search(&[2], at(1) + MESSAGES_KEPT).await.is_empty(), "even before it is removed");
    let still = async |channels: &[u64]| {
        let all = [1, 2].map(MessageId::new).to_vec();
        let still = store.messages().still_readable(&seeing(channels), all, at(10)).await.unwrap();
        still.iter().map(|(id, _)| id.get()).collect::<Vec<_>>()
    };
    assert_eq!(still(&[2]).await, [1]);
    let place = MessageRef { channel: ChannelId::new(2), message: MessageId::new(1) };
    store.changes().begin(vec![MessageChange::Edited(place)], at(10)).await.unwrap();
    assert!(search(&[2], at(10)).await.is_empty(), "an edit hides it until it is handled");
    assert!(still(&[2]).await.is_empty());
}

#[tokio::test]
async fn neighbours_and_what_was_replied_to_come_along() {
    let reply = PostedMessage { reply_to: Some(MessageId::new(1)), ..posted(5000, 2, "yes") };
    let secret = PostedMessage { reply_to: Some(MessageId::new(2)), ..posted(5002, 2, "no") };
    let messages = vec![
        posted(1, 2, "shall we?"),
        posted(2, 3, "in another channel"),
        posted(100, 2, "too long before"),
        posted(4999, 2, "before"),
        reply,
        posted(5001, 3, "elsewhere"),
        secret,
        posted(9000, 2, "too long after"),
    ];
    let (store, _folder) = with_messages(messages).await;
    let around = async |id: u64| {
        let hit = vec![MessageId::new(id)];
        ids(&store.messages().around(&seeing(&[2]), hit, at(9001), 9).await.unwrap())
    };
    assert_eq!(around(5000).await, [1, 4999, 5002]);
    assert_eq!(around(5002).await, [5000], "not what is said where the asker can't look");
    assert!(around(9000).await.is_empty());
}

#[tokio::test]
async fn a_channel_is_summarized_when_quiet_or_after_the_longest_wait() {
    let messages = vec![posted(10, 2, "a"), posted(50, 2, "b"), posted(20, 3, "c")];
    let (store, _folder) = with_messages(messages).await;
    let due = async |quiet, waiting| {
        let channels =
            store.messages().to_summarize(at(quiet), at(waiting), at(quiet)).await.unwrap();
        channels.iter().map(|quiet| quiet.channel.get()).collect::<Vec<_>>()
    };
    assert!(due(19, 9).await.is_empty());
    assert_eq!(due(20, 9).await, [3]);
    assert_eq!(due(20, 10).await, [2, 3]);
    let since = store.messages().unsummarized_since(&seeing(&[2]), at(50), at(60)).await.unwrap();
    assert_eq!(since.len(), 1, "another channel's count does not show");
    assert_eq!((since[0].count, since[0].first), (1, MessageId::new(50)));
    assert_eq!(since[0].first_sent_at, at(50));
    assert_eq!(since[0].place.id, ChannelId::new(2));
    assert_eq!(
        ids(&store.messages().unsummarized(ChannelId::new(2), at(60), 1).await.unwrap()),
        [10, 50]
    );
    let places = store.messages().places_unsummarized(at(20)..at(50)).await.unwrap();
    assert_eq!(places.iter().map(|place| place.id.get()).collect::<Vec<_>>(), [3]);
}
