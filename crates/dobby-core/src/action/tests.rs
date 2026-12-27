use super::*;
use serde_json::json;

#[test]
fn only_the_drawn_transitions_exist() {
    use ActionEvent::*;
    let mut allowed = 0;
    for state in ActionState::ALL {
        for event in [Claim, Succeed, Fail, LoseTrack, Cancel, Expire] {
            if state.after(event).is_ok() {
                allowed += 1;
                assert!(!state.is_final(), "{state:?} is final but accepts {event:?}");
            }
        }
        assert_eq!(ActionState::parse(state.as_str()), Some(state));
    }
    assert_eq!(allowed, 6);
}

#[test]
fn the_requester_confirms_first_and_a_different_person_second() {
    let (asker, other) = (UserId::new(1), UserId::new(2));
    let one = ApprovalRule::Requester;
    assert!(one.check(asker, &[], asker, AccessLevel::Guest).is_ok());
    assert!(one.check(asker, &[], other, AccessLevel::Leadership).is_err());
    assert!(one.check(asker, &[asker], other, AccessLevel::Leadership).is_err());

    let two = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
    assert!(two.check(asker, &[], other, AccessLevel::Leadership).is_err());
    assert!(two.check(asker, &[asker], asker, AccessLevel::Leadership).is_err());
    assert!(two.check(asker, &[asker], other, AccessLevel::Member).is_err());
    assert!(two.check(asker, &[asker], other, AccessLevel::Officer).is_ok());
    assert!(two.check(asker, &[asker, other], UserId::new(3), AccessLevel::Officer).is_err());
}

#[test]
fn whoever_could_approve_second_can_stop_it() {
    let (asker, other) = (UserId::new(1), UserId::new(2));
    let two = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
    for rule in [ApprovalRule::Requester, two] {
        assert!(rule.check_stop(asker, asker, AccessLevel::Guest).is_ok());
        assert!(rule.check_stop(asker, other, AccessLevel::Member).is_err());
    }
    assert!(two.check_stop(asker, other, AccessLevel::Officer).is_ok());
    assert!(ApprovalRule::Requester.check_stop(asker, other, AccessLevel::Leadership).is_err());
}

#[test]
fn equal_parameters_are_equal_text_and_stay_out_of_logs() {
    let a = Parameters::new(&json!({"b": [1, {"d": "\"x\"", "c": null}], "a": true}));
    assert_eq!(a.as_json(), r#"{"a":true,"b":[1,{"c":null,"d":"\"x\""}]}"#);
    assert_eq!(a.value().unwrap()["b"][1]["d"], "\"x\"");
    assert_eq!(format!("{a:?}"), "[hidden]");
}

#[test]
fn an_unclear_failure_is_unknown() {
    let failed = |kind: ErrorKind| ActionOutcome::of::<()>(&Err(kind.into()));
    assert_eq!(failed(ErrorKind::NotAllowed), ActionOutcome::Failed);
    assert_eq!(failed(ErrorKind::Timeout), ActionOutcome::Unknown);
    assert_eq!(failed(ErrorKind::Internal), ActionOutcome::Unknown);
}
