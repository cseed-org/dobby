use dobby_core::{
    access::AccessLevel,
    action::{ActionState, ApprovalRule, NewAction, Parameters},
    ids::UserId,
    ports::connectors::Service,
};
use dobby_store::{Approval, Store};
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

#[tokio::test(flavor = "multi_thread")]
async fn an_action_cut_off_by_a_crash_is_unknown_after_the_start() {
    let mut dobby = dobby();
    let now = "2026-12-26T12:00:00Z".parse().unwrap();
    let asker = UserId::new(1);
    let store = Store::open(&dobby.database()).unwrap();
    let action = NewAction {
        requester: asker,
        tool: "post".into(),
        target: "instagram".into(),
        parameters: Parameters::new(&serde_json::json!({})),
        approval: ApprovalRule::Requester,
        files: 0,
        expires_at: "2026-12-27T12:00:00Z".parse().unwrap(),
    };
    let card = store.actions().propose(action, now).await.unwrap();
    let level = AccessLevel::Officer;
    let approval = store.actions().approve(card.id, card.nonce, asker, level, now).await.unwrap();
    assert!(matches!(approval, Approval::Claimed(_)));
    drop(store);

    dobby.start();
    let store = Store::open(&dobby.database()).unwrap();
    let state = store.actions().get(card.id).await.unwrap().unwrap().state;
    assert_eq!(state, ActionState::Unknown);
    assert!(dobby.stop().success());
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduled_work_runs_at_its_time_and_not_before() {
    let mut dobby = dobby();
    dobby.start();
    // The clean-up at 00:30 UTC forgets the calls of the hours before 01:00 the day before.
    dobby.set_time("2030-01-01T00:45:00Z");
    let store = Store::open(&dobby.database()).unwrap();
    let health = store.connector_health();
    let called = "2030-01-01T00:45:00Z".parse().unwrap();
    health.count(Service::Notion, true, called).await.unwrap();

    dobby.set_time("2030-01-02T00:29:59Z");
    assert_eq!(health.since(called).await.unwrap().len(), 1, "it is not time yet");
    dobby.set_time("2030-01-02T00:30:00Z");
    assert!(health.since(called).await.unwrap().is_empty());

    // The next day too, also when Dobby was off at that time.
    let called = "2030-01-02T00:50:00Z".parse().unwrap();
    health.count(Service::Notion, true, called).await.unwrap();
    assert!(dobby.stop().success(), "{}", dobby.log());
    dobby.set_time("2030-01-03T09:00:00Z");
    assert_eq!(health.since(called).await.unwrap().len(), 1, "nothing runs");
    dobby.start();
    assert!(health.since(called).await.unwrap().is_empty());
}

#[test]
fn setup_and_doctor_start_when_the_settings_are_broken() {
    let dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), "no_such_setting = 1");
    let doctor = dobby.command(&["doctor"]);
    assert!(!doctor.status.success());
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("line 3 of the settings file"));
    let setup = dobby.command(&["setup"]);
    assert!(String::from_utf8_lossy(&setup.stderr).contains("not built yet"));
}

#[test]
fn setup_says_it_is_not_built() {
    let output = dobby().command(&["setup"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not built yet"));
}
