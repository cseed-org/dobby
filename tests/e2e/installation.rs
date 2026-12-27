//! What an admin runs: setup, doctor, backup and restore.

use dobby_app::app::TIME_ZONE;
use dobby_core::ids::{ChannelId, UserId};
use dobby_store::{Fingerprint, NewJob, Store};
use dobby_testkit::{DobbyProcess, TestApp};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn dobby(settings: &str) -> DobbyProcess {
    DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), settings)
}

/// Runs a command that reads its input.
fn feed(dobby: &DobbyProcess, arguments: &[&str], input: &[u8]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dobby"));
    command.env_clear().arg("--config").arg(dobby.folder().join("dobby.toml")).args(arguments);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&[&*output.stdout, &*output.stderr].concat()).into_owned()
}

/// Changes the database while nothing runs on it.
fn with_store<T>(dobby: &DobbyProcess, work: impl AsyncFnOnce(&Store) -> T) -> T {
    let store = Store::open(&dobby.database()).unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(work(&store))
}

fn zone(dobby: &DobbyProcess) -> Option<String> {
    with_store(dobby, async |store| store.settings().get(&TIME_ZONE).await.unwrap())
}

fn set_zone(dobby: &DobbyProcess, name: &str) {
    let now = "2026-12-26T12:00:00Z".parse().unwrap();
    with_store(dobby, async |store| {
        store.settings().set(&TIME_ZONE, &name.to_owned(), None, now).await.unwrap();
    });
}

#[test]
fn setup_saves_an_address_and_goes_on_after_an_interruption() {
    let dobby = dobby("");
    let output = feed(&dobby, &["setup", "page"], b"dobby.example.org\n");
    assert!(output.status.success(), "{}", said(&output));
    let settings = std::fs::read_to_string(dobby.folder().join("dobby.toml")).unwrap();
    assert!(settings.contains("https://dobby.example.org"));
    let output = feed(&dobby, &["setup"], b"");
    assert!(!output.status.success());
    assert!(said(&output).contains("someone at the keyboard"));
}

#[test]
fn doctor_works_when_the_settings_are_broken_and_does_one_check_alone() {
    let broken = dobby("no_such_setting = 1").command(&["doctor"]);
    assert!(!broken.status.success());
    assert!(said(&broken).contains("line 3 of the settings file"));

    let dobby = dobby("");
    let one = dobby.command(&["doctor", "database"]);
    assert!(one.status.success(), "{}", said(&one));
    assert_eq!(said(&one).lines().count(), 1);
    let all = dobby.command(&["doctor"]);
    assert!(!all.status.success(), "nothing is set up yet");
    assert_eq!(said(&all).lines().count(), 13);
    let list = dobby.command(&["doctor", "--list"]);
    assert_eq!(said(&list).lines().count(), 13);
}

#[test]
fn doctor_sees_that_dobby_runs_with_the_settings_from_before() {
    let mut dobby = dobby("");
    dobby.start();
    let running = || dobby.command(&["doctor", "running"]);
    assert!(running().status.success(), "{}", said(&running()));
    let output = feed(&dobby, &["setup", "page"], b"dobby.example.org\n");
    assert!(said(&output).contains("docker compose restart"), "{}", said(&output));
    let found = running();
    assert!(!found.status.success());
    assert!(said(&found).contains("docker compose restart"), "{}", said(&found));
    assert!(dobby.stop().success());
}

#[test]
fn a_restore_brings_the_backup_back_and_keeps_what_was_there() {
    let mut dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    dobby.start();
    assert!(dobby.command(&["backup"]).status.success());
    let name = "dobby-20261226-120000.sqlite3";
    let refused = dobby.command(&["restore", name]);
    assert!(!refused.status.success() && said(&refused).contains("docker compose stop"));
    assert!(dobby.stop().success());

    set_zone(&dobby, "Asia/Tokyo");
    dobby.set_time("2026-12-26T13:00:00Z");
    let restored = dobby.command(&["restore", name]);
    assert!(restored.status.success(), "{}", said(&restored));
    assert_eq!(zone(&dobby).as_deref(), Some("Europe/Vienna"));

    // What was there is a backup now, and goes the way over another computer.
    let saved = std::fs::read(dobby.folder().join("backups/dobby-20261226-130000.sqlite3"));
    let restored = feed(&dobby, &["restore", "--discard-current", "-"], &saved.unwrap());
    assert!(restored.status.success(), "{}", said(&restored));
    assert_eq!(zone(&dobby).as_deref(), Some("Asia/Tokyo"));

    let refused = feed(&dobby, &["restore", "--discard-current", "-"], b"not a backup");
    assert!(!refused.status.success());
    assert_eq!(zone(&dobby).as_deref(), Some("Asia/Tokyo"));
    dobby.start();
    assert!(dobby.stop().success());
}

#[test]
fn a_channel_that_was_turned_off_needs_a_decision_before_it_comes_back() {
    let dobby = dobby("");
    let (channel, admin) = (ChannelId::new(7), UserId::new(1));
    let now = "2026-12-26T12:00:00Z".parse().unwrap();
    let remembered = || {
        with_store(&dobby, async |store| {
            store.channels().remembered().await.unwrap().contains_key(&channel)
        })
    };
    with_store(&dobby, async |store| {
        store.channels().remember([channel].into(), admin, now).await.unwrap();
    });
    let backup = dobby.command(&["backup", "-"]).stdout;
    with_store(&dobby, async |store| {
        store.channels().forget([channel].into(), Some(admin), now).await.unwrap();
    });

    let asked = feed(&dobby, &["restore", "-"], &backup);
    assert!(!asked.status.success());
    assert!(said(&asked).contains("ID 7") && said(&asked).contains("--channels"));
    assert!(!remembered(), "nothing was changed");
    let forgotten =
        feed(&dobby, &["restore", "--discard-current", "--channels", "forget", "-"], &backup);
    assert!(forgotten.status.success(), "{}", said(&forgotten));
    assert!(!remembered());
    let back =
        feed(&dobby, &["restore", "--discard-current", "--channels", "remember", "-"], &backup);
    assert!(back.status.success(), "{}", said(&back));
    assert!(remembered());
}

#[test]
fn a_backup_can_go_to_the_output_and_leaves_no_copy() {
    let dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    let output = dobby.command(&["backup", "-"]);
    assert!(output.status.success());
    assert!(output.stdout.starts_with(b"SQLite format 3\0"), "nothing else is in it");
    assert_eq!(std::fs::read_dir(dobby.folder().join("backups")).unwrap().count(), 0);
    let restored = feed(&dobby, &["restore", "-"], &output.stdout);
    assert!(restored.status.success(), "{}", said(&restored));
    assert_eq!(zone(&dobby).as_deref(), Some("Europe/Vienna"));
}

#[test]
fn the_first_start_after_a_restore_skips_what_may_have_run() {
    let mut dobby = dobby("");
    let due = "2026-12-26T12:30:00Z".parse().unwrap();
    with_store(&dobby, async |store| {
        for (key, max_attempts) in [("once", 1), ("often", 3)] {
            let payload = serde_json::Value::Null;
            let (key, name) = (key.to_owned(), "no_longer_there");
            let job = NewJob { name, key, occurrence: due, run_at: due, payload, max_attempts };
            store.jobs().add(job).await.unwrap();
        }
    });
    assert!(dobby.command(&["backup"]).status.success());
    dobby.set_time("2026-12-26T13:00:00Z");
    let restored = dobby.command(&["restore", "dobby-20261226-120000.sqlite3"]);
    assert!(restored.status.success(), "{}", said(&restored));

    dobby.start();
    assert!(dobby.stop().success());
    let log = dobby.log();
    assert!(
        log.contains("jobs that may have run were skipped") && log.contains("skipped=1"),
        "{log}"
    );
    // A job that no feature has any more fails when it runs, so only the other one tried.
    assert_eq!(log.matches("ran a job").count(), 1, "{log}");
    dobby.start();
    assert!(dobby.stop().success());
    assert_eq!(dobby.log().matches("this is a restored backup").count(), 1, "only once");
}

#[test]
fn a_second_dobby_on_the_same_data_does_not_start() {
    let mut dobby = dobby("");
    dobby.start();
    let second = dobby.command(&["run"]);
    assert!(!second.status.success());
    assert!(said(&second).contains("is running on this data folder"), "{}", said(&second));
    assert!(dobby.command(&["health", "ready"]).status.success());
    dobby.kill();
    dobby.start();
}

#[test]
fn a_running_dobby_removes_deleted_words_from_its_files() {
    let mut dobby = dobby("");
    with_store(&dobby, async |store| store.leave_deleted_words().await.unwrap());
    let is_left = |dobby: &DobbyProcess| {
        ["dobby.sqlite3", "dobby.sqlite3-wal"].iter().any(|file| {
            let bytes = std::fs::read(dobby.folder().join(file)).unwrap_or_default();
            bytes.windows(6).any(|part| part == b"quokka")
        })
    };
    assert!(is_left(&dobby), "or this test shows nothing");
    dobby.start();
    let started = std::time::Instant::now();
    while is_left(&dobby) {
        assert!(started.elapsed().as_secs() < 20, "{}", dobby.log());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn the_last_five_backups_are_kept_and_named_when_one_is_not_found() {
    let mut dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    let folder = dobby.folder().join("backups");
    let mut backup = |hour: u32| {
        dobby.set_time(&format!("2026-12-26T{hour}:00:00Z"));
        assert!(dobby.command(&["backup"]).status.success());
    };
    backup(10);
    std::fs::write(folder.join("mine.sqlite3"), "named by a person").unwrap();
    let half = folder.join("dobby-20261226-103000.sqlite3.part");
    std::fs::write(&half, "stopped halfway").unwrap();
    (11..=15).for_each(backup);
    let missing = dobby.command(&["restore", "dobby-20261226-100000.sqlite3"]);
    assert!(!missing.status.success());
    let said = said(&missing);
    for name in ["mine", "dobby-20261226-110000", "dobby-20261226-150000"] {
        assert!(said.contains(name), "{said}");
    }
    assert!(folder.join("mine.sqlite3").exists() && !half.exists());
    assert!(!folder.join("dobby-20261226-100000.sqlite3").exists());

    // The one that is restored stays, so that it can be done again.
    dobby.set_time("2026-12-26T16:00:00Z");
    let oldest = "dobby-20261226-110000.sqlite3";
    assert!(dobby.command(&["restore", oldest]).status.success());
    assert!(folder.join(oldest).exists());
    assert!(folder.join("dobby-20261226-160000.sqlite3").exists());
}

#[test]
fn a_new_program_does_not_change_the_database_of_a_running_old_one() {
    let dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    // Where SQLite keeps the number of the schema.
    let set_version = |version: [u8; 4]| {
        let mut bytes = std::fs::read(dobby.database()).unwrap();
        let old = [bytes[60], bytes[61], bytes[62], bytes[63]];
        bytes[60..64].copy_from_slice(&version);
        std::fs::write(dobby.database(), bytes).unwrap();
        old
    };
    let newest = set_version([0, 0, 0, 1]);
    let lock = std::fs::File::create(dobby.folder().join("dobby.lock")).unwrap();
    lock.try_lock().unwrap();
    let refused = dobby.command(&["backup"]);
    assert!(!refused.status.success());
    assert!(said(&refused).contains("docker compose up -d"), "{}", said(&refused));
    assert_eq!(set_version(newest), [0, 0, 0, 1], "it was left alone");
    assert!(dobby.command(&["backup"]).status.success(), "with the same version it works");
}

#[test]
fn a_restore_that_was_stopped_leaves_nothing_after_the_next_start() {
    let mut dobby = dobby("");
    let left = ["dobby.sqlite3.restoring", "dobby.sqlite3.restoring-wal"];
    for name in left {
        std::fs::write(dobby.folder().join(name), "summaries").unwrap();
    }
    dobby.start();
    assert!(left.iter().all(|name| !dobby.folder().join(name).exists()));
    assert!(dobby.stop().success());
}

#[test]
fn with_a_clock_that_went_back_the_new_backup_stays() {
    let mut dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    let folder = dobby.folder().join("backups");
    let backup = dobby.command(&["backup", "-"]).stdout;
    let later = |day: u32| format!("dobby-2027010{day}-120000.sqlite3");
    for day in 1..=5 {
        std::fs::write(folder.join(later(day)), &backup).unwrap();
    }
    assert!(dobby.command(&["backup"]).status.success());
    assert!(folder.join("dobby-20261226-120000.sqlite3").exists());

    // The same for the copy of what was there before a restore.
    dobby.set_time("2026-12-26T13:00:00Z");
    let restored = dobby.command(&["restore", &later(1)]);
    assert!(restored.status.success(), "{}", said(&restored));
    assert!(folder.join("dobby-20261226-130000.sqlite3").exists());
    assert!((1..=5).all(|day| folder.join(later(day)).exists()));
}

#[test]
fn a_backup_that_another_command_is_writing_is_left_alone() {
    let mut dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    let folder = dobby.folder().join("backups");
    std::fs::create_dir_all(&folder).unwrap();
    let half = folder.join("dobby-20261226-110000.sqlite3.part");
    std::fs::write(&half, "half of it").unwrap();
    let writing = std::fs::File::create(dobby.folder().join("backup.lock")).unwrap();
    writing.lock_shared().unwrap();
    assert!(dobby.command(&["backup"]).status.success(), "two at once are fine");
    assert!(half.exists());
    drop(writing);
    dobby.set_time("2026-12-26T13:00:00Z");
    assert!(dobby.command(&["backup"]).status.success());
    assert!(!half.exists());
}

#[test]
fn restore_gives_up_the_current_data_only_when_it_is_damaged() {
    let dobby = dobby("");
    set_zone(&dobby, "Europe/Vienna");
    assert!(dobby.command(&["backup"]).status.success());
    let restore = ["restore", "dobby-20261226-120000.sqlite3"];
    let whole = std::fs::read(dobby.database()).unwrap();
    let mut newer = whole.clone();
    // Where SQLite keeps the number of the schema.
    newer[60..64].copy_from_slice(&[0, 0, 1, 0]);
    std::fs::write(dobby.database(), newer).unwrap();
    let refused = dobby.command(&restore);
    assert!(!refused.status.success());
    let text = said(&refused);
    assert!(text.contains("newer Dobby") && !text.contains("--discard-current"), "{text}");

    let damaged = "not a database ".repeat(500);
    std::fs::write(dobby.database(), &damaged).unwrap();
    let refused = dobby.command(&restore);
    assert!(!refused.status.success() && said(&refused).contains("--discard-current"));
    assert_eq!(std::fs::read(dobby.database()).unwrap(), damaged.as_bytes());
    let restored = dobby.command(&[restore[0], "--discard-current", restore[1]]);
    assert!(restored.status.success(), "{}", said(&restored));
    assert_eq!(zone(&dobby).as_deref(), Some("Europe/Vienna"));
}

#[test]
fn after_a_restore_summaries_wait_until_their_messages_were_compared() {
    let mut dobby = dobby("");
    let now = "2026-12-26T12:00:00Z".parse().unwrap();
    let unchecked = |dobby: &DobbyProcess| {
        with_store(dobby, async |store| store.messages().unchecked_places().await.unwrap().len())
    };
    with_store(&dobby, async |store| {
        let channel = TestApp::CHANNEL;
        store.channels().remember([channel].into(), UserId::new(1), now).await.unwrap();
        let message = TestApp::posted(1, "made up");
        let source = (message.at.message, Fingerprint::of(&message));
        store.messages().save(vec![message], now).await.unwrap();
        store.add_summary_from(channel, vec![source]).await.unwrap();
    });
    assert!(dobby.command(&["backup"]).status.success());
    dobby.set_time("2026-12-26T13:00:00Z");
    let restored = dobby.command(&["restore", "dobby-20261226-120000.sqlite3"]);
    assert!(restored.status.success(), "{}", said(&restored));
    assert_eq!(unchecked(&dobby), 0, "or this test shows nothing");
    dobby.start();
    assert!(dobby.stop().success());
    // What people deleted since the backup would show again without this.
    assert_eq!(unchecked(&dobby), 1);
}
