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
        item(Kind::Decision, Status::Decided, "Spend 200 dollars on pizza"),
    ]);
    let answer = written(
        "Pizza for 200 may come.",
        vec![2],
        &[(2, "Pizza for 200"), (2, "Pizza again"), (1, "A point"), (0, "None"), (9, "None")],
    );
    let good = apply(&group, answer);
    assert_eq!(good.summary.as_deref(), Some("Pizza for 200 may come."));
    assert_eq!(shown(&good), "Pizza for 200 may come.\nDecided Decision: Pizza for 200");

    // Another amount: what was found is shown instead.
    for (summary, sources) in [
        ("Pizza for 300.", vec![2]),
        ("Pizza.", vec![]),
        ("Pizza.", vec![3]),
        ("", vec![2]),
        (&*"word ".repeat(MAX_SUMMARY_WORDS + 1), vec![2]),
    ] {
        let bad = apply(&group, written(summary, sources, &[(2, "Pizza for 300")]));
        assert_eq!(shown(&bad), "Decided Decision: Spend 200 dollars on pizza");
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

#[test]
fn what_the_model_has_no_line_for_is_never_lost_in_silence() {
    let found = notes(vec![
        item(Kind::Decision, Status::Decided, "Meet at 6"),
        item(Kind::Task, Status::Decided, "Book the room"),
        item(Kind::Change, Status::Decided, "It costs 200"),
        item(Kind::Point, Status::Decided, "The gym is closed"),
    ]);
    let all =
        "Decided Decision: Meet at 6\nDecided Change: It costs 200\nDecided Task: Book the room";
    // Nothing, only what isn't shown, and only what doesn't exist.
    for lines in [&[][..], &[(4, "The gym is closed")], &[(9, "None")]] {
        assert_eq!(shown(&apply(&found, written("", vec![], lines))), all);
    }
    let left = |notes: &Notes| notes.sections.iter().map(|it| it.left_out).collect::<Vec<_>>();
    let some = apply(&found, written("", vec![], &[(1, "At 6")]));
    assert_eq!((shown(&some), left(&some)), ("Decided Decision: At 6".into(), vec![2]));

    let mut two = found.clone();
    two.sections.push(section(vec![item(Kind::Decision, Status::Decided, "Invite alumni")]));
    let one = apply(&two, written("", vec![], &[(5, "Invite alumni")]));
    assert_eq!((shown(&one), left(&one)), ("Decided Decision: Invite alumni".into(), vec![3, 0]));
}

#[test]
fn a_summary_holds_only_what_is_decided() {
    for (status, is_said) in
        [(Status::Decided, true), (Status::Proposed, false), (Status::Unclear, false)]
    {
        let found = notes(vec![
            item(Kind::Decision, Status::Decided, "The fair is in May"),
            item(Kind::Decision, status, "The fair starts at 6"),
        ]);
        let lines = [(1, "Fair in May"), (2, "Fair at 6")];
        let notes = apply(&found, written("The fair starts at 6.", vec![1, 2], &lines));
        assert_eq!(notes.summary.is_some(), is_said, "{status:?}");
    }
}

#[test]
fn a_wording_never_turns_the_meaning_around() {
    for (text, turned) in [
        ("Don't book the gym", "Book the gym"),
        ("Don\u{2019}t book the gym", "Book the gym"),
        ("We do not book the gym", "We book the gym"),
        ("Nobody books the gym", "Robin books the gym"),
        ("Hold it without music", "Hold it with music"),
        ("Book the gym for Friday", "Don't book the gym"),
    ] {
        let found = notes(vec![item(Kind::Decision, Status::Decided, text)]);
        let said = apply(&found, written(turned, vec![1], &[(1, turned)]));
        assert_eq!((&*said.sections[0].items[0].text, said.summary), (text, None));
    }
    let found = notes(vec![item(Kind::Decision, Status::Decided, "We don't book the old gym")]);
    let said = apply(&found, written("", vec![], &[(1, "Never book the old gym")]));
    assert_eq!(said.sections[0].items[0].text, "Never book the old gym");
}

#[test]
fn numbers_are_compared_whole() {
    for (text, proof) in [
        ("It costs 1200", "it costs 1,200"),
        ("It costs 1,200,000", "it costs 1200000"),
        ("Starts at 6:30", "starts at 6.30, ok?"),
        ("Starts at 6", "it starts at 6:00."),
        ("On 4/11", "it is on 4/11."),
        ("At 6, 7 or 8", "8,7 no, 8, 7 or 6"),
    ] {
        assert!(has_numbers_of(text, proof), "{text} | {proof}");
    }
    for (text, proof) in [
        ("It costs 200", "it costs 1,200"),
        ("It costs 1", "it costs 1,200"),
        ("Starts at 6", "starts at 6:30"),
        ("Starts at 30", "starts at 6:30"),
        ("It costs 50", "it costs 12.50"),
        ("On 11", "on 4/11"),
        ("It costs 12,00", "it costs 1200"),
    ] {
        assert!(!has_numbers_of(text, proof), "{text} | {proof}");
    }
}

#[test]
fn a_name_in_the_text_is_that_of_its_writer_or_was_said() {
    let names =
        ["Raj Patel", "Sam Lee", "Sam Fox", "Will", "The Boss", "maya"].map(Sensitive::from);
    let everyone: Vec<&Sensitive> = names.iter().collect();
    let sam = [&names[1]];
    let is_wrong = |text: &str, proof: &str| names_another(text, proof, &sam, &everyone);
    for text in [
        "Raj books it",
        "Raj Patel books it",
        "raj's room",
        "Maya books it",
        "Sam Fox books it",
        "Will books it",
    ] {
        assert!(is_wrong(text, "someone should book it"), "{text}");
    }
    for text in [
        "Sam books it",
        "Sam Lee books it",
        "The room gets booked",
        "Someone will book it",
        "Rajasthan",
    ] {
        assert!(!is_wrong(text, "i book it"), "{text}");
    }
    assert!(!is_wrong("Raj Patel books it", "raj, can you book it?"));
    assert!(is_wrong("The Boss books it", "someone should book it"));
}

#[test]
fn the_event_is_no_name() {
    let topic = Topic { target: NoteTarget::Event("1".into()), name: "Spring mixer".into() };
    let text = |text: &str, name: &str, about: Option<&Topic>| {
        let item =
            Item { about: vec![called(name)], ..item(Kind::Decision, Status::Decided, text) };
        group(vec![item], about, &[]).remove(0).items.remove(0).text
    };
    for said in ["It is on the lawn", "The event is on the lawn"] {
        assert_eq!(text(said, "the event", Some(&topic)), format!("Spring mixer: {said}"));
        assert_eq!(text(said, "the event", None), said, "nobody knows which");
    }
    assert_eq!(text("The mixer is free", "the mixer", Some(&topic)), "The mixer is free");
}

#[test]
fn names_that_do_not_fit_are_cut_and_never_the_statement() {
    let names: Vec<String> = ('a'..='j').map(|c| c.to_string().repeat(50)).collect();
    let said = format!("It is {}", "x".repeat(350));
    let about = names.iter().map(|name| called(name)).collect();
    let item = Item { about, ..item(Kind::Decision, Status::Decided, &said) };
    let text = group(vec![item], None, &[]).remove(0).items.remove(0).text;
    assert!(text.ends_with(&said) && text.starts_with(&names[0]), "{text}");
    assert!(text.chars().count() <= MAX_TEXT_CHARS && text.contains(&names[1]), "{text}");
}

#[test]
fn a_request_that_would_be_too_long_loses_points_and_then_the_least_certain() {
    let text = "x".repeat(60);
    let mut all = notes(vec![
        item(Kind::Point, Status::Decided, &text),
        item(Kind::Decision, Status::Unclear, &text),
        item(Kind::Task, Status::Decided, &text),
        item(Kind::Change, Status::Proposed, &text),
        item(Kind::Task, Status::Decided, &text),
    ]);
    let left = |most: usize| {
        let section = all.clone().within(most).sections.remove(0);
        let kinds: Vec<_> = section.items.iter().map(|item| (item.kind, item.status)).collect();
        (kinds, section.left_out)
    };
    let task = (Kind::Task, Status::Decided);
    let change = (Kind::Change, Status::Proposed);
    assert_eq!((left(500).0.len(), left(500).1), (5, 0));
    assert_eq!(left(499), (vec![(Kind::Decision, Status::Unclear), task, change, task], 0));
    assert_eq!(left(399), (vec![task, change, task], 1));
    assert_eq!(left(200), (vec![task, task], 2));
    all.sections[0].left_out = 1;
    assert_eq!(all.within(0).sections[0].left_out, 5);
}
