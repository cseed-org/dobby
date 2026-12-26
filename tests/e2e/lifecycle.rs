use dobby_testkit::DobbyProcess;

fn dobby() -> DobbyProcess {
    DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), "")
}

#[test]
fn it_starts_survives_a_crash_and_stops_cleanly() {
    let mut dobby = dobby();
    assert!(!dobby.command(&["health", "live"]).status.success(), "nothing runs yet");
    dobby.start();
    assert!(dobby.command(&["health", "live"]).status.success());
    dobby.kill();
    dobby.start();
    assert!(dobby.stop().success(), "{}", dobby.log());
    assert!(!dobby.command(&["health", "ready"]).status.success());
}

#[test]
fn a_backup_works_while_it_runs_and_follows_the_simulated_clock() {
    let mut dobby = dobby();
    dobby.start();
    dobby.set_time("2030-01-02T03:04:05Z");
    let output = dobby.command(&["backup"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(dobby.folder().join("backups/dobby-20300102-030405.sqlite3").is_file());
    let again = dobby.command(&["backup"]);
    assert!(!again.status.success(), "it never replaces a file");
    assert!(dobby.log().contains("time is simulated"), "it warns");
}

#[test]
fn setup_says_it_is_not_built() {
    let output = dobby().command(&["setup"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not built yet"));
}
