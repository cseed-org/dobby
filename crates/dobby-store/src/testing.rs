use crate::Store;
use jiff::Timestamp;

/// A store on a real file. Keep the folder: dropping it deletes the file.
pub(crate) fn store() -> (Store, tempfile::TempDir) {
    let folder = tempfile::tempdir().unwrap();
    (Store::open(&folder.path().join("dobby.sqlite3")).unwrap(), folder)
}

pub(crate) fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap()
}
