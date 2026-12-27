use dobby_core::{
    access::AccessLevel,
    action::{ActionState, ApprovalRule, NewAction, Parameters},
    ids::UserId,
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
