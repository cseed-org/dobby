use super::*;
use dobby_core::ports::dashboard::NoteTarget;

fn item(kind: Kind, status: Status, text: &str) -> Item {
    let (about, owner, due) = (None, None, None);
    Item { kind, status, text: text.into(), about, owner, due, pieces: vec![0] }
}

fn section(items: Vec<Item>) -> Section {
    Section { topic: None, called: None, items, left_out: 0 }
}

fn notes(items: Vec<Item>) -> Notes {
    Notes {
        title: None,
        started_at: Timestamp::UNIX_EPOCH,
        ended_at: Timestamp::UNIX_EPOCH,
        people: vec![],
        summary: None,
        sections: vec![section(items)],
    }
}

fn shown(notes: &Notes) -> String {
    let lines = notes.sections.iter().flat_map(Section::lines).map(|(line, _)| line);
    notes.summary.iter().cloned().chain(lines).collect::<Vec<_>>().join("\n")
}

#[test]
fn they_have_a_fixed_order_leave_out_what_is_empty_and_say_what_is_uncertain() {
    let mut task = item(Kind::Task, Status::Decided, "Book *the* room");
    (task.owner, task.due) = (Some("Robin".into()), Some("Friday".into()));
    let mut all = notes(vec![
        task,
        item(Kind::Decision, Status::Unclear, "Start at 6"),
        item(Kind::Decision, Status::Proposed, "Invite alumni"),
        item(Kind::Decision, Status::Decided, "Hold it on the lawn"),
    ])
    .without_points();
    all.summary = Some("The picnic is on the lawn.".into());
    assert_eq!(
        shown(&all),
        "The picnic is on the lawn.\n**Decisions**\n- Hold it on the lawn\n- Proposed: Invite alumni\n\
         - Unclear: Start at 6\n**Tasks**\n- Book \\*the\\* room (Robin, Friday)"
    );
    assert_eq!(all.words(&all.sections[0]), 6 + 1 + 5 + 3 + 4 + 1 + 5);
    assert!(notes(vec![]).without_points().is_empty());
}

#[test]
fn what_is_too_long_loses_the_least_certain_and_says_so() {
    let ten = "one two three four five six seven eight nine ten";
    let mut items = vec![item(Kind::Decision, Status::Unclear, ten)];
    items.extend(vec![item(Kind::Change, Status::Proposed, ten); 3]);
    items.extend(vec![item(Kind::Task, Status::Decided, ten); 9]);
    let short = notes(items).shorten().sections.remove(0);
    assert!(short.words() <= MAX_WORDS, "{}", short.words());
    assert_eq!((short.items.len(), short.left_out), (10, 3));
    assert!(short.items.iter().all(|item| item.kind != Kind::Decision));
    assert_eq!(short.lines().pop().unwrap().0, "And 3 more, left out to stay short.");
}

fn written(summary: &str, sources: Vec<usize>, lines: &[(usize, &str)]) -> Written {
    let lines =
        lines.iter().map(|(source, text)| WrittenLine { source: *source, text: (*text).into() });
    Written { summary: Summary { text: summary.into(), sources }, lines: lines.collect() }
}

#[test]
fn the_model_only_words_what_was_found() {
    let group = notes(vec![
        item(Kind::Point, Status::Decided, "The gym is closed until June"),
        item(Kind::Decision, Status::Proposed, "Spend 200 dollars on pizza"),
    ]);
    let answer = written(
        "Pizza for 200 may come.",
        vec![2],
        &[(2, "Pizza for 200"), (2, "Pizza again"), (1, "A point"), (0, "None"), (9, "None")],
    );
    let good = apply(&group, answer);
    assert_eq!(good.summary.as_deref(), Some("Pizza for 200 may come."));
    assert_eq!(shown(&good), "Pizza for 200 may come.\n**Decisions**\n- Proposed: Pizza for 200");

    // Another amount: what was found is shown instead.
    for (summary, sources) in [
        ("Pizza for 300.", vec![2]),
        ("Pizza.", vec![]),
        ("Pizza.", vec![3]),
        ("", vec![2]),
        (&*"word ".repeat(MAX_SUMMARY_WORDS + 1), vec![2]),
    ] {
        let bad = apply(&group, written(summary, sources, &[(2, "Pizza for 300")]));
        assert_eq!(shown(&bad), "**Decisions**\n- Proposed: Spend 200 dollars on pizza");
    }
}

#[test]
fn a_wording_stays_with_the_event_of_its_source() {
    let mut found = notes(vec![item(Kind::Point, Status::Decided, "The gym is closed")]);
    found.sections.push(section(vec![item(Kind::Decision, Status::Decided, "Meet at 6")]));
    found.sections[1].called = Some("fair".into());
    let good = apply(&found, written("Meet at 6.", vec![2], &[(2, "At 6"), (2, "At 6")]));
    assert_eq!((good.sections.len(), good.sections[0].called.as_deref()), (1, Some("fair")));
    assert_eq!(shown(&good), "Meet at 6.\n**Decisions**\n- At 6");
}

#[test]
fn words_and_numbers_count_only_whole() {
    assert!(has_words("we meet robin, on friday", "robin"));
    assert!(!has_words("robins nest", "robin") && !has_words("robin", ""));
    assert!(has_words("robins and robin", "robin"));
    assert!(has_numbers_of("At 6 for $200", "200 dollars, 6 pm"));
    assert!(!has_numbers_of("For 20 dollars", "200 dollars"));
}

#[test]
fn what_nobody_named_belongs_to_what_the_meeting_is_about() {
    let topic =
        |id: &str, name: &str| Topic { target: NoteTarget::Event(id.into()), name: name.into() };
    let topics = [topic("1", "Spring mixer"), topic("2", "Career fair")];
    let about = |name: Option<&str>| Item {
        about: name.map(str::to_owned),
        ..item(Kind::Decision, Status::Decided, "Yes")
    };
    let items =
        || vec![about(None), about(Some("mixer")), about(Some("gala")), about(Some("Gala"))];
    let sizes = |groups: Vec<Section>| -> Vec<(Option<String>, usize)> {
        let name = |it: &Section| it.topic.as_ref().map(|topic| topic.name.expose().to_owned());
        groups.iter().map(|it| (name(it), it.items.len())).collect()
    };
    let (mixer, fair) = (Some("Spring mixer".into()), Some("Career fair".into()));
    let expected = vec![(fair, 1), (mixer.clone(), 1), (None, 2)];
    assert_eq!(sizes(group(items(), Some(&topics[1]), &topics)), expected);
    let expected = vec![(None, 1), (mixer, 1), (None, 2)];
    assert_eq!(sizes(group(items(), None, &topics)), expected);

    let many = (0..20).map(|number| about(Some(&format!("thing {number}")))).collect();
    let groups = group(many, None, &topics);
    assert_eq!(groups.len(), MAX_SECTIONS);
    assert_eq!(groups[MAX_SECTIONS - 1].called, None);
    assert_eq!(groups.iter().map(|it| it.items.len()).sum::<usize>(), 20);
}
