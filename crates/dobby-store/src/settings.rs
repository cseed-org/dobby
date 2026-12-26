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
        let key = setting.key;
        let text = serde_json::to_string(value)
            .map_err(|error| Error::internal("saving a setting").caused_by(error))?;
        self.0
            .write("saving a setting", move |db| {
                db.execute(
                    "INSERT INTO settings (key, value, updated_by, updated_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value,
                         updated_by = excluded.updated_by, updated_at = excluded.updated_at",
                    params![key, text, by.map(|id| to_db(id.get())), to_ms(now)],
                )?;
                audit::insert(db, now, by, "setting.change", key, "done")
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
}
