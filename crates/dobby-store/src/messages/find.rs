//! Reading remembered messages. Everything for an answer takes the channels its readers can see.

use super::{Fingerprint, Messages, place};
use crate::{SearchWords, from_db, from_ms, ids_json, to_db, to_ms, visible_json};
use dobby_core::{
    Result, Sensitive,
    ids::{ChannelId, MessageId, UserId},
    ports::discord::{ChannelPlace, MessageRef},
    visibility::VisibleChannels,
};
use jiff::Timestamp;
use rusqlite::{Row, params};
use std::ops::Range;

/// Messages this close belong together when there is no reply to go by.
const NEAR_MS: i64 = 30 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMessage {
    pub at: MessageRef,
    pub author: UserId,
    pub author_name: Sensitive,
    pub reply_to: Option<MessageId>,
    pub sent_at: Timestamp,
    pub content: Sensitive,
    pub fingerprint: Fingerprint,
    /// A summary of it was taken apart before.
    pub is_rebuild: bool,
}

/// A place to summarize. Give it back when storing the summary, which is refused if the channel was
/// turned off since, even if it is on again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quiet {
    pub channel: ChannelId,
    /// The remembered channel: the same, or the one the thread is in.
    pub main: ChannelId,
    pub(crate) enabled_at: i64,
}

/// Messages of one place that are not in a summary yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsummarized {
    pub place: ChannelPlace,
    pub count: u32,
    pub first: MessageId,
    pub first_sent_at: Timestamp,
}

const COLUMNS: &str = "m.id, m.channel_id, m.author_id, m.author_name, m.reply_to, m.sent_at,
    m.content, m.content_hash, m.rebuilt_at IS NOT NULL";

fn message(row: &Row<'_>) -> rusqlite::Result<StoredMessage> {
    Ok(StoredMessage {
        at: MessageRef {
            message: MessageId::new(from_db(row.get(0)?)),
            channel: ChannelId::new(from_db(row.get(1)?)),
        },
        author: UserId::new(from_db(row.get(2)?)),
        author_name: row.get::<_, String>(3)?.into(),
        reply_to: row.get::<_, Option<i64>>(4)?.map(|id| MessageId::new(from_db(id))),
        sent_at: from_ms(row.get(5)?)?,
        content: row.get::<_, String>(6)?.into(),
        fingerprint: Fingerprint(row.get(7)?),
        is_rebuild: row.get(8)?,
    })
}

impl Messages<'_> {
    /// The best matches first.
    pub async fn search(
        self,
        visible: &VisibleChannels,
        words: &SearchWords,
        now: Timestamp,
        limit: u32,
    ) -> Result<Vec<StoredMessage>> {
        let (visible, words) = (visible_json(visible), words.clone());
        self.0
            .read("searching messages", move |db| {
                db.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM messages_fts JOIN readable_messages AS m
                         ON m.id = messages_fts.rowid
                     WHERE messages_fts MATCH ?1 AND m.expires_at > ?3
                         AND m.channel_id IN (SELECT value FROM json_each(?2))
                     ORDER BY messages_fts.rank LIMIT ?4"
                ))?
                .query_map(params![words.expression(), visible, to_ms(now), limit], message)?
                .collect()
            })
            .await
    }

    /// What was said right around these messages, and what they reply to. Oldest first, without the
    /// messages themselves.
    pub async fn around(
        self,
        visible: &VisibleChannels,
        messages: Vec<MessageId>,
        now: Timestamp,
        limit: u32,
    ) -> Result<Vec<StoredMessage>> {
        let (visible, ids) = (visible_json(visible), ids_json(&messages));
        self.0
            .read("reading around messages", move |db| {
                db.prepare_cached(&format!(
                    "WITH hit AS (SELECT * FROM messages WHERE id IN (SELECT value FROM json_each(?1))),
                     near (id) AS (
                         SELECT reply_to FROM hit
                         UNION SELECT (SELECT max(b.id) FROM messages AS b
                             WHERE b.channel_id = hit.channel_id AND b.id < hit.id
                                 AND b.sent_at >= hit.sent_at - ?4) FROM hit
                         UNION SELECT (SELECT min(a.id) FROM messages AS a
                             WHERE a.channel_id = hit.channel_id AND a.id > hit.id
                                 AND a.sent_at <= hit.sent_at + ?4) FROM hit
                     )
                     SELECT {COLUMNS} FROM readable_messages AS m
                     WHERE m.id IN (SELECT id FROM near) AND m.id NOT IN (SELECT id FROM hit)
                         AND m.expires_at > ?3
                         AND m.channel_id IN (SELECT value FROM json_each(?2))
                     ORDER BY m.id LIMIT ?5"
                ))?
                .query_map(params![ids, visible, to_ms(now), NEAR_MS, limit], message)?
                .collect()
            })
            .await
    }

    /// Which of these can still be read, and what they say now. For right before an answer is sent.
    pub async fn still_readable(
        self,
        visible: &VisibleChannels,
        messages: Vec<MessageId>,
        now: Timestamp,
    ) -> Result<Vec<(MessageId, Fingerprint)>> {
        let (visible, ids) = (visible_json(visible), ids_json(&messages));
        self.0
            .read("checking sources again", move |db| {
                db.prepare_cached(
                    "SELECT id, content_hash FROM readable_messages
                     WHERE id IN (SELECT value FROM json_each(?1)) AND expires_at > ?3
                         AND channel_id IN (SELECT value FROM json_each(?2))",
                )?
                .query_map(params![ids, visible, to_ms(now)], |row| {
                    Ok((MessageId::new(from_db(row.get(0)?)), Fingerprint(row.get(1)?)))
                })?
                .collect()
            })
            .await
    }

    /// How much was said since then that no summary covers yet, by place.
    pub async fn unsummarized_since(
        self,
        visible: &VisibleChannels,
        since: Timestamp,
        now: Timestamp,
    ) -> Result<Vec<Unsummarized>> {
        let visible = visible_json(visible);
        self.0
            .read("counting recent messages", move |db| {
                db.prepare_cached(
                    "SELECT channel_id, max(parent_id), count(*), min(id), min(sent_at)
                     FROM readable_messages
                     WHERE sent_at >= ?2 AND expires_at > ?3
                         AND channel_id IN (SELECT value FROM json_each(?1))
                         AND id NOT IN (SELECT message_id FROM topic_messages)
                     GROUP BY channel_id ORDER BY channel_id",
                )?
                .query_map(params![visible, to_ms(since), to_ms(now)], |row| {
                    Ok(Unsummarized {
                        place: place(row, 0)?,
                        count: row.get(2)?,
                        first: MessageId::new(from_db(row.get(3)?)),
                        first_sent_at: from_ms(row.get(4)?)?,
                    })
                })?
                .collect()
            })
            .await
    }

    /// Places with messages from this time that no summary covers yet.
    pub async fn places_unsummarized(self, sent: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        self.0
            .read("listing places without summaries", move |db| {
                db.prepare_cached(
                    "SELECT channel_id, max(parent_id) FROM readable_messages
                     WHERE sent_at >= ?1 AND sent_at < ?2
                         AND id NOT IN (SELECT message_id FROM topic_messages)
                     GROUP BY channel_id ORDER BY channel_id",
                )?
                .query_map([to_ms(sent.start), to_ms(sent.end)], |row| place(row, 0))?
                .collect()
            })
            .await
    }

    /// Places with messages to summarize: quiet since `quiet_since`, or with one from before
    /// `waiting_since`. The longest waiting first. Without messages that were summarized again after
    /// `rebuilt_before`.
    pub async fn to_summarize(
        self,
        quiet_since: Timestamp,
        waiting_since: Timestamp,
        rebuilt_before: Timestamp,
    ) -> Result<Vec<Quiet>> {
        self.0
            .read("looking for quiet channels", move |db| {
                db.prepare_cached(
                    "SELECT m.channel_id, c.enabled_at, c.channel_id FROM readable_messages AS m
                         JOIN memory_channels AS c
                             ON c.channel_id = coalesce(m.parent_id, m.channel_id)
                     WHERE m.id NOT IN (SELECT message_id FROM topic_messages)
                         AND (m.rebuilt_at IS NULL OR m.rebuilt_at <= ?3)
                     GROUP BY m.channel_id
                     HAVING max(m.sent_at) <= ?1 OR min(m.sent_at) <= ?2
                     ORDER BY min(m.sent_at)",
                )?
                .query_map([quiet_since, waiting_since, rebuilt_before].map(to_ms), |row| {
                    let channel = ChannelId::new(from_db(row.get(0)?));
                    let main = ChannelId::new(from_db(row.get(2)?));
                    Ok(Quiet { channel, main, enabled_at: row.get(1)? })
                })?
                .collect()
            })
            .await
    }

    /// The oldest and the newest ones, up to `each` of both, in order. Without messages that were
    /// summarized again after `rebuilt_before`.
    pub async fn unsummarized(
        self,
        channel: ChannelId,
        rebuilt_before: Timestamp,
        each: u32,
    ) -> Result<Vec<StoredMessage>> {
        self.0
            .read("reading messages to summarize", move |db| {
                db.prepare_cached(&format!(
                    "WITH waiting AS MATERIALIZED (
                         SELECT id FROM readable_messages WHERE channel_id = ?1
                             AND id NOT IN (SELECT message_id FROM topic_messages)
                             AND (rebuilt_at IS NULL OR rebuilt_at <= ?3)
                     )
                     SELECT {COLUMNS} FROM messages AS m WHERE m.id IN (
                         SELECT * FROM (SELECT id FROM waiting ORDER BY id LIMIT ?2)
                         UNION SELECT * FROM (SELECT id FROM waiting ORDER BY id DESC LIMIT ?2)
                     ) ORDER BY m.id"
                ))?
                .query_map(params![to_db(channel.get()), each, to_ms(rebuilt_before)], message)?
                .collect()
            })
            .await
    }
}

#[cfg(test)]
mod tests;
