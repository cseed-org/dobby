use super::*;
use jiff::tz::TimeZone;
use serde_json::json;

#[test]
fn a_change_sends_only_its_fields_and_can_empty_one() {
    let change = EventChange {
        name: Some("Synthetic mixer".into()),
        location: Field::Clear,
        starts_at: Field::To("2027-01-09T02:00:00Z".parse().unwrap()),
        ..EventChange::default()
    };
    let sent = serde_json::to_value(&change).unwrap();
    let expected =
        json!({"name": "Synthetic mixer", "location": null, "startsAt": "2027-01-09T02:00:00Z"});
    assert_eq!(sent, expected);
    assert_eq!(serde_json::from_value::<EventChange>(sent).unwrap(), change);
    assert!(serde_json::from_value::<EventChange>(json!({"status": "published"})).is_err());
    assert_eq!(serde_json::to_value(MeetingChange::default()).unwrap(), json!({}));
}

#[test]
fn invitees_are_written_as_the_dashboard_wants_them() {
    let sent = serde_json::to_value([Invitee::User("u1".into()), Invitee::Subteam("t1".into())]);
    let expected = json!([{"kind": "user", "ref": "u1"}, {"kind": "subteam", "ref": "t1"}]);
    assert_eq!(sent.unwrap(), expected);

    let change = MeetingChange {
        add_invitees: vec![Invitee::User("u1".into())],
        remove_invitees: vec![Invitee::Subteam("t1".into())],
        ..MeetingChange::default()
    };
    let sent = serde_json::to_value(&change).unwrap();
    let expected = json!({"addInvitees": [{"kind": "user", "id": "u1"}],
        "removeInvitees": [{"kind": "subteam", "id": "t1"}]});
    assert_eq!(sent, expected);
    assert_eq!(serde_json::from_value::<MeetingChange>(sent).unwrap(), change);
}

#[test]
fn a_moment_is_a_time_with_an_offset_or_a_day() {
    let zone = TimeZone::get("America/Los_Angeles").unwrap();
    for (text, day) in [
        ("2027-01-09", "2027-01-09"),
        ("2027-01-09T02:00:00Z", "2027-01-08"),
        ("2027-01-08T18:00:00-08:00", "2027-01-08"),
    ] {
        assert_eq!(Moment::parse(text).unwrap().date(&zone).to_string(), day);
    }
    for wrong in ["", "tomorrow", "2027-13-01", "2027-01-09T02:00:00"] {
        assert!(Moment::parse(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn unknown_words_do_not_break_a_record() {
    let changed: Changed =
        serde_json::from_value(json!({"type": "robot", "id": "1", "officerId": null})).unwrap();
    assert_eq!(changed.kind, ChangeKind::Other);
    let stage: DesignStage = serde_json::from_value(json!("in-review")).unwrap();
    assert_eq!(stage, DesignStage::InReview);
}

#[test]
fn what_people_wrote_stays_out_of_logs() {
    let change = ProjectChange { name: Some("private".into()), ..ProjectChange::default() };
    let (kind, certainty) = (NoteItemKind::Decision, Certainty::Decided);
    let (owner, due, text) = (None, None, "private".to_owned());
    let (event_ids, project_ids) = (vec![], vec![]);
    let note = NoteItem { kind, certainty, text, owner, due, event_ids, project_ids };
    let field = Field::To("private");
    assert!(!format!("{change:?} {note:?} {field:?}").contains("private"));
}

#[test]
fn each_step_of_an_approval_has_its_own_steady_key() {
    let by = Approved::new(UserId::new(1), "synthetic-key").step("submit");
    assert_eq!((by.officer(), by.key()), (UserId::new(1), "synthetic-key:submit"));
}
