use crate::{Store, from_db, from_ms, to_db, to_ms};
use dobby_core::{
    Result,
    action::KnownTool,
    ids::{ActionId, RecordingId, UserId},
};
use jiff::Timestamp;
use rusqlite::{Connection, params};

/// Metadata only: never put message text, names or parameters in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub at: Timestamp,
    /// `None` when Dobby acted by itself.
    pub actor: Option<UserId>,
    /// For example `setting.change`.
    pub action: String,
    /// The kind and ID of the thing, for example `event:42`.
    pub subject: String,
    pub outcome: String,
    /// Of an action, its [`KnownTool`]'s name.
    pub tool: Option<String>,
    /// A setting's old and new value, as JSON. Only of a setting declared with `Setting::logged`.
    pub before: Option<String>,
    pub after: Option<String>,
}

/// Which entries to read. Whatever is `None` leaves nothing out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuditFilter {
    /// The first part of the step's name, for example `task` of `task.add`.
    pub area: Option<&'static str>,
    pub tool: Option<&'static KnownTool>,
    pub outcome: Option<&'static str>,
    /// Only entries before this place, from [`AuditPage::older`].
    pub before: Option<i64>,
}

#[derive(Debug)]
pub struct AuditPage {
    /// Newest first.
    pub entries: Vec<AuditEntry>,
    /// Where the next page starts, if there is one.
    pub older: Option<i64>,
}

#[derive(Clone, Copy)]
pub struct Audit<'a>(pub(crate) &'a Store);

impl Audit<'_> {
    /// Newest first.
    pub async fn latest(self, limit: u32) -> Result<Vec<AuditEntry>> {
        Ok(self.page(AuditFilter::default(), limit).await?.entries)
    }

    /// At most `limit` entries, newest first.
    pub async fn page(self, filter: AuditFilter, limit: u32) -> Result<AuditPage> {
        let AuditFilter { area, tool, outcome, before } = filter;
        let tool = tool.map(|tool| tool.name);
        let steps = area.map(|area| format!("{area}.*"));
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        // One more tells whether there is an older page.
        let read = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let mut found: Vec<(i64, AuditEntry)> = self
            .0
            .read("reading the audit log", move |db| {
                db.prepare_cached(
                    "SELECT at, actor_id, action, subject, outcome, before, after, tool, id
                     FROM audit_log
                     WHERE (?1 IS NULL OR id < ?1)
                       AND (?2 IS NULL OR action GLOB ?2)
                       AND (?3 IS NULL OR tool = ?3)
                       AND (?4 IS NULL OR outcome = ?4)
                     ORDER BY id DESC LIMIT ?5",
                )?
                .query_map(params![before, steps, tool, outcome, read], |row| {
                    let entry = AuditEntry {
                        at: from_ms(row.get(0)?)?,
                        actor: row.get::<_, Option<i64>>(1)?.map(|id| UserId::new(from_db(id))),
                        action: row.get(2)?,
                        subject: row.get(3)?,
                        outcome: row.get(4)?,
                        before: row.get(5)?,
                        after: row.get(6)?,
                        tool: row.get(7)?,
                    };
                    Ok((row.get(8)?, entry))
                })?
                .collect()
            })
            .await?;
        let has_older = found.len() > limit;
        found.truncate(limit);
        let older = found.last().filter(|_| has_older).map(|(id, _)| *id);
        Ok(AuditPage { entries: found.into_iter().map(|(_, entry)| entry).collect(), older })
    }
}

/// For writes that record themselves in their own transaction. Every text is part of the program and what
/// it is about is a number, so that nothing people wrote fits in.
pub(crate) fn insert(
    db: &Connection,
    at: Timestamp,
    actor: Option<UserId>,
    action: &'static str,
    (kind, id): (&'static str, i64),
    outcome: &'static str,
) -> rusqlite::Result<()> {
    let subject = format!("{kind}:{}", id.cast_unsigned());
    db.prepare_cached(
        "INSERT INTO audit_log (at, actor_id, action, subject, outcome) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![to_ms(at), actor.map(|id| to_db(id.get())), action, subject, outcome])?;
    Ok(())
}

/// A step of a recording, with the dashboard's ID of its meeting. Whatever isn't such an ID is left out.
pub(crate) fn insert_recording(
    db: &Connection,
    at: Timestamp,
    actor: Option<UserId>,
    step: &'static str,
    (id, meeting): (RecordingId, &str),
) -> rusqlite::Result<()> {
    let is_id = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let meeting = if meeting.len() <= 64 && meeting.bytes().all(is_id) { meeting } else { "" };
    db.prepare_cached(
        "INSERT INTO audit_log (at, actor_id, action, subject, outcome) VALUES (?1, ?2, ?3, ?4, 'done')",
    )?
    .execute(params![
        to_ms(at),
        actor.map(|id| to_db(id.get())),
        step,
        format!("recording:{id}:{meeting}")
    ])?;
    Ok(())
}

/// A step of an action, with its tool: one of the program's own, never the name as it was stored.
pub(crate) fn insert_action(
    db: &Connection,
    at: Timestamp,
    actor: Option<UserId>,
    step: &'static str,
    (id, tool): (ActionId, Option<&'static KnownTool>),
    outcome: &'static str,
) -> rusqlite::Result<()> {
    db.prepare_cached(
        "INSERT INTO audit_log (at, actor_id, action, subject, outcome, tool)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        to_ms(at),
        actor.map(|id| to_db(id.get())),
        step,
        format!("action:{id}"),
        outcome,
        tool.map(|tool| tool.name),
    ])?;
    Ok(())
}

/// A changed setting, with its old and new value if they may be kept.
pub(crate) fn insert_setting(
    db: &Connection,
    at: Timestamp,
    actor: Option<UserId>,
    key: &'static str,
    (before, after): (Option<&str>, Option<&str>),
) -> rusqlite::Result<()> {
    db.prepare_cached(
        "INSERT INTO audit_log (at, actor_id, action, subject, outcome, before, after)
         VALUES (?1, ?2, 'setting.change', ?3, 'done', ?4, ?5)",
    )?
    .execute(params![to_ms(at), actor.map(|id| to_db(id.get())), key, before, after])?;
    Ok(())
}

#[cfg(test)]
mod tests;
