//! Which messages belong together, before any model sees them: replies first, then time.

use dobby_store::StoredMessage;
use jiff::SignedDuration;

/// A longer silence starts another conversation.
pub const PAUSE: SignedDuration = SignedDuration::from_mins(30);
const MAX_MESSAGES: usize = 60;
const MAX_CHARS: usize = 12_000;

/// Splits the messages of one channel or thread, oldest first, into conversations that fit in one
/// request. Every message is in exactly one, in order.
pub fn conversations(messages: Vec<StoredMessage>) -> Vec<Vec<StoredMessage>> {
    let mut groups: Vec<Vec<StoredMessage>> = Vec::new();
    // Where the message before went.
    let mut last: Option<usize> = None;
    for message in messages {
        let replied = message.reply_to.and_then(|id| {
            groups.iter().position(|group| group.iter().any(|known| known.at.message == id))
        });
        let recent = last.filter(|group| {
            let before = groups[*group].last();
            before.is_some_and(|before| message.sent_at.duration_since(before.sent_at) <= PAUSE)
        });
        let size = |group: &[StoredMessage]| -> usize {
            group.iter().map(|message| message.content.expose().len()).sum()
        };
        let fits = |group: &usize| {
            let group = &groups[*group];
            group.len() < MAX_MESSAGES && size(group) + message.content.expose().len() <= MAX_CHARS
        };
        let index = replied.filter(fits).or(recent.filter(fits)).unwrap_or(groups.len());
        if index == groups.len() {
            groups.push(vec![]);
        }
        groups[index].push(message);
        last = Some(index);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_core::{
        ids::{ChannelId, MessageId, UserId},
        ports::discord::{MessageRef, PostedMessage},
    };
    use dobby_store::Fingerprint;
    use jiff::Timestamp;

    /// Grouping does not look at it.
    fn any_fingerprint() -> Fingerprint {
        Fingerprint::of(&PostedMessage {
            at: MessageRef { channel: ChannelId::new(1), message: MessageId::new(1) },
            guild: None,
            parent: None,
            author: UserId::new(1),
            author_name: "Sam".into(),
            author_roles: None,
            author_is_bot: false,
            is_system: false,
            in_dobbys_thread: false,
            mentions_dobby: false,
            reply_to: None,
            sent_at: Timestamp::UNIX_EPOCH,
            edited_at: None,
            content: "a".into(),
            attachments: vec![],
        })
    }

    fn message(id: u64, minute: i64, reply_to: Option<u64>, content: &str) -> StoredMessage {
        StoredMessage {
            at: MessageRef { channel: ChannelId::new(1), message: MessageId::new(id) },
            author: UserId::new(1),
            author_name: "Sam".into(),
            reply_to: reply_to.map(MessageId::new),
            sent_at: Timestamp::from_second(minute * 60).unwrap(),
            content: content.into(),
            fingerprint: any_fingerprint(),
            is_rebuild: false,
        }
    }

    fn ids(messages: Vec<StoredMessage>) -> Vec<Vec<u64>> {
        let id = |message: &StoredMessage| message.at.message.get();
        conversations(messages).iter().map(|group| group.iter().map(id).collect()).collect()
    }

    #[test]
    fn replies_go_before_time() {
        let messages = vec![
            message(1, 0, None, "a"),
            message(2, 30, None, "a"),
            message(3, 61, None, "b"),
            message(4, 62, Some(1), "a"),
            message(5, 63, None, "a"),
            message(6, 64, Some(3), "b"),
            message(7, 65, Some(99), "b"),
        ];
        assert_eq!(ids(messages), [vec![1, 2, 4, 5], vec![3, 6, 7]]);
        assert!(ids(vec![]).is_empty());
    }

    #[test]
    fn a_long_conversation_is_split_and_nothing_is_lost() {
        let many = (0..130).map(|id| message(id, 0, None, "a")).collect();
        assert_eq!(ids(many).iter().map(Vec::len).collect::<Vec<_>>(), [60, 60, 10]);
        let long = "a".repeat(5000);
        let long = (0..5).map(|id| message(id, 0, Some(0), &long)).collect();
        assert_eq!(ids(long).iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 1]);
    }
}
