//! Summaries, their claims and sources. Read them through `readable_topics`.

use crate::{
    DbContext, DecisionStatus, Fingerprint, Quiet, SearchWords, Store, decisions, from_db, from_ms,
    ids_json, messages::place, to_db, to_ms, visible_json,
};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::{ChannelId, DecisionId, MessageId, TopicId},
    ports::discord::ChannelPlace,
    visibility::VisibleChannels,
};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::BTreeMap;

/// A conversation, as summarized from the messages given with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTopic {
    pub title: Sensitive,
    /// At least one.
    pub claims: Vec<NewClaim>,
    pub decisions: Vec<NewDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewClaim {
    pub text: Sensitive,
    /// At least one.
    pub sources: Vec<MessageId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDecision {
    pub subject: Sensitive,
    pub value: Sensitive,
    pub status: DecisionStatus,
    /// At least one. The newest says when it was decided.
    pub sources: Vec<MessageId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    pub id: TopicId,
    pub place: ChannelPlace,
    pub title: Sensitive,
    pub claims: Vec<Claim>,
    pub last_message_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub text: Sensitive,
    pub sources: Vec<MessageId>,
}

#[derive(Clone, Copy)]
pub struct Topics<'a>(pub(crate) &'a Store);

const ADDING: &str = "storing a summary";

impl Topics<'_> {
    /// Stores what the model made of `read`: all messages it was given, as they were then. With no
    /// topics, notes that there was nothing worth keeping in them.
    ///
    /// Returns the new decisions, without those that a later one had replaced before, or `None` and stores nothing if a message was edited, deleted or
    /// summarized meanwhile, or the channel was turned off. Then what is left is summarized again.
    pub async fn add(
        self,
        place: Quiet,
        read: Vec<(MessageId, Fingerprint)>,
        topics: Vec<NewTopic>,
        now: Timestamp,
    ) -> Result<Option<Vec<DecisionId>>> {
        self.0
            .transact(ADDING, move |db| {
                let Some(read) = Read::check(db, place, &read).context(ADDING)? else {
                    return Ok(None);
                };
                if topics.is_empty() {
                    read.insert(db, "", "", now, true).context(ADDING)?;
                }
                read.note_rebuilt(db, now).context(ADDING)?;
                let mut decisions = Vec::new();
                for topic in &topics {
                    let claims: Vec<_> =
                        topic.claims.iter().map(|claim| claim.text.expose()).collect();
                    if claims.is_empty() {
                        return Err(Error::new(ErrorKind::InvalidInput, ADDING));
                    }
                    let id = read
                        .insert(db, topic.title.expose(), &claims.join(" "), now, false)
                        .context(ADDING)?;
                    for claim in &topic.claims {
                        let sources = read.sources(&claim.sources)?;
                        add_claim(db, id, claim.text.expose(), &sources).context(ADDING)?;
                    }
                    for decision in &topic.decisions {
                        let sources = read.sources(&decision.sources)?;
                        if decisions::was_replaced(db, &sources).context(ADDING)? {
                            continue;
                        }
                        let new = decisions::insert(db, id, decision, &sources).context(ADDING)?;
                        decisions.push(new);
                    }
                }
                Ok(Some(decisions))
            })
            .await
    }

    /// Conversations that went on after `since`, the latest first.
    pub async fn since(
        self,
        visible: &VisibleChannels,
        since: Timestamp,
        limit: u32,
    ) -> Result<Vec<Topic>> {
        let visible = visible_json(visible);
        self.0
            .read("reading summaries", move |db| {
                let topics = db
                    .prepare_cached(
                        "SELECT id, channel_id, parent_id, title, last_message_at FROM readable_topics
                         WHERE last_message_at >= ?2
                             AND channel_id IN (SELECT value FROM json_each(?1))
                         ORDER BY last_message_at DESC, id DESC LIMIT ?3",
                    )?
                    .query_map(params![visible, to_ms(since), limit], topic)?
                    .collect::<rusqlite::Result<_>>()?;
                with_claims(db, topics)
            })
            .await
    }

    /// The best matches first.
    pub async fn search(
        self,
        visible: &VisibleChannels,
        words: &SearchWords,
        limit: u32,
    ) -> Result<Vec<Topic>> {
        let (visible, words) = (visible_json(visible), words.clone());
        self.0
            .read("searching summaries", move |db| {
                let topics = db
                    .prepare_cached(
                        "SELECT t.id, t.channel_id, t.parent_id, t.title, t.last_message_at
                         FROM topics_fts JOIN readable_topics AS t ON t.id = topics_fts.rowid
                         WHERE topics_fts MATCH ?1
                             AND t.channel_id IN (SELECT value FROM json_each(?2))
                         ORDER BY topics_fts.rank LIMIT ?3",
                    )?
                    .query_map(params![words.expression(), visible, limit], topic)?
                    .collect::<rusqlite::Result<_>>()?;
                with_claims(db, topics)
            })
            .await
    }

    /// Which of these can still be read. For right before an answer is sent.
    pub async fn still_readable(
        self,
        visible: &VisibleChannels,
        topics: Vec<TopicId>,
    ) -> Result<Vec<TopicId>> {
        let visible = visible_json(visible);
        let ids = serde_json::json!(topics).to_string();
        self.0
            .read("checking summaries again", move |db| {
                db.prepare_cached(
                    "SELECT id FROM readable_topics WHERE id IN (SELECT value FROM json_each(?1))
                         AND channel_id IN (SELECT value FROM json_each(?2))",
                )?
                .query_map([ids, visible], |row| Ok(TopicId::new(row.get(0)?)))?
                .collect()
            })
            .await
    }
}

/// The messages a summary was made from, checked to be as the model saw them.
struct Read {
    place: ChannelPlace,
    messages: BTreeMap<MessageId, (Vec<u8>, i64)>,
}

/// A source: the message, its fingerprint and when it was sent.
pub(crate) type Source = (MessageId, Vec<u8>, i64);

impl Read {
    fn check(
        db: &Connection,
        Quiet { channel, enabled_at, .. }: Quiet,
        read: &[(MessageId, Fingerprint)],
    ) -> rusqlite::Result<Option<Self>> {
        let mut parent = None;
        let mut messages = BTreeMap::new();
        for (id, fingerprint) in read {
            let found: Option<(Option<i64>, i64)> = db
                .prepare_cached(
                    "SELECT parent_id, sent_at FROM readable_messages
                     WHERE id = ?1 AND channel_id = ?2 AND content_hash = ?3
                         AND id NOT IN (SELECT message_id FROM topic_messages)",
                )?
                .query_row(params![to_db(id.get()), to_db(channel.get()), fingerprint.0], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?;
            let Some((its_parent, sent_at)) = found else { return Ok(None) };
            parent = its_parent.map(|id| ChannelId::new(from_db(id)));
            messages.insert(*id, (fingerprint.0.clone(), sent_at));
        }
        let place = ChannelPlace { id: channel, parent };
        // Turned off and on again meanwhile, the messages can be back, but what was made of them was
        // to be forgotten.
        let same_memory = db
            .prepare_cached(
                "SELECT 1 FROM memory_channels WHERE channel_id = ?1 AND enabled_at = ?2",
            )?
            .exists(params![to_db(parent.unwrap_or(channel).get()), enabled_at])?;
        if !same_memory {
            return Ok(None);
        }
        Ok((!messages.is_empty()).then_some(Self { place, messages }))
    }

    /// If a summary of any of these was taken apart before, then all of them were summarized again now.
    fn note_rebuilt(&self, db: &Connection, now: Timestamp) -> rusqlite::Result<()> {
        let ids: Vec<MessageId> = self.messages.keys().copied().collect();
        db.prepare_cached(
            "UPDATE messages SET rebuilt_at = ?2 WHERE id IN (SELECT value FROM json_each(?1))
                 AND EXISTS (SELECT 1 FROM messages WHERE rebuilt_at IS NOT NULL
                     AND id IN (SELECT value FROM json_each(?1)))",
        )?
        .execute(params![ids_json(&ids), to_ms(now)])?;
        Ok(())
    }

    fn insert(
        &self,
        db: &Connection,
        title: &str,
        summary: &str,
        now: Timestamp,
        is_hidden: bool,
    ) -> rusqlite::Result<i64> {
        let times = || self.messages.values().map(|(_, sent_at)| *sent_at);
        let topic = db
            .prepare_cached(
                "INSERT INTO topics (channel_id, parent_id, title, summary, first_message_at,
                     last_message_at, created_at, hidden_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, iif(?8, ?7, NULL))",
            )?
            .insert(params![
                to_db(self.place.id.get()),
                self.place.parent.map(|id| to_db(id.get())),
                title,
                summary,
                times().min(),
                times().max(),
                to_ms(now),
                is_hidden,
            ])?;
        let mut add = db.prepare_cached("INSERT INTO topic_messages VALUES (?1, ?2, ?3)")?;
        for (id, (hash, _)) in &self.messages {
            add.execute(params![topic, to_db(id.get()), hash])?;
        }
        Ok(topic)
    }

    /// Refuses a source the model was not given, and a statement without any.
    fn sources(&self, ids: &[MessageId]) -> Result<Vec<Source>> {
        let source = |id: &MessageId| {
            self.messages.get(id).map(|(hash, sent_at)| (*id, hash.clone(), *sent_at))
        };
        let sources: Option<Vec<_>> = ids.iter().map(source).collect();
        sources
            .filter(|sources| !sources.is_empty())
            .ok_or(Error::new(ErrorKind::InvalidInput, "storing a summary: a source is missing"))
    }
}

fn add_claim(db: &Connection, topic: i64, text: &str, sources: &[Source]) -> rusqlite::Result<()> {
    let claim = db
        .prepare_cached("INSERT INTO claims (topic_id, text) VALUES (?1, ?2)")?
        .insert(params![topic, text])?;
    let mut add = db.prepare_cached("INSERT OR IGNORE INTO claim_sources VALUES (?1, ?2, ?3)")?;
    sources
        .iter()
        .try_for_each(|(id, hash, _)| add.execute(params![claim, to_db(id.get()), hash]).map(drop))
}

fn topic(row: &Row<'_>) -> rusqlite::Result<Topic> {
    Ok(Topic {
        id: TopicId::new(row.get(0)?),
        place: place(row, 1)?,
        title: row.get::<_, String>(3)?.into(),
        claims: vec![],
        last_message_at: from_ms(row.get(4)?)?,
    })
}

fn with_claims(db: &Connection, mut topics: Vec<Topic>) -> rusqlite::Result<Vec<Topic>> {
    let mut find = db.prepare_cached(
        "SELECT c.id, c.text, s.message_id FROM claims AS c
             JOIN claim_sources AS s ON s.claim_id = c.id
         WHERE c.topic_id = ?1 ORDER BY c.id, s.message_id",
    )?;
    for topic in &mut topics {
        let mut last = None;
        let mut rows = find.query([topic.id.get()])?;
        while let Some(row) = rows.next()? {
            let claim: i64 = row.get(0)?;
            if last.replace(claim) != Some(claim) {
                let text = row.get::<_, String>(1)?.into();
                topic.claims.push(Claim { text, sources: vec![] });
            }
            if let Some(claim) = topic.claims.last_mut() {
                claim.sources.push(MessageId::new(from_db(row.get(2)?)));
            }
        }
    }
    Ok(topics)
}

#[cfg(test)]
mod tests;
