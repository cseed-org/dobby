use crate::{Store, audit, to_db, to_ms};
use dobby_core::{Error, Result, ids::UserId};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::marker::PhantomData;

/// A setting's name and type. Declare each once, as a constant, next to the feature that owns it.
pub struct Setting<T> {
    pub key: &'static str,
    value: PhantomData<fn() -> T>,
}

impl<T> Setting<T> {
    pub const fn new(key: &'static str) -> Self {
        Self { key, value: PhantomData }
    }
}

/// A new value for one setting, or none. For [`Settings::apply`].
pub struct SettingChange {
    key: &'static str,
    value: Option<String>,
}

impl SettingChange {
    pub fn set<T: Serialize>(setting: &Setting<T>, value: &T) -> Result<Self> {
        let value = serde_json::to_string(value)
            .map_err(|error| Error::internal("saving a setting").caused_by(error))?;
        Ok(Self { key: setting.key, value: Some(value) })
    }

    /// Back to what holds when nobody chose anything.
    pub const fn clear<T>(setting: &Setting<T>) -> Self {
        Self { key: setting.key, value: None }
    }
}

#[derive(Clone, Copy)]
pub struct Settings<'a>(pub(crate) &'a Store);

impl Settings<'_> {
    pub async fn get<T: DeserializeOwned>(self, setting: &Setting<T>) -> Result<Option<T>> {
        let key = setting.key;
        let text = self
            .0
            .read("reading a setting", move |db| {
                db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                    row.get::<_, String>(0)
                })
                .optional()
            })
            .await?;
        text.map(|text| {
            serde_json::from_str(&text)
                .map_err(|error| Error::internal("reading a setting").caused_by(error))
        })
        .transpose()
    }

    /// Saves the value and records who changed which setting.
    pub async fn set<T: Serialize>(
        self,
        setting: &Setting<T>,
        value: &T,
        by: Option<UserId>,
        now: Timestamp,
    ) -> Result<()> {
        self.apply(vec![SettingChange::set(setting, value)?], by, now).await
    }

    /// Saves all of these or none, and records who changed which. What stays the same is not recorded.
    pub async fn apply(
        self,
        changes: Vec<SettingChange>,
        by: Option<UserId>,
        now: Timestamp,
    ) -> Result<()> {
        self.0
            .write("saving a setting", move |db| {
                for SettingChange { key, value } in changes {
                    let changed = match value {
                        Some(value) => db.execute(
                            "INSERT INTO settings (key, value, updated_by, updated_at)
                             VALUES (?1, ?2, ?3, ?4)
                             ON CONFLICT (key) DO UPDATE SET value = excluded.value,
                                 updated_by = excluded.updated_by, updated_at = excluded.updated_at
                             WHERE settings.value <> excluded.value",
                            params![key, value, by.map(|id| to_db(id.get())), to_ms(now)],
                        )?,
                        None => db.execute("DELETE FROM settings WHERE key = ?1", [key])?,
                    };
                    if changed > 0 {
                        audit::insert(db, now, by, "setting.change", key, "done")?;
                    }
                }
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, store};

    #[tokio::test]
    async fn a_setting_keeps_its_type_and_its_change_is_recorded() {
        const ZONE: Setting<String> = Setting::new("time_zone");
        let (store, _folder) = store();
        assert_eq!(store.settings().get(&ZONE).await.unwrap(), None);
        for zone in ["UTC", "America/Los_Angeles"] {
            let by = Some(UserId::new(u64::MAX));
            store.settings().set(&ZONE, &zone.to_owned(), by, at(5)).await.unwrap();
        }
        assert_eq!(store.settings().get(&ZONE).await.unwrap().unwrap(), "America/Los_Angeles");
        let log = store.audit().latest(10).await.unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].actor, Some(UserId::new(u64::MAX)));
        assert_eq!(log[0].subject, "time_zone");

        const WRONG: Setting<u32> = Setting::new("time_zone");
        let error = store.settings().get(&WRONG).await.unwrap_err();
        assert!(!error.to_string().contains("Los_Angeles"));
    }
    #[tokio::test]
    async fn changes_are_saved_together_and_only_real_ones_are_recorded() {
        const FIRST: Setting<String> = Setting::new("first");
        const SECOND: Setting<bool> = Setting::new("second");
        let (store, _folder) = store();
        let set = |on: bool| {
            vec![
                SettingChange::set(&FIRST, &"same".to_owned()).unwrap(),
                SettingChange::set(&SECOND, &on).unwrap(),
            ]
        };
        store.settings().apply(set(false), None, at(1)).await.unwrap();
        store.settings().apply(set(true), None, at(2)).await.unwrap();
        for _ in 0..2 {
            let clear = vec![SettingChange::clear(&FIRST)];
            store.settings().apply(clear, None, at(3)).await.unwrap();
        }
        assert_eq!(store.settings().get(&FIRST).await.unwrap(), None);
        assert_eq!(store.settings().get(&SECOND).await.unwrap(), Some(true));
        let log = store.audit().latest(10).await.unwrap();
        let log: Vec<_> = log.iter().map(|entry| &*entry.subject).collect();
        assert_eq!(log, ["first", "second", "second", "first"]);
    }
}
