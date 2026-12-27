use super::*;
use crate::{
    Setting,
    testing::{at, store},
};
use dobby_core::ids::UserId;
use std::fs::{self, File};

const NAME: Setting<String> = Setting::new("name");

async fn named(name: &str) -> (Store, tempfile::TempDir) {
    let (store, folder) = store();
    store.settings().set(&NAME, &name.to_owned(), None, at(1)).await.unwrap();
    (store, folder)
}

#[tokio::test]
async fn a_backup_takes_the_place_of_the_database() {
    let (old, folder) = named("old").await;
    let backup = folder.path().join("backup.sqlite3");
    old.backup(&backup).await.unwrap();
    assert!(Store::check(&backup).unwrap().is_backup);
    let path = folder.path().join("dobby.sqlite3");
    old.settings().set(&NAME, &"newer".to_owned(), None, at(2)).await.unwrap();
    assert!(!Store::check(&path).unwrap().is_backup, "also while it is open");
    drop(old);
    // As a crash leaves it.
    fs::write(folder.path().join("dobby.sqlite3-wal"), "leftover").unwrap();

    let restore = Store::prepare_restore(&mut File::open(&backup).unwrap(), &path).unwrap();
    restore.finish(BTreeSet::new(), at(3)).await.unwrap();
    let restored = Store::open(&path).unwrap();
    assert_eq!(restored.settings().get(&NAME).await.unwrap().unwrap(), "old");
    assert!(backup.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn anything_but_a_whole_backup_changes_nothing() {
    let (store, folder) = named("kept").await;
    let path = folder.path().join("dobby.sqlite3");
    let backup = folder.path().join("backup.sqlite3");
    store.backup(&backup).await.unwrap();
    drop(store);
    let whole = fs::read(&backup).unwrap();
    let newer = folder.path().join("newer.sqlite3");
    fs::write(&newer, &whole).unwrap();
    let db = Connection::open(&newer).unwrap();
    db.pragma_update(None, "user_version", migrations::newest() + 1).unwrap();
    drop(db);

    let live = fs::read(&path).unwrap();
    for bytes in [
        vec![],
        b"not a database".to_vec(),
        whole[..whole.len() / 2].to_vec(),
        live,
        fs::read(&newer).unwrap(),
    ] {
        let error = Store::prepare_restore(&mut &bytes[..], &path).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
    // Also when someone changes their mind.
    drop(Store::prepare_restore(&mut &whole[..], &path).unwrap());
    let left = std::fs::read_dir(folder.path()).unwrap();
    let left = left.filter(|entry| {
        entry.as_ref().unwrap().file_name().to_string_lossy().contains("restoring")
    });
    assert_eq!(left.count(), 0);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.settings().get(&NAME).await.unwrap().unwrap(), "kept");
}

#[tokio::test]
async fn a_channel_that_was_turned_off_since_comes_back_only_if_wanted() {
    for wanted in [true, false] {
        let (store, folder) = store();
        let (off, on) = (ChannelId::new(7), ChannelId::new(8));
        store.channels().remember([off, on].into(), UserId::new(1), at(1)).await.unwrap();
        let fill = store.write("filling the test database", |db| {
            db.execute_batch(
                "INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                     last_message_at, created_at)
                 VALUES (1, 7, 'a', 'zanzibar', 0, 1, 2), (2, 8, 'b', 'marigold', 0, 1, 2);",
            )
        });
        fill.await.unwrap();
        let backup = folder.path().join("backup.sqlite3");
        store.backup(&backup).await.unwrap();
        drop(store);
        let path = folder.path().join("dobby.sqlite3");
        let mut file = File::open(&backup).unwrap();
        let restore = Store::prepare_restore(&mut file, &path).unwrap();
        assert_eq!(restore.remembered().await.unwrap(), [off, on].into());
        let forget = if wanted { BTreeSet::new() } else { [off].into() };
        restore.finish(forget, at(2)).await.unwrap();

        let holds = |words: &[u8]| {
            let bytes = fs::read(&path).unwrap();
            bytes.windows(words.len()).any(|part| part == words)
        };
        assert!(holds(b"marigold"));
        assert_eq!(holds(b"zanzibar"), wanted);
        assert!(!folder.path().join("dobby.sqlite3-wal").exists());
        let store = Store::open(&path).unwrap();
        assert_eq!(store.channels().remembered().await.unwrap().contains_key(&off), wanted);
        store.finish_restore(at(3)).await.unwrap();
        assert!(!Store::check(&path).unwrap().is_backup, "it was still marked as a backup");
    }
}

/// Gives a little and then fails, like a pipe whose other end is gone.
struct Broken(bool);

impl Read for Broken {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if std::mem::replace(&mut self.0, true) {
            return Err(std::io::Error::other("synthetic"));
        }
        buffer.fill(1);
        Ok(buffer.len())
    }
}

#[tokio::test]
async fn a_backup_that_breaks_off_changes_nothing() {
    let (store, folder) = named("kept").await;
    let path = folder.path().join("dobby.sqlite3");
    let error = Store::prepare_restore(&mut Broken(false), &path).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Internal);
    assert!(!folder.path().join("dobby.sqlite3.restoring").exists());
    assert_eq!(store.settings().get(&NAME).await.unwrap().unwrap(), "kept");
}

#[tokio::test]
async fn an_older_database_is_known_without_changing_it() {
    let (store, folder) = named("kept").await;
    drop(store);
    let path = folder.path().join("dobby.sqlite3");
    assert!(!Store::is_older(&path).unwrap());
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "user_version", migrations::newest() - 1).unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    assert!(Store::is_older(&path).unwrap());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(Store::is_older(&folder.path().join("nowhere.sqlite3")).is_err());
}

#[test]
fn a_full_disk_is_named() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE a (b BLOB); PRAGMA max_page_count = 5;").unwrap();
    let full = db.execute("INSERT INTO a VALUES (zeroblob(1000000))", []).context(RESTORING);
    assert!(full.unwrap_err().user_text().contains("disk is full"));
    let full = failed(std::io::ErrorKind::StorageFull.into());
    assert!(full.user_text().contains("disk is full"));
    let other = failed(std::io::ErrorKind::PermissionDenied.into());
    assert!(!other.user_text().contains("disk is full"));
}

#[tokio::test]
async fn only_a_broken_file_counts_as_damaged() {
    let (store, folder) = named("kept").await;
    let path = folder.path().join("dobby.sqlite3");
    assert!(!Store::is_damaged(&path), "also while it is open");
    drop(store);
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "user_version", migrations::newest() + 1).unwrap();
    drop(db);
    let newer = Store::open(&path).err().unwrap();
    assert!(newer.user_text().contains("newer Dobby"));
    assert!(!Store::is_damaged(&path), "a newer Dobby can read it");
    assert!(!Store::is_damaged(&folder.path().join("nowhere")));
    fs::write(&path, "not a database ".repeat(500)).unwrap();
    assert!(Store::is_damaged(&path));
}
