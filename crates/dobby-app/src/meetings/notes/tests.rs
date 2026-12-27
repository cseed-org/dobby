use super::*;
use dobby_core::ports::dashboard::NoteTarget;

fn item(kind: Kind, status: Status, text: &str) -> Item {
    let (owner, due) = (None, None);
    Item { kind, status, text: text.into(), about: vec![], owner, due, pieces: vec![0] }
}

fn called(name: &str) -> About {
    About { called: Some(name.into()), topic: None }
}

fn section(items: Vec<Item>) -> Section {
    Section { about: vec![], items, left_out: 0 }
}

fn notes(items: Vec<Item>) -> Notes {
    Notes { summary: None, sections: vec![section(items)] }
}

fn shown(notes: &Notes) -> String {
    let items = notes.sections.iter().flat_map(|section| &section.items);
    let lines = items.map(|item| {
        let more: String =
            [&item.owner, &item.due].into_iter().flatten().map(|it| format!(", {it}")).collect();
        format!("{:?} {:?}: {}{more}", item.status, item.kind, item.text)
    });
    notes.summary.iter().cloned().chain(lines).collect::<Vec<_>>().join("\n")
}

#[test]
fn they_have_a_fixed_order_leave_out_what_is_empty_and_say_what_is_uncertain() {
    let mut task = item(Kind::Task, Status::Decided, "Book the room");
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
        "The picnic is on the lawn.\nDecided Decision: Hold it on the lawn\nProposed Decision: Invite alumni\n\
         Unclear Decision: Start at 6\nDecided Task: Book the room, Robin, Friday"
    );
    // Each with a word for how certain it is.
    assert_eq!(all.sections[0].words(), 6 + 3 + 4 + 6);
    assert_eq!(notes(vec![]).without_points(), Notes::default());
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
    assert_eq!(shown(&good), "Pizza for 200 may come.\nProposed Decision: Pizza for 200");

    // Another amount: what was found is shown instead.
    for (summary, sources) in [
        ("Pizza for 300.", vec![2]),
        ("Pizza.", vec![]),
        ("Pizza.", vec![3]),
        ("", vec![2]),
        (&*"word ".repeat(MAX_SUMMARY_WORDS + 1), vec![2]),
    ] {
        let bad = apply(&group, written(summary, sources, &[(2, "Pizza for 300")]));
        assert_eq!(shown(&bad), "Proposed Decision: Spend 200 dollars on pizza");
    }
}

#[test]
fn a_wording_stays_with_the_event_of_its_source() {
    let mut found = notes(vec![item(Kind::Point, Status::Decided, "The gym is closed")]);
    found.sections.push(section(vec![item(Kind::Decision, Status::Decided, "Meet at 6")]));
    found.sections[1].about = vec![called("fair")];
    let good = apply(&found, written("Meet at 6.", vec![2], &[(2, "Meeting at 6"), (2, "At 6")]));
    assert_eq!((good.sections.len(), &*good.sections[0].about), (1, &[called("fair")][..]));
    assert_eq!(shown(&good), "Meet at 6.\nDecided Decision: Meeting at 6");
}

#[test]
fn a_wording_that_loses_the_name_of_the_event_is_not_used() {
    let mut fair = item(Kind::Decision, Status::Decided, "The career fair starts at 6");
    fair.about = vec![called("Career fair")];
    let found = notes(vec![fair]);
    let said = |text| shown(&apply(&found, written("", vec![], &[(1, text)])));
    assert_eq!(said("Career fair at 6"), "Decided Decision: Career fair at 6");
    assert_eq!(said("Starts at 6"), "Decided Decision: The career fair starts at 6");
}

#[test]
fn a_text_without_the_name_of_its_event_gets_it() {
    let topic = Topic { target: NoteTarget::Event("1".into()), name: "Spring mixer".into() };
    let text = |text: &str, names: &[&str], about: Option<&Topic>| {
        let about_names = names.iter().map(|name| called(name)).collect();
        let item = Item { about: about_names, ..item(Kind::Decision, Status::Decided, text) };
        group(vec![item], about, &[]).remove(0).items.remove(0).text
    };
    for vague in ["It is on the lawn", "On the lawn", "14 companies come", "Book the room"] {
        assert_eq!(text(vague, &["fair"], None), format!("fair: {vague}"));
        assert_eq!(text(vague, &[], Some(&topic)), format!("Spring mixer: {vague}"));
        assert_eq!(text(vague, &[], None), vague, "nobody knows what it is about");
    }
    assert_eq!(text("Same for both", &["mixer", "fair"], None), "mixer and fair: Same for both");
    let clear = "The Fair starts at 6 and it is free";
    assert_eq!(text(clear, &["fair"], None), clear);
    // A shorter wording doesn't lose the subject either.
    let found = notes(vec![item(Kind::Decision, Status::Decided, "The room costs 200 dollars")]);
    let said = |text| shown(&apply(&found, written("", vec![], &[(1, text)])));
    assert_eq!(said("It costs 200"), "Decided Decision: The room costs 200 dollars");
    assert_eq!(said("Room: 200 dollars"), "Decided Decision: Room: 200 dollars");
}

#[test]
fn what_belongs_to_two_events_counts_for_each() {
    let of = |names: &[&str], count: usize| Section {
        about: names.iter().map(|name| called(name)).collect(),
        ..section(vec![item(Kind::Task, Status::Decided, &"word ".repeat(10)); count])
    };
    let mut all = notes(vec![]);
    all.sections = vec![of(&["mixer"], 6), of(&["Mixer", "fair"], 6), of(&["fair"], 3)];
    assert_eq!(all.longest(), Some(vec![0, 1]));
    let short = all.shorten();
    assert_eq!(short.longest(), None);
    let left: Vec<_> = short.sections.iter().map(|it| (it.items.len(), it.left_out)).collect();
    // Each has 11 words with its certainty, so 11 of them are still one word too many.
    assert_eq!(left, [(6, 0), (4, 2), (3, 0)]);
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
    let about = |names: &[&str]| Item {
        about: names.iter().map(|name| called(name)).collect(),
        ..item(Kind::Decision, Status::Decided, "Yes")
    };
    let all =
        [&[][..], &["mixer"], &["gala"], &["Gala"], &["fair", "the mixer"], &["mixer", "fair"]];
    let items = || all.iter().map(|names| about(names)).collect::<Vec<_>>();
    let sizes = |groups: Vec<Section>| -> Vec<(Vec<String>, usize)> {
        let id = |it: &About| match it.topic.as_ref().map(|topic| &topic.target) {
            Some(NoteTarget::Event(id) | NoteTarget::Project(id)) => id.clone(),
            None => "?".into(),
        };
        groups.iter().map(|it| (it.about.iter().map(id).collect(), it.items.len())).collect()
    };
    let is = |ids: &[&str], count| (ids.iter().map(|id| (*id).to_owned()).collect(), count);
    let rest = [is(&["1"], 1), is(&["?"], 2), is(&["2", "1"], 2)];
    let found = sizes(group(items(), Some(&topics[1]), &topics));
    assert_eq!(found, [vec![is(&["2"], 1)], rest.to_vec()].concat());
    let found = sizes(group(items(), None, &topics));
    assert_eq!(found, [vec![is(&[], 1)], rest.to_vec()].concat());
    let twice = sizes(group(vec![about(&["mixer", "Spring mixer"])], None, &topics));
    assert_eq!(twice, [is(&["1"], 1)]);

    let many = (0..20).map(|number| about(&[&format!("thing {number}")])).collect();
    let groups = group(many, None, &topics);
    assert_eq!(groups.len(), MAX_SECTIONS);
    assert_eq!(groups[MAX_SECTIONS - 1].about, []);
    let items: Vec<_> = groups.iter().flat_map(|it| &it.items).collect();
    assert_eq!(items.len(), 20);
    assert!(items.iter().all(|item| item.about.len() == 1), "each still knows its own");
}
