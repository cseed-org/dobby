use crate::Store;
use dobby_core::{
    ids::{ChannelId, MessageId, UserId},
    ports::discord::{MessageRef, PostedMessage},
    visibility::{ChannelAccess, Place, VisibleChannels},
};
use jiff::Timestamp;

/// A store on a real file. Keep the folder: dropping it deletes the file.
pub(crate) fn store() -> (Store, tempfile::TempDir) {
    let folder = tempfile::tempdir().unwrap();
    (Store::open(&folder.path().join("dobby.sqlite3")).unwrap(), folder)
}

pub(crate) fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap()
}

/// People who can read exactly these channels.
pub(crate) fn seeing(channels: &[u64]) -> VisibleChannels {
    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    VisibleChannels::from_access(channels.iter().map(|id| (ChannelId::new(*id), access)))
}

/// A message in channel 2, or in thread 21 of it, sent at the second of its ID.
pub(crate) fn posted(id: u64, channel: u64, content: &str) -> PostedMessage {
    PostedMessage {
        at: MessageRef { channel: ChannelId::new(channel), message: MessageId::new(id) },
        guild: None,
        parent: (channel == 21).then_some(ChannelId::new(2)),
        author: UserId::new(4),
        author_name: "Sam".into(),
        author_roles: None,
        author_is_bot: false,
        is_system: false,
        in_dobbys_thread: false,
        mentions_dobby: false,
        reply_to: None,
        sent_at: at(id.cast_signed()),
        edited_at: None,
        content: content.into(),
        attachments: vec![],
    }
}

/// Remembers channels 2 and 3 with these messages.
pub(crate) async fn with_messages(messages: Vec<PostedMessage>) -> (Store, tempfile::TempDir) {
    let (store, folder) = store();
    for channel in [2, 3] {
        let by = UserId::new(1);
        store.channels().remember([ChannelId::new(channel)].into(), by, at(0)).await.unwrap();
    }
    store.messages().save(messages, at(10)).await.unwrap();
    (store, folder)
}
