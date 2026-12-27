//! Decisions and their sources. Read them through `readable_decisions`. A later decision closes an
//! earlier one and never overwrites it.

use crate::{
    SearchWords, Store, from_db, from_ms,
    messages::place,
    to_db, to_ms,
    topics::{NewDecision, Source},
    visible_json,
};
use dobby_core::{
    Result, Sensitive,
    ids::{ChannelId, DecisionId, MessageId},
    ports::discord::ChannelPlace,
    visibility::VisibleChannels,
};
use jiff::Timestamp;
use rusqlite::{
    Connection, Row, params,
    types::{FromSql, FromSqlError, FromSqlResult, ValueRef},
};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionStatus {
    Decided,
    Proposed,
    Unclear,
}

impl DecisionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decided => "decided",
            Self::Proposed => "proposed",
            Self::Unclear => "unclear",
        }
    }

    /// To put behind it in a list, unless it is simply decided.
    pub const fn note(self) -> &'static str {
        match self {
            Self::Decided => "",
            Self::Proposed => " (proposed)",
            Self::Unclear => " (unclear)",
        }
    }
}

impl FromSql for DecisionStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        [Self::Decided, Self::Proposed, Self::Unclear]
            .into_iter()
            .find(|status| status.as_str() == text)
            .ok_or(FromSqlError::InvalidType)
    }
}

/// One that came from messages. A meeting's decision without a channel is not found here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub id: DecisionId,
    pub place: ChannelPlace,
    pub subject: Sensitive,
    pub value: Sensitive,
    pub status: DecisionStatus,
    pub decided_at: Timestamp,
    /// A later decision took its place.
    pub is_replaced: bool,
    pub sources: Vec<MessageId>,
}

#[derive(Clone, Copy)]
pub struct Decisions<'a>(pub(crate) &'a Store);

// The view leaves out one whose successor can't be read, so it never looks current by mistake.
const COLUMNS: &str = "d.id, d.channel_id, d.parent_id, d.subject, d.value, d.status, d.decided_at,
    d.superseded_by IS NOT NULL,
    (SELECT group_concat(message_id) FROM decision_sources WHERE decision_id = d.id)";

fn decision(row: &Row<'_>) -> rusqlite::Result<Decision> {
    let sources: Option<String> = row.get(8)?;
    let sources = sources.unwrap_or_default();
    let mut sources: Vec<_> = sources
        .split(',')
        .filter_map(|id| id.parse().ok())
        .map(|id| MessageId::new(from_db(id)))
        .collect();
    sources.sort_unstable();
    Ok(Decision {
        id: DecisionId::new(row.get(0)?),
        place: place(row, 1)?,
        subject: row.get::<_, String>(3)?.into(),
        value: row.get::<_, String>(4)?.into(),
        status: row.get(5)?,
        decided_at: from_ms(row.get(6)?)?,
        is_replaced: row.get(7)?,
        sources,
    })
}

impl Decisions<'_> {
    /// Decided after `since`, the latest first.
    pub async fn since(
        self,
        visible: &VisibleChannels,
        since: Timestamp,
        limit: u32,
    ) -> Result<Vec<Decision>> {
        let visible = visible_json(visible);
        self.0
            .read("reading decisions", move |db| {
                db.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM readable_decisions AS d
                     WHERE d.decided_at >= ?2
                         AND d.channel_id IN (SELECT value FROM json_each(?1))
                     ORDER BY d.decided_at DESC, d.id DESC LIMIT ?3"
                ))?
                .query_map(params![visible, to_ms(since), limit], decision)?
                .collect()
            })
            .await
    }

    /// Where something was decided in that time that nothing replaced, start included and end not. For
    /// asking Discord who can see it, before [`made`](Self::made).
    pub async fn places_made(self, time: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        self.0
            .read("listing the places of decisions", move |db| {
                db.prepare_cached(
                    "SELECT DISTINCT channel_id, parent_id FROM readable_decisions
                     WHERE decided_at >= ?1 AND decided_at < ?2 AND superseded_by IS NULL
                         AND channel_id IS NOT NULL ORDER BY channel_id",
                )?
                .query_map([to_ms(time.start), to_ms(time.end)], |row| place(row, 0))?
                .collect()
            })
            .await
    }

    /// What was decided there in that time and nothing replaced, the latest first.
    pub async fn made(
        self,
        visible: &VisibleChannels,
        time: Range<Timestamp>,
        limit: u32,
    ) -> Result<Vec<Decision>> {
        let visible = visible_json(visible);
        self.0
            .read("reading the decisions of a time", move |db| {
                db.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM readable_decisions AS d
                     WHERE d.decided_at >= ?2 AND d.decided_at < ?3 AND d.superseded_by IS NULL
                         AND d.channel_id IN (SELECT value FROM json_each(?1))
                     ORDER BY d.decided_at DESC, d.id DESC LIMIT ?4"
                ))?
                .query_map(params![visible, to_ms(time.start), to_ms(time.end), limit], decision)?
                .collect()
            })
            .await
    }

    /// The best matches first.
    pub async fn search(
        self,
        visible: &VisibleChannels,
        words: &SearchWords,
        limit: u32,
    ) -> Result<Vec<Decision>> {
        let (visible, words) = (visible_json(visible), words.clone());
        self.0
            .read("searching decisions", move |db| {
                db.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM decisions_fts
                         JOIN readable_decisions AS d ON d.id = decisions_fts.rowid
                     WHERE decisions_fts MATCH ?1
                         AND d.channel_id IN (SELECT value FROM json_each(?2))
                     ORDER BY decisions_fts.rank LIMIT ?3"
                ))?
                .query_map(params![words.expression(), visible, limit], decision)?
                .collect()
            })
            .await
    }

    /// Those of exactly this channel or thread that nothing replaced, the latest first. For finding
    /// what a new one replaces: across channels, that would show one channel in another.
    pub async fn open_in(self, channel: ChannelId, limit: u32) -> Result<Vec<Decision>> {
        self.0
            .read("reading open decisions", move |db| {
                db.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM readable_decisions AS d
                     WHERE d.channel_id = ?1 AND d.superseded_by IS NULL
                     ORDER BY d.decided_at DESC, d.id DESC LIMIT ?2"
                ))?
                .query_map(params![to_db(channel.get()), limit], decision)?
                .collect()
            })
            .await
    }

    /// Two decisions about the same thing, in one channel: the later one closes the earlier one,
    /// whichever was found first. Anything else is ignored.
    pub async fn same_matter(self, one: DecisionId, other: DecisionId) -> Result<()> {
        self.0
            .write("closing a decision", move |db| {
                db.execute(
                    "UPDATE decisions AS old SET superseded_by = new.id FROM decisions AS new
                     WHERE old.id IN (?1, ?2) AND new.id IN (?1, ?2)
                         AND old.channel_id = new.channel_id AND old.superseded_by IS NULL
                         AND (old.decided_at, old.id) < (new.decided_at, new.id)",
                    [one.get(), other.get()],
                )
                .map(drop)
            })
            .await
    }

    /// Which of these can still be read. For right before an answer is sent.
    pub async fn still_readable(
        self,
        visible: &VisibleChannels,
        decisions: Vec<DecisionId>,
    ) -> Result<Vec<DecisionId>> {
        let visible = visible_json(visible);
        let ids = serde_json::json!(decisions).to_string();
        self.0
            .read("checking decisions again", move |db| {
                db.prepare_cached(
                    "SELECT id FROM readable_decisions WHERE id IN (SELECT value FROM json_each(?1))
                         AND channel_id IN (SELECT value FROM json_each(?2))",
                )?
                .query_map([ids, visible], |row| Ok(DecisionId::new(row.get(0)?)))?
                .collect()
            })
            .await
    }
}

/// Whether a later decision replaced what exactly these messages said. If one more message says it, it
/// was said again.
///
/// It goes by message. If one message held two decisions and only one was replaced, a new summary of it
/// has neither: nothing here can tell them apart, and an outdated decision is worse than a missing one.
/// The summary's sentences keep the other.
pub(crate) fn was_replaced(db: &Connection, sources: &[Source]) -> rusqlite::Result<bool> {
    let mut find = db.prepare_cached(
        "SELECT 1 FROM replaced_sources WHERE message_id = ?1 AND content_hash = ?2",
    )?;
    for (message, hash, _) in sources {
        if !find.exists(params![to_db(message.get()), hash])? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Of a topic, in its channel.
pub(crate) fn insert(
    db: &Connection,
    topic: i64,
    decision: &NewDecision,
    sources: &[Source],
) -> rusqlite::Result<DecisionId> {
    let id = db
        .prepare_cached(
            "INSERT INTO decisions (channel_id, parent_id, subject, value, status, decided_at, topic_id)
             SELECT channel_id, parent_id, ?2, ?3, ?4, ?5, id FROM topics WHERE id = ?1",
        )?
        .insert(params![
            topic,
            decision.subject.expose(),
            decision.value.expose(),
            decision.status.as_str(),
            sources.iter().map(|(_, _, sent_at)| *sent_at).max(),
        ])?;
    let mut add =
        db.prepare_cached("INSERT OR IGNORE INTO decision_sources VALUES (?1, ?2, ?3)")?;
    for (message, hash, _) in sources {
        add.execute(params![id, to_db(message.get()), hash])?;
    }
    Ok(DecisionId::new(id))
}

#[cfg(test)]
mod tests;
