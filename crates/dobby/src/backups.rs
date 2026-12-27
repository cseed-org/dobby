//! `dobby backup`, and the folder where backups go that nobody named.
#![allow(clippy::print_stderr)]

use crate::{config::Config, lock, run::block_on};
use dobby_core::{Error, ErrorKind, Result};
use dobby_store::{Store, file_error};
use std::{
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
};

/// `docs/privacy.md` says so: old backups still hold what was forgotten since.
const KEPT: usize = 5;

pub fn run(config: &Config, file: Option<PathBuf>) -> Result<()> {
    let database = config.database();
    // Opening it would update it under the old program, which could then not read its own backup.
    if database.exists() && lock::is_running(&config.data_dir) && Store::is_older(&database)? {
        return Err(Error::new(ErrorKind::Conflict, "backing up an older database").told(
            "Dobby was updated, but the old version still runs. Start the new one first: \
             ./dobby start",
        ));
    }
    let writing = lock::writing_backup(&config.data_dir)?;
    let to_output = file.as_deref() == Some(Path::new("-"));
    let is_named = file.is_some();
    let file = match file {
        Some(file) if !to_output => file,
        _ => new_file(config)?,
    };
    let store = Store::open(&database)?;
    block_on(store.backup(&file))??;
    if to_output {
        let failed = |error| file_error("writing the backup", error);
        let copied = std::fs::File::open(&file).and_then(|mut backup| {
            let mut output = std::io::stdout().lock();
            std::io::copy(&mut backup, &mut output)?;
            output.flush()
        });
        std::fs::remove_file(&file).map_err(failed)?;
        copied.map_err(failed)?;
    } else {
        eprintln!("Saved {}", file.display());
    }
    drop(writing);
    if !is_named {
        remove_old(config, &[&file])?;
    }
    eprintln!(
        "It holds no messages, but summaries, decisions, tasks, the action log, and the exact\n\
         content of actions that wait or were done, such as posts. Keep it private."
    );
    Ok(())
}

fn folder(config: &Config) -> PathBuf {
    config.data_dir.join("backups")
}

/// Called after the time, or after the next second that no backup has: two can be made within one.
pub fn new_file(config: &Config) -> Result<PathBuf> {
    let folder = folder(config);
    std::fs::create_dir_all(&folder)
        .map_err(|error| file_error("creating the backups folder", error))?;
    let mut time = config.clock()?.now();
    loop {
        let file = folder.join(format!("dobby-{}.sqlite3", time.strftime("%Y%m%d-%H%M%S")));
        if !file.exists() {
            return Ok(file);
        }
        time += jiff::SignedDuration::from_secs(1);
    }
}

/// The time in the name of a file that [`new_file`] named. Others belong to whoever named them.
fn time(name: &str) -> Option<&str> {
    let time = name.strip_prefix("dobby-")?.strip_suffix(".sqlite3")?;
    let is_time = time.len() == 15
        && time
            .bytes()
            .enumerate()
            .all(|(index, byte)| if index == 8 { byte == b'-' } else { byte.is_ascii_digit() });
    is_time.then_some(time)
}

/// What is in the folder with this end of its name, the newest last.
pub fn names(config: &Config, end: &str) -> Vec<String> {
    let files = std::fs::read_dir(folder(config)).into_iter().flatten().flatten();
    let mut names: Vec<_> = files
        .filter_map(|file| file.file_name().into_string().ok())
        .filter(|name| name.ends_with(end))
        .collect();
    names.sort_by(|a, b| (time(a), a).cmp(&(time(b), b)));
    names
}

/// Keeps the newest ones, and those in `keep`: with a clock that went back, the one just made has the
/// oldest name. Half a backup, which Ctrl+C leaves, goes too.
pub fn remove_old(config: &Config, keep: &[&Path]) -> Result<()> {
    let mut old = names(config, ".sqlite3");
    old.retain(|name| time(name).is_some());
    old.truncate(old.len().saturating_sub(KEPT));
    let alone = lock::no_backup_is_written(&config.data_dir);
    if alone.is_some() {
        old.extend(names(config, ".sqlite3.part"));
    }
    let is_kept = |name: &str| keep.iter().any(|file| file.file_name() == Some(OsStr::new(name)));
    for name in old.iter().filter(|name| !is_kept(name)) {
        std::fs::remove_file(folder(config).join(name))
            .map_err(|error| Error::internal("removing an old backup").caused_by(error))?;
        eprintln!("Removed the old backup {name}");
    }
    Ok(())
}
