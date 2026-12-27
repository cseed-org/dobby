use super::*;

/// Finds each listed word.
struct Words(&'static [(&'static str, PrivateKind)]);

impl Redactor for Words {
    fn find(&self, text: &str) -> Vec<Finding> {
        let matches = |(word, kind): &(&'static str, PrivateKind)| {
            let kind = *kind;
            text.match_indices(*word)
                .map(move |(at, found)| Finding { range: at..at + found.len(), kind })
                .collect::<Vec<_>>()
        };
        self.0.iter().flat_map(matches).collect()
    }
}

const ASKER: Audience = Audience::Person(UserId::new(1));
const CHANNEL: Audience = Audience::Channel(ChannelId::new(7));
const FINDER: Words =
    Words(&[("a@example.org", PrivateKind::Email), ("example.org/x", PrivateKind::Link)]);

#[test]
fn values_come_back_only_for_an_audience_that_saw_them() {
    let mut scope = RedactionScope::new(0xabc);
    let sent = scope.redact(&FINDER, "write a@example.org é", &[ASKER]).unwrap();
    assert_eq!(sent.as_str(), "write [[email:00000abc:1]] é");
    let answer = "Mail [[email:00000abc:1]].";
    assert_eq!(scope.restore(answer, ASKER).unwrap(), "Mail a@example.org.");
    assert!(scope.restore(answer, CHANNEL).is_err());
    assert!(scope.restore(answer, Audience::Person(UserId::new(2))).is_err());

    let again = scope.redact(&FINDER, "a@example.org", &[CHANNEL]).unwrap();
    assert_eq!(again.as_str(), "[[email:00000abc:1]]", "one value keeps one placeholder");
    assert!(scope.restore(answer, CHANNEL).is_ok());
}

proptest::proptest! {
    #[test]
    fn restoring_gives_the_text_back(text in "([a-z é\\[\\]]|a@example\\.org|example\\.org/x){0,20}") {
        let mut scope = RedactionScope::new(1);
        let sent = scope.redact(&FINDER, &text, &[ASKER]).unwrap();
        proptest::prop_assert!(!sent.as_str().contains("example.org"));
        // Spaces keep brackets apart.
        let plain = |text: &str| text.replace(' ', "");
        let back = scope.restore(sent.as_str(), ASKER).unwrap();
        proptest::prop_assert_eq!(plain(&back), plain(&text));
        let hides = sent.as_str().contains("[[");
        proptest::prop_assert_eq!(hides, scope.restore(sent.as_str(), CHANNEL).is_err());
    }
}

#[test]
fn unknown_placeholders_are_refused() {
    let mut scope = RedactionScope::new(1);
    scope.redact(&FINDER, "a@example.org", &[ASKER]).unwrap();
    for text in [
        "[[email:00000001:2]]",
        "[[email:00000002:1]]",
        "[[phone:00000001:1]]",
        "[[email:00000001:1:1]]",
        "[[email:00000001:0]]",
        "[[email:00000001:1",
        "[[email:]]",
    ] {
        assert!(scope.restore(text, ASKER).is_err(), "{text}");
    }
}

#[test]
fn people_cannot_write_a_placeholder() {
    let mut scope = RedactionScope::new(1);
    scope.redact(&FINDER, "a@example.org", &[ASKER]).unwrap();
    for text in ["[[email:00000001:1]]", "[[[email:00000001:1]]", "[a@example.org"] {
        let sent = scope.redact(&FINDER, text, &[CHANNEL]).unwrap();
        let forged = sent.as_str().matches("[[").count();
        assert_eq!(forged, usize::from(text.contains('@')), "{}", sent.as_str());
    }
}

#[test]
fn a_bracket_beside_a_private_value_does_no_harm() {
    let mut scope = RedactionScope::new(1);
    let sent = scope.redact(&FINDER, "[a@example.org]", &[ASKER]).unwrap();
    assert_eq!(sent.as_str(), "[ [[email:00000001:1]]]");
    assert_eq!(scope.restore(sent.as_str(), ASKER).unwrap(), "[ a@example.org]");
    // The model may leave the space out.
    let answer = scope.restore("[[[email:00000001:1]]](x)", ASKER).unwrap();
    assert_eq!(answer, "[a@example.org](x)");
}

#[test]
fn arguments_are_restored_as_values_not_as_json_text() {
    const NAME: Words = Words(&[("Al\", \"admin\": \"yes", PrivateKind::Name)]);
    let mut scope = RedactionScope::new(1);
    scope.redact(&NAME, "ask Al\", \"admin\": \"yes", &[ASKER]).unwrap();
    let written = FromModel::received(r#"{"to": ["[[name:00000001:1]]"], "n": 1}"#);
    let arguments = scope.restore_arguments(&written, ASKER).unwrap();
    assert_eq!(arguments, serde_json::json!({"to": ["Al\", \"admin\": \"yes"], "n": 1}));
    assert!(scope.restore_arguments(&written, CHANNEL).is_err());
    assert!(scope.restore_arguments(&FromModel::received("{"), ASKER).is_err());
    assert_eq!(format!("{written:?}"), "[hidden]");
}

#[test]
fn prompts_join_redacted_text_and_logs_show_neither() {
    let mut scope = RedactionScope::new(1);
    let asked = scope.redact(&FINDER, "who is a@example.org?", &[ASKER]).unwrap();
    let prompt = RedactedText::join(&[RedactedText::fixed("Answer briefly."), asked], "\n");
    assert_eq!(prompt.as_str(), "Answer briefly.\nwho is [[email:00000001:1]]?");
    assert_eq!(format!("{prompt:?}"), "[hidden]");
}

#[test]
fn a_broken_redactor_stops_the_text() {
    struct Broken(Range<usize>);
    impl Redactor for Broken {
        fn find(&self, _: &str) -> Vec<Finding> {
            vec![Finding { range: self.0.clone(), kind: PrivateKind::Phone }]
        }
    }
    // Past the end, and inside a character.
    for range in [2..99, 0..1] {
        assert!(RedactionScope::new(1).redact(&Broken(range), "é is private", &[]).is_err());
    }
}

#[test]
fn overlapping_findings_hide_all_of_both() {
    let mut scope = RedactionScope::new(1);
    let sent = scope.redact(&FINDER, "see a@example.org/x now", &[ASKER]).unwrap();
    assert_eq!(sent.as_str(), "see [[email:00000001:1]] now");
    assert_eq!(scope.restore(sent.as_str(), ASKER).unwrap(), "see a@example.org/x now");
}

#[test]
fn other_double_brackets_are_ordinary_text() {
    let mut scope = RedactionScope::new(1);
    scope.redact(&FINDER, "a@example.org", &[ASKER]).unwrap();
    for text in ["[[1, 2], [3, 4]]", "[[anything]]", "[[emails]] [[[", "x[["] {
        assert_eq!(scope.restore(text, ASKER).unwrap(), text);
    }
    let mixed = scope.restore("[[1]] [[email:00000001:1]]", ASKER).unwrap();
    assert_eq!(mixed, "[[1]] a@example.org");
}

#[test]
fn links_come_back_apart_from_the_text() {
    let mut scope = RedactionScope::new(1);
    let sent = scope.redact(&FINDER, "see example.org/x, a@example.org", &[ASKER]).unwrap();
    let pieces = scope.restore_pieces(sent.as_str(), ASKER).unwrap();
    let expected = [
        Restored::Text("see ".into()),
        Restored::Link("example.org/x".into()),
        Restored::Text(", a@example.org".into()),
    ];
    assert!(pieces == expected);
}

#[test]
fn a_text_that_is_too_long_is_refused_before_it_is_searched() {
    struct Untouched;
    impl Redactor for Untouched {
        fn find(&self, _: &str) -> Vec<Finding> {
            unreachable!("it was searched")
        }
    }
    let long = "a".repeat(MAX_REDACTED_BYTES + 1);
    let refused = RedactionScope::new(1).redact(&Untouched, &long, &[]).err().unwrap();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
}
