//! Remembered messages: which channels, storing, and keeping them in step with Discord. Read them
//! through `readable_messages`, never the table. What removes words goes through `Store::purge`.
//!
//! History pages and retried edits can be older than what Dobby heard since. Every message goes
//! through [`put`], which refuses what was deleted and keeps the newer version.

mod removal;

use crate::{Store, audit, from_db, to_db, to_ms};
use dobby_core::{
    Result,
    ids::{ChannelId, MessageId, UserId},
    ports::discord::{ChannelPlace, PostedMessage},
};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};

/// How long Dobby keeps what people wrote.
pub const MESSAGES_KEPT: SignedDuration = SignedDuration::from_hours(24 * 90);

/// Tells whether a message is still as it was: when it was last edited, or else sent. A hash of its
/// words would give short ones away to whoever tries texts. In the `content_hash` columns.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub(crate) Vec<u8>);

impl Fingerprint {
    pub fn of(message: &PostedMessage) -> Self {
        Self(version(message).to_be_bytes().to_vec())
    }

    /// For another table of sources.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

fn version(message: &PostedMessage) -> i64 {
    to_ms(message.edited_at.unwrap_or(message.sent_at))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownMessage {
    pub id: MessageId,
    pub fingerprint: Fingerprint,
    /// Its words are stored. If not, only a summary or decision points to it, or it had none.
    pub has_words: bool,
}

#[derive(Clone, Copy)]
pub struct Messages<'a>(pub(crate) &'a Store);

impl Messages<'_> {
    /// Remembers this channel and its threads from now on. Pass a channel that Discord just listed,
    /// never a thread: if it was once taken for deleted, that was wrong.
    pub async fn turn_on(self, channel: ChannelId, by: UserId, now: Timestamp) -> Result<()> {
        self.0
            .write("turning a channel's memory on", move |db| {
                let added = db.execute(
                    "INSERT INTO memory_channels (channel_id, enabled_by, enabled_at)
                     VALUES (?1, ?2, ?3) ON CONFLICT (channel_id) DO NOTHING",
                    params![to_db(channel.get()), to_db(by.get()), to_ms(now)],
                )?;
                if added == 1 {
                    audit::insert(db, now, Some(by), "memory.on", &channel.to_string(), "done")?;
                }
                db.execute(
                    "DELETE FROM deleted_channels WHERE channel_id = ?1",
                    [to_db(channel.get())],
                )?;
                Ok(())
            })
            .await
    }

    /// Forgets the channel and its threads: messages, summaries and decisions. Decisions of a
    /// meeting stay.
    pub async fn turn_off(self, channel: ChannelId, by: UserId, now: Timestamp) -> Result<()> {
        self.0
            .purge("turning a channel's memory off", move |db| {
                if removal::forget_channel(db, channel, false, now)? {
                    audit::insert(db, now, Some(by), "memory.off", &channel.to_string(), "done")?;
                }
                Ok(())
            })
            .await
    }

    /// The channels an admin turned on.
    pub async fn remembered(self) -> Result<Vec<ChannelId>> {
        self.0
            .read("listing remembered channels", |db| {
                db.prepare_cached("SELECT channel_id FROM memory_channels ORDER BY channel_id")?
                    .query_map([], |row| Ok(ChannelId::new(from_db(row.get(0)?))))?
                    .collect()
            })
            .await
    }

    /// Every channel and thread that Dobby has something from, also when only a summary or decision
    /// is left. Ask Discord which of them someone can see.
    pub async fn places(self) -> Result<Vec<ChannelPlace>> {
        self.0
            .read("listing remembered places", |db| {
                db.prepare_cached(
                    "SELECT channel_id, NULL FROM memory_channels
                     UNION SELECT channel_id, parent_id FROM messages
                     UNION SELECT channel_id, parent_id FROM topics
                     UNION SELECT channel_id, parent_id FROM decisions
                         WHERE channel_id IS NOT NULL",
                )?
                .query_map([], |row| place(row, 0))?
                .collect()
            })
            .await
    }

    /// The remembered channels, and every other place with something from after `since`.
    pub async fn places_since(self, since: Timestamp) -> Result<Vec<ChannelPlace>> {
        self.0
            .read("listing remembered places", move |db| {
                db.prepare_cached(
                    "SELECT channel_id, NULL FROM memory_channels
                     UNION SELECT channel_id, parent_id FROM messages WHERE sent_at >= ?1
                     UNION SELECT channel_id, parent_id FROM topics WHERE last_message_at >= ?1
                     UNION SELECT channel_id, parent_id FROM decisions
                         WHERE channel_id IS NOT NULL AND decided_at >= ?1",
                )?
                .query_map([to_ms(since)], |row| place(row, 0))?
                .collect()
            })
            .await
    }

    /// The places whose sources a restored backup still has to compare with Discord. Drops those that
    /// nothing rests on any more, or their places would be asked for forever.
    pub async fn unchecked_places(self) -> Result<Vec<ChannelPlace>> {
        self.0
            .write("listing unchecked places", |db| {
                db.execute(
                    "DELETE FROM unchecked_messages AS u
                     WHERE NOT EXISTS (SELECT 1 FROM topic_messages WHERE message_id = u.message_id)
                         AND NOT EXISTS (SELECT 1 FROM claim_sources WHERE message_id = u.message_id)
                         AND NOT EXISTS (
                             SELECT 1 FROM decision_sources WHERE message_id = u.message_id
                         )",
                    [],
                )?;
                db.prepare_cached(
                    "SELECT channel_id, coalesce(
                         (SELECT max(parent_id) FROM topics WHERE channel_id = u.channel_id),
                         (SELECT max(parent_id) FROM decisions WHERE channel_id = u.channel_id)
                     ) FROM (SELECT DISTINCT channel_id FROM unchecked_messages) AS u",
                )?
                .query_map([], |row| place(row, 0))?
                .collect()
            })
            .await
    }

    /// Stores those that belong to a remembered channel, are not from a bot, are at most 90 days
    /// old, and are not known to be deleted. Returns the threads Dobby had nothing from before.
    pub async fn save(
        self,
        messages: Vec<PostedMessage>,
        now: Timestamp,
    ) -> Result<Vec<ChannelPlace>> {
        self.0
            .write("remembering messages", move |db| {
                let mut new = Vec::new();
                for message in &messages {
                    let place = ChannelPlace { id: message.at.channel, parent: message.parent };
                    if put(db, message, now)? && place.parent.is_some() {
                        new.push(place);
                    }
                }
                Ok(new)
            })
            .await
    }

    /// Replaces the words of an edited message, everywhere, and takes apart what was made from the
    /// old ones.
    pub async fn edit(self, message: PostedMessage, now: Timestamp) -> Result<()> {
        self.0
            .purge("changing a remembered message", move |db| put(db, &message, now).map(drop))
            .await
    }

    /// Removes these messages and what was made from them, and never takes them back.
    pub async fn delete(
        self,
        channel: ChannelId,
        messages: Vec<MessageId>,
        now: Timestamp,
    ) -> Result<()> {
        self.0
            .purge("forgetting deleted messages", move |db| {
                messages.iter().try_for_each(|id| removal::delete(db, channel, *id, now))
            })
            .await
    }

    /// The same for a channel with its threads, or for one thread.
    pub async fn delete_channel(self, channel: ChannelId, now: Timestamp) -> Result<()> {
        self.0
            .purge("forgetting a deleted channel", move |db| {
                db.execute(
                    "INSERT OR IGNORE INTO deleted_channels VALUES (?1, ?2)",
                    params![to_db(channel.get()), to_ms(now)],
                )?;
                removal::forget_channel(db, channel, true, now).map(drop)
            })
            .await
    }

    /// Removes messages that are 90 days old. Also empties the log of older changes, so run it even
    /// when nothing is due. Returns how many it removed.
    pub async fn expire(self, now: Timestamp) -> Result<usize> {
        self.0
            .purge("removing messages after 90 days", move |db| {
                let removed =
                    db.execute("DELETE FROM messages WHERE expires_at <= ?1", [to_ms(now)])?;
                // These only said that there was nothing worth keeping in their messages.
                db.execute(
                    "DELETE FROM topics WHERE hidden_at IS NOT NULL AND last_message_at <= ?1",
                    [to_ms(now - MESSAGES_KEPT)],
                )?;
                Ok(removed)
            })
            .await
    }

    /// The messages of one place that Dobby has or that something rests on, oldest first, after this
    /// one. With what each said last, to compare with Discord.
    pub async fn known(
        self,
        channel: ChannelId,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<KnownMessage>> {
        self.0
            .read("listing known messages", move |db| {
                db.prepare_cached(
                    // Each part ends at the limit by itself, so a long channel is not read whole.
                    "SELECT id, content_hash, max(has_words) FROM (
                         SELECT * FROM (
                             SELECT id, content_hash, content <> '' AS has_words
                             FROM messages WHERE channel_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3
                         )
                         UNION ALL SELECT * FROM (
                             SELECT s.message_id, s.content_hash, 0 FROM topic_messages AS s
                                 JOIN topics AS t ON t.id = s.topic_id
                             WHERE t.channel_id = ?1 AND s.message_id > ?2
                             ORDER BY s.message_id LIMIT ?3
                         )
                         UNION ALL SELECT * FROM (
                             SELECT s.message_id, s.content_hash, 0 FROM decision_sources AS s
                                 JOIN decisions AS d ON d.id = s.decision_id
                             WHERE d.channel_id = ?1 AND s.message_id > ?2
                             ORDER BY s.message_id LIMIT ?3
                         )
                     ) GROUP BY id, content_hash ORDER BY id LIMIT ?3",
                )?
                .query_map(params![to_db(channel.get()), to_db(after.get()), limit], |row| {
                    Ok(KnownMessage {
                        id: MessageId::new(from_db(row.get(0)?)),
                        fingerprint: Fingerprint(row.get(1)?),
                        has_words: row.get(2)?,
                    })
                })?
                .collect()
            })
            .await
    }

    /// These were compared with Discord: after `from`, up to and including `to`. What was different
    /// has to be in [`Store::changes`] by now, or it would show again.
    pub async fn checked(self, channel: ChannelId, from: MessageId, to: MessageId) -> Result<()> {
        self.0
            .write("noting checked sources", move |db| {
                db.execute(
                    "DELETE FROM unchecked_messages
                     WHERE channel_id = ?1 AND message_id > ?2 AND message_id <= ?3",
                    params![to_db(channel.get()), to_db(from.get()), to_db(to.get())],
                )
                .map(drop)
            })
            .await
    }
}

/// Stores one message if it may be, and returns whether it is the first from its place. The only way
/// into the table.
fn put(db: &Connection, message: &PostedMessage, now: Timestamp) -> rusqlite::Result<bool> {
    let (id, channel) = (to_db(message.at.message.get()), to_db(message.at.channel.get()));
    // Discord does not always tell a thread's parent, and then what is stored knows it. A thread whose
    // parent nobody knows is not in memory_channels, so it is refused as well.
    let parent: Option<i64> = match message.parent {
        Some(parent) => Some(to_db(parent.get())),
        None => db
            .prepare_cached("SELECT max(parent_id) FROM messages WHERE channel_id = ?1")?
            .query_row([channel], |row| row.get(0))?,
    };
    let may: bool = db
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM memory_channels WHERE channel_id IN (?2, ?3))
                 AND NOT EXISTS (SELECT 1 FROM deleted_messages WHERE message_id = ?1)
                 AND NOT EXISTS (SELECT 1 FROM deleted_channels WHERE channel_id IN (?2, ?3))",
        )?
        .query_row(params![id, channel, parent], |row| row.get(0))?;
    let content = message.content.expose();
    let fingerprint = Fingerprint::of(message);
    if !may || message.author_is_bot {
        // A meeting's decision can rest on a message of any channel.
        removal::take_apart(db, message.at.message, Some(&fingerprint))?;
        return Ok(false);
    }
    let version = version(message);
    let stored: Option<(i64, bool)> = db
        .prepare_cached(
            "SELECT coalesce(edited_at, sent_at), content <> '' FROM messages WHERE id = ?1",
        )?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if stored.is_some_and(|(stored, _)| stored > version) {
        return Ok(false);
    }
    let expires_at = message.sent_at + MESSAGES_KEPT;
    let mut is_first = false;
    // Without an edit the words are the same. Should Discord send none, keep them.
    let is_same = stored == Some((version, true));
    if expires_at > now && !is_same {
        is_first = !db
            .prepare_cached("SELECT 1 FROM messages WHERE channel_id = ?1 LIMIT 1")?
            .exists([channel])?;
        db.prepare_cached(
            "INSERT INTO messages (id, channel_id, parent_id, author_id, author_name, reply_to,
                 content, content_hash, sent_at, edited_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (id) DO UPDATE SET author_name = excluded.author_name,
                 content = excluded.content, content_hash = excluded.content_hash,
                 edited_at = excluded.edited_at",
        )?
        .execute(params![
            id,
            channel,
            parent,
            to_db(message.author.get()),
            message.author_name.expose(),
            message.reply_to.map(|id| to_db(id.get())),
            content,
            fingerprint.0,
            to_ms(message.sent_at),
            message.edited_at.map(to_ms),
            to_ms(expires_at),
        ])?;
    }
    removal::take_apart(db, message.at.message, Some(&fingerprint))?;
    Ok(is_first)
}

/// From two columns: the channel and its parent.
pub(crate) fn place(row: &Row<'_>, first: usize) -> rusqlite::Result<ChannelPlace> {
    let id = ChannelId::new(from_db(row.get(first)?));
    let parent = row.get::<_, Option<i64>>(first + 1)?;
    Ok(ChannelPlace { id, parent: parent.map(|id| ChannelId::new(from_db(id))) })
}

#[cfg(test)]
mod tests;
