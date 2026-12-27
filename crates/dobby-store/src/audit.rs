use crate::{Store, from_db, from_ms, to_db, to_ms};
use dobby_core::{Result, ids::UserId};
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
    /// A setting's old and new value, as JSON. Only of a setting declared with `Setting::logged`.
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Audit<'a>(pub(crate) &'a Store);

impl Audit<'_> {
    pub async fn record(
        self,
        at: Timestamp,
        actor: Option<UserId>,
        action: &'static str,
        subject: String,
        outcome: &'static str,
    ) -> Result<()> {
        self.0
            .write("writing the audit log", move |db| {
                insert(db, at, actor, action, &subject, outcome)
            })
            .await
    }

    /// Newest first.
    pub async fn latest(self, limit: u32) -> Result<Vec<AuditEntry>> {
        self.0
            .read("reading the audit log", move |db| {
                db.prepare_cached(
                    "SELECT at, actor_id, action, subject, outcome, before, after FROM audit_log
                     ORDER BY id DESC LIMIT ?1",
                )?
                .query_map([limit], |row| {
                    Ok(AuditEntry {
                        at: from_ms(row.get(0)?)?,
                        actor: row.get::<_, Option<i64>>(1)?.map(|id| UserId::new(from_db(id))),
                        action: row.get(2)?,
                        subject: row.get(3)?,
                        outcome: row.get(4)?,
                        before: row.get(5)?,
                        after: row.get(6)?,
                    })
                })?
                .collect()
            })
            .await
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
