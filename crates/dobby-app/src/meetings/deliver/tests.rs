use super::*;
use crate::meetings::notes::About;

fn item(text: &str) -> Item {
    Item {
        kind: Kind::Task,
        status: Status::Unclear,
        text: text.into(),
        is_quoted: false,
        unsure: vec![],
        about: vec![],
        owner: None,
        due: None,
        pieces: vec![],
    }
}

#[test]
fn a_text_is_plain_whatever_people_wrote() {
    for (text, is) in [
        ("**Book** the `room`, ~~now~~", "Book the room, now"),
        ("The form is at https://example.org/a_b?c=1 today", "The form is at (link) today"),
        ("See [the form](https://example.org)", "See the (link)"),
        ("<@123> asks in <#456>", "someone asks in a channel"),
        ("# Plan\nfor _all_ of snake_case", "Plan for all of snake_case"),
        ("- one", "one"),
        ("#1 costs 5 - 6 dollars", "#1 costs 5 - 6 dollars"),
        ("***", ""),
    ] {
        assert_eq!(bare(text), is, "{text}");
    }
}

#[test]
fn an_item_fits_the_contract() {
    let target =
        |target| About { called: None, topic: Some(Topic { target, name: "Synthetic".into() }) };
    let long = "word ".repeat(200);
    let mut full = item(&long);
    full.about = (0..30).map(|id| target(NoteTarget::Event(id.to_string()))).collect();
    full.about.push(target(NoteTarget::Project("p".into())));
    full.about.push(About { called: Some("gala".into()), topic: None });
    (full.owner, full.due) = (Some(long.clone()), Some("**".into()));
    let made = note_item(&full).unwrap();
    assert_eq!((made.kind, made.certainty), (NoteItemKind::Task, Certainty::Unclear));
    assert!(made.text.chars().count() <= NoteItem::MAX_TEXT && made.text.ends_with('…'));
    assert!(made.owner.unwrap().chars().count() <= NoteItem::MAX_DETAIL);
    assert_eq!(made.due, None);
    assert_eq!(
        (made.event_ids.len(), &*made.project_ids),
        (NoteItem::MAX_LINKS, &["p".into()][..])
    );

    let unsure = |unsure| note_item(&Item { unsure, ..item(&long) }).unwrap().text;
    let text = unsure(vec!["owner", "date"]);
    assert!(text.ends_with("… (owner and date not certain)"), "{text}");
    assert!(text.chars().count() <= NoteItem::MAX_TEXT);
    assert!(unsure(vec!["owner"]).ends_with(" (owner not certain)"));

    assert_eq!(note_item(&item("**")), None);
    assert_eq!(note_item(&Item { kind: Kind::Point, ..item("Nice weather") }), None);
}

#[test]
fn lost_sound_is_named_whatever_else_is_missing() {
    let at = |minute: i64| Timestamp::UNIX_EPOCH + SignedDuration::from_mins(minute);
    let clock = |at: Timestamp| at.strftime("%H:%M").to_string();
    let gap = |from, minutes, why| Gap { from: at(from), until: Some(at(from + minutes)), why };
    // The later, the longer, and lost sound at the very end.
    let mut gaps: Vec<_> = (1..=24).map(|n| gap(n * 30, n, Missing::Paused)).collect();
    gaps.push(gap(780, 1, Missing::Lost));
    let named = name_gaps(&gaps, clock);
    assert_eq!(named.len(), 18);
    assert_eq!(named[0], "Sound was lost from 13:00 to 13:01, so words can be missing.");
    assert_eq!(named[1], "The recording was paused from 04:30 to 04:39.", "the 9th");
    assert_eq!(named[16], "The recording was paused from 12:00 to 12:24.");
    assert_eq!(named[17], "And 8 more, shorter ones.");

    // The same for what was too much for the model.
    gaps[24].why = Missing::TooMuch;
    assert!(name_gaps(&gaps, clock)[0].contains("from 13:00 to 13:01 is not in the notes"));
    gaps[24].why = Missing::Lost;

    // As many as fit are all named.
    let named = name_gaps(&gaps[7..], clock);
    assert_eq!(named.len(), 18);
    assert!(named[0].starts_with("Sound was lost") && named[17].contains("12:00"), "{named:?}");
    assert!(name_gaps(&[], clock).is_empty());

    // Lost sound that has no line of its own is not kept quiet.
    let gaps: Vec<_> = (1..=25).map(|n| gap(n * 30, n, Missing::Lost)).collect();
    let named = name_gaps(&gaps, clock);
    assert_eq!(named[17], "And 8 more. In 8 of them, words can be missing too.");
}

#[test]
fn keys_are_never_the_same() {
    assert_ne!(key().unwrap(), key().unwrap());
}
