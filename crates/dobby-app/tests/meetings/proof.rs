//! What the notes say of what was said: names, the opposite, and what could not be proven.

use super::notes::{LAWN, dms, end, filed, found, held, item, world, write, written};

#[tokio::test]
async fn what_could_not_be_proven_is_counted_and_never_called_nothing() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let items = [
        item("decision", "decided", "It is on the lawn at 6", None, 1, LAWN),
        item("task", "decided", "Book the band", None, 1, "someone books the band"),
        // Nobody would have seen it.
        item("point", "decided", "The gym is closed", None, 1, "the gym is closed"),
    ];
    found(&test, &items);
    write(&test).await;
    assert_eq!(filed(&test), ["", "2 could not be proven with what was said."]);
    let [dm] = &dms(&test)[..] else { panic!("one DM: {:?}", dms(&test)) };
    assert!(dm.starts_with("**Your draft is ready.**") && !dm.contains("nothing"), "{dm}");
}

#[tokio::test]
async fn somebody_who_was_asked_by_a_mention_keeps_their_task() {
    let test = world().await;
    // The second one to write is Raj, with the ID 102.
    let asked = "<@102> can you book the room?";
    held(&test, None, &[("Sam", asked), ("Raj", "sure")]).await;
    end(&test).await;
    let mut task = item("task", "decided", "Raj books the room", None, 1, asked);
    task["owner"] = "Raj".into();
    found(&test, &[task]);
    written(&test, "", &[(1, "Raj books the room")]);
    write(&test).await;
    assert_eq!(filed(&test), ["", "[] task: Raj books the room, Raj"]);
}

#[tokio::test]
async fn a_statement_that_says_the_opposite_becomes_what_was_said() {
    let test = world().await;
    let asked = "<@102> please don't book the gym";
    held(&test, None, &[("Sam", "don't book the gym"), ("Raj", "ok"), ("Sam", asked)]).await;
    end(&test).await;
    let items = [
        item("decision", "decided", "Book the gym", None, 1, "don't book the gym"),
        item("task", "decided", "Raj books the gym", None, 3, asked),
    ];
    found(&test, &items);
    written(&test, "", &[(1, "Book the gym"), (2, "Raj books the gym")]);
    write(&test).await;
    let said = [
        "",
        "[] decision: Sam: \"don't book the gym\"",
        "[] task: Sam: \"Raj please don't book the gym\"",
    ];
    assert_eq!(filed(&test), said);
}

#[tokio::test]
async fn a_not_outside_of_the_quote_counts_too() {
    let test = world().await;
    let long = format!("book the gym {}but not on Friday", "auditoriums ".repeat(60));
    let said =
        [("Sam", "don't book the gym"), ("Raj", "book the gym, not the hall"), ("Eve", &*long)];
    held(&test, None, &said).await;
    end(&test).await;
    let book = |source| item("decision", "decided", "Book the gym", None, source, "book the gym");
    found(&test, &[book(1), book(2), book(3)]);
    written(
        &test,
        "Book the gym.",
        &[(1, "Book the gym"), (2, "Book the gym"), (3, "Book the gym")],
    );
    write(&test).await;
    let filed = filed(&test);
    let whole = [
        "",
        "[] decision: Sam: \"don't book the gym\"",
        "[] decision: Raj: \"book the gym, not the hall\"",
    ];
    assert_eq!(filed[..3], whole);
    // The end isn't shown, so nobody can tell from it.
    assert!(
        filed[3].starts_with("[] unclear decision: Eve: \"book the gym auditoriums"),
        "{filed:?}"
    );
    assert!(filed[3].ends_with(" ...") && filed.len() == 4, "{filed:?}");
}

#[tokio::test]
async fn another_day_is_no_proof_and_an_uncertain_owner_is_said() {
    let test = world().await;
    held(&test, None, &[("Sam", "the fair moves to thursday"), ("Raj", "someone orders pizza")])
        .await;
    end(&test).await;
    let mut task = item("task", "decided", "Order pizza", None, 2, "someone orders pizza");
    task["owner"] = "Taylor".into();
    let moved = |day: &str| {
        let text = format!("The fair moves to {day}");
        item("change", "decided", &text, None, 1, "the fair moves to thursday")
    };
    found(&test, &[moved("Friday"), moved("Thursday"), task]);
    written(&test, "", &[(1, "The fair moves to Friday"), (2, "Order pizza")]);
    write(&test).await;
    let all = [
        "",
        "[] update: The fair moves to Thursday",
        "[] task: Order pizza (owner not certain)",
        "1 more could not be proven with what was said.",
    ];
    assert_eq!(filed(&test), all);
}

#[tokio::test]
async fn a_not_in_a_heading_an_answer_or_after_a_title_counts_too() {
    let test = world().await;
    let list = "We are not doing these this year:\n- book the gym\n- rent the hall";
    let (answer, title) =
        ("book the gym? no, too expensive", "We will not ask Dr. Lee to book the gym");
    held(&test, None, &[("Sam", list), ("Raj", answer), ("Eve", title)]).await;
    end(&test).await;
    let book = |text, source, quote| item("decision", "decided", text, None, source, quote);
    found(
        &test,
        &[
            book("Book the gym", 1, "book the gym"),
            book("Book the gym", 2, "book the gym"),
            book("Lee books the gym", 3, "Lee to book the gym"),
        ],
    );
    written(&test, "", &[(1, "Book the gym"), (2, "Book the gym"), (3, "Lee books the gym")]);
    write(&test).await;
    let whole = [
        "".to_owned(),
        "[] decision: Sam: \"We are not doing these this year: - book the gym\"".to_owned(),
        format!("[] decision: Raj: \"{answer}\""),
        format!("[] decision: Eve: \"{title}\""),
    ];
    assert_eq!(filed(&test), whole);
}

#[tokio::test]
async fn a_day_in_the_name_of_an_event_is_no_date() {
    let test = world().await;
    let said = [
        ("Sam", "next is the March mixer, then Founder Friday"),
        ("Raj", "it moves to the gym"),
        ("Eve", "that one gets pizza"),
    ];
    held(&test, None, &said).await;
    end(&test).await;
    let moves = |name: &str| {
        let text = format!("The {name} moves to the gym");
        item("change", "decided", &text, Some(name), 2, "it moves to the gym")
    };
    let pizza = "Founder Friday gets pizza";
    let pizza =
        item("decision", "decided", pizza, Some("Founder Friday"), 3, "that one gets pizza");
    // Nobody said anything of April.
    found(&test, &[moves("March mixer"), moves("April mixer"), pizza]);
    written(
        &test,
        "",
        &[(1, "The March mixer moves to the gym"), (2, "Founder Friday gets pizza")],
    );
    write(&test).await;
    let filed = filed(&test).join("\n");
    assert!(filed.contains("The March mixer moves to the gym"), "{filed}");
    assert!(filed.contains("Founder Friday gets pizza") && !filed.contains("April"), "{filed}");
    assert!(filed.contains("1 more could not be proven"), "{filed}");
}

#[tokio::test]
async fn what_follows_a_list_is_not_turned_into_its_opposite() {
    let test = world().await;
    let list =
        "We are not doing these this year:\n- the gala\n- the retreat\n\nThe mixer is on the lawn.";
    let text = "The mixer is on the lawn";
    held(&test, None, &[("Sam", list)]).await;
    end(&test).await;
    found(&test, &[item("decision", "decided", text, None, 1, text)]);
    written(&test, "", &[(1, text)]);
    write(&test).await;
    assert_eq!(filed(&test), ["".to_owned(), format!("[] decision: {text}")]);
}

#[tokio::test]
async fn the_name_of_an_event_proves_no_day_for_it() {
    let test = world().await;
    let said = [("Sam", "next is the friday social"), ("Raj", "it moves to thursday")];
    held(&test, None, &said).await;
    end(&test).await;
    let moved = |day: &str| {
        let text = format!("The Friday social moves to {day}");
        item("change", "decided", &text, Some("friday social"), 2, "it moves to thursday")
    };
    found(&test, &[moved("Friday"), moved("Thursday")]);
    // The shorter wording can't bring it in either.
    written(&test, "", &[(1, "The Friday social moves to Friday")]);
    write(&test).await;
    let filed = filed(&test).join("\n");
    assert!(filed.contains("The Friday social moves to Thursday"), "{filed}");
    assert!(!filed.contains("moves to Friday"), "{filed}");
    assert!(filed.contains("1 more could not be proven"), "{filed}");
}
