use crate::{DbContext, Store, connection, migrations};
use dobby_core::{Error, ErrorKind, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const BACKING_UP: &str = "backing up the database";

impl Store {
    /// Copies the database to a new file while Dobby runs, without the messages people wrote and
    /// their search index. After a restore, Dobby reads recent messages from Discord again and
    /// checks its summaries against `deleted_messages`.
    pub async fn backup(&self, to: &Path) -> Result<()> {
        if to.exists() {
            return Err(Error::new(ErrorKind::Conflict, BACKING_UP)
                .told("That file already exists. Choose another name."));
        }
        // Written beside the target and renamed, so a file with the final name is always whole.
        let mut unfinished = to.as_os_str().to_owned();
        unfinished.push(".part");
        let (to, unfinished) = (to.to_owned(), PathBuf::from(unfinished));
        self.0.readers[0]
            .run(BACKING_UP, move |db| {
                let io = |error: std::io::Error| Error::internal(BACKING_UP).caused_by(error);
                let from = db.path().ok_or(Error::internal(BACKING_UP))?;
                let _ = std::fs::remove_file(&unfinished);
                connection::create_private(&unfinished)?;
                let mut target = Connection::open(&unfinished).context(BACKING_UP)?;
                migrations::apply(&mut target)?;
                fill(&mut target, from).context(BACKING_UP)?;
                drop(target);
                let file = std::fs::File::options().write(true).open(&unfinished).map_err(io)?;
                file.sync_all().map_err(io)?;
                std::fs::rename(&unfinished, &to).map_err(io)
            })
            .await
    }
}

/// Copies table by table, so messages are never written next to the backup, not even briefly.
fn fill(target: &mut Connection, from: &str) -> rusqlite::Result<()> {
    // Checked for the whole file at the end instead of row by row.
    target.pragma_update(None, "foreign_keys", false)?;
    target.execute("ATTACH DATABASE ?1 AS live", [from])?;
    // One transaction, so every table is from the same moment.
    let copy = target.transaction()?;
    let tables: Vec<String> = copy
        .prepare(
            "SELECT name FROM main.sqlite_schema
             WHERE type = 'table' AND name <> 'messages' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
                 AND name NOT LIKE '%\\_fts%' ESCAPE '\\'",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for table in tables {
        // Both files have the same migrations, so the columns match. Triggers fill the index of
        // summaries.
        copy.execute(&format!("INSERT INTO main.\"{table}\" SELECT * FROM live.\"{table}\""), [])?;
    }
    if copy.prepare("PRAGMA main.foreign_key_check")?.exists([])? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    copy.commit()?;
    target.execute("DETACH DATABASE live", [])?;
    let check: String = target.pragma_query_value(None, "quick_check", |row| row.get(0))?;
    if check == "ok" { Ok(()) } else { Err(rusqlite::Error::InvalidQuery) }
}

#[cfg(test)]
mod tests {
    use crate::{
        Setting, Store,
        testing::{at, store},
    };

    #[tokio::test]
    async fn a_backup_restores_everything_but_messages() {
        const NAME: Setting<String> = Setting::new("name");
        let (store, folder) = store();
        store.settings().set(&NAME, &"Dobby".to_owned(), None, at(1)).await.unwrap();
        store
            .write("filling the test database", |db| {
                db.execute_batch(
                    "INSERT INTO messages (id, channel_id, author_id, author_name, content,
                         content_hash, sent_at, expires_at)
                     VALUES (1, 2, 3, 'Synthetic', 'zanzibar', x'00', 0, 1);
                     INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                         last_message_at, created_at) VALUES (1, 2, 'Mixer', 'Moved.', 0, 1, 2);
                     INSERT INTO claims VALUES (1, 1, 'The mixer moved.');
                     INSERT INTO claim_sources VALUES (1, 1, x'00');
                     INSERT INTO deleted_messages VALUES (9, 2, 5);",
                )
            })
            .await
            .unwrap();

        let copy = folder.path().join("copy.sqlite3");
        store.backup(&copy).await.unwrap();
        assert!(store.backup(&copy).await.is_err(), "it never replaces a file");
        let names: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("copy"))
            .collect();
        assert_eq!(names, ["copy.sqlite3"]);
        let bytes = std::fs::read(&copy).unwrap();
        for word in ["zanzibar", "Synthetic"] {
            assert!(!bytes.windows(word.len()).any(|part| part == word.as_bytes()), "{word}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let restored = Store::open(&copy).unwrap();
        assert_eq!(restored.settings().get(&NAME).await.unwrap().unwrap(), "Dobby");
        let counts: [i64; 5] = restored
            .read("counting", |db| {
                let count = |sql: &str| db.query_row(sql, [], |row| row.get(0));
                Ok([
                    count("SELECT count(*) FROM messages")?,
                    count("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'zanzibar'")?,
                    count("SELECT count(*) FROM claim_sources")?,
                    count("SELECT count(*) FROM deleted_messages")?,
                    count("SELECT count(*) FROM topics_fts WHERE topics_fts MATCH 'mixer'")?,
                ])
            })
            .await
            .unwrap();
        assert_eq!(counts, [0, 0, 1, 1, 1]);
    }
}
