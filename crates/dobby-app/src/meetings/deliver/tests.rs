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
    assert_eq!(text.chars().count(), NoteItem::MAX_TEXT);
    assert!(unsure(vec!["owner"]).ends_with(" (owner not certain)"));

    assert_eq!(note_item(&item("**")), None);
    assert_eq!(note_item(&Item { kind: Kind::Point, ..item("Nice weather") }), None);
}

#[test]
fn keys_are_never_the_same() {
    assert_ne!(key().unwrap(), key().unwrap());
}
