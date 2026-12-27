use super::*;
use crate::testing::{at, store};
use serde_json::json;

const ASKER: UserId = UserId::new(1);
const OFFICER: UserId = UserId::new(2);

fn action(approval: ApprovalRule) -> NewAction {
    NewAction {
        requester: ASKER,
        tool: "post".into(),
        target: "instagram".into(),
        parameters: Parameters::new(&json!({"caption": "synthetic"})),
        approval,
        files: 0,
        expires_at: at(100),
    }
}

async fn approve(store: &Store, card: &ProposedAction, who: UserId, now: i64) -> Result<Approval> {
    let level = AccessLevel::Officer;
    store.actions().approve(card.id, card.nonce.clone(), who, level, at(now)).await
}

#[tokio::test]
async fn pressing_approve_twice_runs_it_once() {
    let (store, _folder) = store();
    let card = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    let (first, second) =
        tokio::join!(approve(&store, &card, ASKER, 2), approve(&store, &card, ASKER, 2));
    let claims: Vec<_> = [first, second].into_iter().filter_map(Result::ok).collect();
    assert_eq!(claims.len(), 1);
    let Some(Approval::Claimed(claimed)) = claims.into_iter().next() else { panic!() };
    assert_eq!(claimed.action().parameters.as_json(), r#"{"caption":"synthetic"}"#);
    assert_eq!(claimed.action().state, ActionState::Executing);
    let done = store.actions().finish(claimed, ActionOutcome::Done, Some("p1".into()), at(3));
    assert_eq!(done.await.unwrap(), ActionState::Done);
    let again = approve(&store, &card, ASKER, 4).await.unwrap_err();
    assert_eq!(again.kind(), ErrorKind::Conflict);

    let log = store.audit().latest(10).await.unwrap();
    assert_eq!(log.len(), 3);
    assert!(!format!("{log:?}").contains("synthetic"));
}

#[tokio::test]
async fn two_people_approve_when_two_are_needed() {
    let (store, _folder) = store();
    let rule = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
    let card = store.actions().propose(action(rule), at(1)).await.unwrap();
    assert!(approve(&store, &card, OFFICER, 2).await.is_err());
    assert!(matches!(approve(&store, &card, ASKER, 2).await, Ok(Approval::NeedsSecond)));
    assert!(approve(&store, &card, ASKER, 3).await.is_err());
    let approval = approve(&store, &card, OFFICER, 3).await.unwrap();
    let Approval::Claimed(claimed) = approval else { panic!() };
    assert_eq!(claimed.action().approvers, [ASKER, OFFICER]);
}

#[tokio::test]
async fn a_wrong_nonce_a_stranger_and_a_late_press_do_nothing() {
    let (store, _folder) = store();
    let card = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    let wrong = ProposedAction { nonce: Nonce::new("wrong"), ..card.clone() };
    assert_eq!(approve(&store, &wrong, ASKER, 2).await.unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(approve(&store, &card, OFFICER, 2).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert_eq!(approve(&store, &card, ASKER, 100).await.unwrap_err().kind(), ErrorKind::Expired);
    let cancel = |by| store.actions().cancel(card.id, card.nonce.clone(), by, at(3));
    assert!(cancel(OFFICER).await.is_err());
    cancel(ASKER).await.unwrap();
    assert!(approve(&store, &card, ASKER, 4).await.is_err());
    assert!(!format!("{card:?}").contains(card.nonce.as_str()));
}

#[tokio::test]
async fn a_late_result_does_not_overwrite_unknown() {
    let (store, _folder) = store();
    let card = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    let Ok(Approval::Claimed(claimed)) = approve(&store, &card, ASKER, 2).await else { panic!() };
    store.actions().recover(at(3)).await.unwrap();
    let late = store.actions().finish(claimed, ActionOutcome::Done, None, at(4)).await;
    assert_eq!(late.unwrap_err().kind(), ErrorKind::Conflict);
    let record = store.actions().get(card.id).await.unwrap().unwrap();
    assert_eq!((record.state, record.approvers), (ActionState::Unknown, vec![ASKER]));
    assert_eq!(store.actions().get(ActionId::new(99)).await.unwrap(), None);
}

#[tokio::test]
async fn a_restart_makes_a_running_action_unknown_and_old_cards_expire() {
    let (store, folder) = store();
    let running = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    let waiting = store.actions().propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    approve(&store, &running, ASKER, 2).await.unwrap();
    drop(store);

    let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
    assert_eq!(store.actions().recover(at(3)).await.unwrap(), [running.id]);
    let state = store.actions().get(running.id).await.unwrap().unwrap().state;
    assert_eq!(state, ActionState::Unknown);
    assert!(approve(&store, &running, ASKER, 4).await.is_err(), "never tried again");
    assert_eq!(store.actions().expire(at(99)).await.unwrap(), []);
    assert_eq!(store.actions().expire(at(100)).await.unwrap(), [waiting.id]);
}

#[tokio::test]
async fn an_end_stays_untold_until_someone_says_it_was_told() {
    let (store, _folder) = store();
    let actions = store.actions();
    let card = actions.propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    let place = MessageRef { channel: ChannelId::new(u64::MAX), message: MessageId::new(8) };
    actions.sent(card.id, place).await.unwrap();
    assert!(actions.untold(at(0), at(1000)).await.unwrap().is_empty(), "it has not ended");
    actions.expire(at(200)).await.unwrap();
    assert!(actions.untold(at(201), at(1000)).await.unwrap().is_empty());
    let untold = actions.untold(at(0), at(200)).await.unwrap();
    assert_eq!((untold.len(), untold[0].card), (1, Some(place)));
    assert_eq!(untold[0].state, ActionState::Expired);
    actions.told(card.id, at(201)).await.unwrap();
    assert!(actions.untold(at(0), at(1000)).await.unwrap().is_empty());
}

#[tokio::test]
async fn content_is_forgotten_however_it_ended() {
    let (store, _folder) = store();
    let actions = store.actions();
    let mut cards = vec![];
    for _ in 0..5 {
        cards.push(actions.propose(action(ApprovalRule::Requester), at(1)).await.unwrap());
    }
    for (card, outcome) in cards.iter().zip([ActionOutcome::Done, ActionOutcome::Failed]) {
        let Ok(Approval::Claimed(claimed)) = approve(&store, card, ASKER, 2).await else {
            panic!()
        };
        actions.finish(claimed, outcome, None, at(3)).await.unwrap();
    }
    approve(&store, &cards[2], ASKER, 2).await.unwrap();
    actions.recover(at(3)).await.unwrap();
    actions.cancel(cards[3].id, cards[3].nonce.clone(), ASKER, at(3)).await.unwrap();
    actions.expire(at(100)).await.unwrap();
    let mut states = vec![];
    actions.forget_content(at(101)).await.unwrap();
    for card in cards {
        let kept = actions.get(card.id).await.unwrap().unwrap();
        assert_eq!(kept.parameters.as_json(), "{}", "{:?}", kept.state);
        states.push(kept.state);
    }
    let all = [
        ActionState::Done,
        ActionState::Failed,
        ActionState::Unknown,
        ActionState::Cancelled,
        ActionState::Expired,
    ];
    assert_eq!(states, all);
}

#[tokio::test]
async fn old_content_leaves_the_files_and_waiting_content_stays() {
    let (store, folder) = store();
    let actions = store.actions();
    let old = actions.propose(action(ApprovalRule::Requester), at(1)).await.unwrap();
    actions.cancel(old.id, old.nonce, ASKER, at(2)).await.unwrap();
    assert_eq!(actions.forget_content(at(2)).await.unwrap(), 0, "not old enough");
    assert_eq!(actions.forget_content(at(3)).await.unwrap(), 1);
    assert_eq!(actions.forget_content(at(3)).await.unwrap(), 0, "once");
    let in_files = || {
        std::fs::read_dir(folder.path()).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            bytes.windows(9).any(|part| part == b"synthetic")
        })
    };
    assert!(!in_files());
    let waiting = actions.propose(action(ApprovalRule::Requester), at(4)).await.unwrap();
    assert_eq!(actions.forget_content(at(1000)).await.unwrap(), 0);
    let kept = actions.get(waiting.id).await.unwrap().unwrap();
    assert!(kept.parameters.as_json().contains("synthetic"));
}
