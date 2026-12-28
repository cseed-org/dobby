use super::*;

#[test]
fn words_and_numbers_count_only_whole() {
    assert!(has_words("we meet robin, on friday", "robin"));
    assert!(!has_words("robins nest", "robin") && !has_words("robin", ""));
    assert!(has_words("robins and robin", "robin"));
    assert!(has_numbers_of("At 6 for $200", "200 dollars, 6 pm"));
    assert!(!has_numbers_of("For 20 dollars", "200 dollars"));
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
        ("Rooms 1, 2 and 3", "rooms 1,2,3"),
        ("Rooms 1,2,3", "rooms 1, 2 and 3"),
        ("At 6 or 7", "at 6/7pm"),
        ("On 5/3", "on 5/3/2027"),
        ("On 4/11", "on 4.11."),
        ("On 4.11.", "on 4/11"),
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
        ("Rooms 1 and 2", "rooms 1,2,3"),
        ("On 5/3/2027", "on 5/3"),
        ("On 4/11", "at 4:11"),
        ("At 6/7", "6 or 7"),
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
fn an_ordinary_word_in_somebodys_name_is_not_them() {
    let names =
        ["Event Lead Maya", "President Sam", "Design Lead", "Don", "VP | Raj"].map(Sensitive::from);
    let everyone: Vec<&Sensitive> = names.iter().collect();
    let is_wrong = |text: &str, proof: &str| names_another(text, proof, &[], &everyone);
    for (text, proof) in [
        ("The event moves to Friday", "it moves to friday"),
        ("Event moves to Friday", "it moves to friday"),
        ("The president signs it", "someone signs it"),
        ("The design is ready", "it is ready"),
        ("Don't book the gym", "we won't book the gym"),
        ("Don\u{2019}t book the gym", "we won't book the gym"),
        ("Maya books it", "maya, can you?"),
    ] {
        assert!(!is_wrong(text, proof), "{text}");
    }
    for text in
        ["Maya books it", "Event Lead Maya books it", "Raj's room", "Don books it", "Don'll do it"]
    {
        assert!(is_wrong(text, "someone should book it"), "{text}");
    }
}

#[test]
fn a_mention_is_the_name_of_whom_it_means() {
    let names = ["Raj Patel", "Maya"].map(Sensitive::from);
    let speakers = [
        (&names[0], Some(UserId::new(123))),
        (&names[1], Some(UserId::new(12))),
        (&names[1], None),
    ];
    let of = |text: &str| mentioned(text, &speakers);
    assert_eq!(of("<@123> can you book the room?"), [&names[0]]);
    assert_eq!(of("<@!12> or <@123>?"), [&names[0], &names[1]]);
    assert!(of("<@1234>, 123 and <#123>").is_empty());
    assert_eq!(with_names("<@!12> or <@123> or <@5>", &speakers), "Maya or Raj Patel or <@5>");
}

#[test]
fn a_quote_is_read_with_its_whole_sentence() {
    for (text, quote, whole) in [
        ("Don't book the gym", "book the gym", "Don't book the gym"),
        ("ok. book the gym, not the hall. bye", "book the gym", "book the gym, not the hall."),
        ("No! Book the GYM\ttoday", "book the gym", "Book the GYM today"),
        (
            "We won't, e.g. at 6 p.m. book the gym",
            "book the gym",
            "We won't, e.g. at 6 p.m. book the gym",
        ),
        ("don't... book the gym", "book the gym", "don't... book the gym"),
        ("we will not\nbook the gym", "book the gym", "we will not book the gym"),
        ("- no dogs\n- book the gym\n2) not now", "book the gym", "- book the gym"),
        ("not today\n\nbook the gym", "book the gym", "book the gym"),
        // In two of them, and over the end of one.
        (
            "Don't book the gym. Ok. Book the gym",
            "book the gym",
            "Don't book the gym. Book the gym",
        ),
        ("Not that. Book it. Ok", "that. book", "Not that. Book it."),
        ("Not here. Ok", "elsewhere", "Not here. Ok"),
        ("book the gym? no, too expensive", "book the gym", "book the gym? no, too expensive"),
        (
            "We will not ask Dr. Lee to book the gym",
            "Lee to book the gym",
            "We will not ask Dr. Lee to book the gym",
        ),
        (
            "Not on Fri. or Sept. 4 (vs. 5) book it. Ok",
            "book it",
            "Not on Fri. or Sept. 4 (vs. 5) book it.",
        ),
    ] {
        assert_eq!(sentences(text, quote), whole, "{text}");
    }
}

#[test]
fn a_heading_counts_for_its_list_and_what_stands_right_under_it() {
    let heading = "We are not doing these this year:";
    let mixer = "The mixer is on the lawn";
    for (text, quote, whole) in [
        // A list.
        ("{}\n- book the gym\n- rent the hall", "book the gym", "{} - book the gym"),
        ("{}\n- book the gym\n- rent the hall", "rent the hall", "{} - rent the hall"),
        ("{}\n\n- book the gym", "book the gym", "{} - book the gym"),
        ("{}\n- the gala\n\n- book the gym", "book the gym", "{} - book the gym"),
        ("{}\n- the gala is\ntoo big", "gala is too big", "{} - the gala is too big"),
        ("{}\n- the gala is\n  too big", "too big", "{} - the gala is too big"),
        // A "no" to an item, on the line below it.
        ("- book the gym\nNot this year", "book the gym", "- book the gym Not this year"),
        ("- a bus?\nNo, too big\n- a van?\nYes", "a bus", "- a bus? No, too big"),
        ("{}\n- a bus\nNo van\n[].", mixer, "[]."),
        // A nested one, and more on one of its items.
        ("{}\n- venues:\n  - book the gym", "book the gym", "{} - venues: - book the gym"),
        ("{}\n- venues:\n  - a bus\n- book the gym", "book the gym", "{} - book the gym"),
        ("- never:\n  - a bus\n- book the gym", "book the gym", "- book the gym"),
        ("{}\n- a bus\n\n  Too big\n- book the gym", "book the gym", "{} - book the gym"),
        // The paragraph right under it.
        ("Ok. **{}**\n\nBook the gym. Bye", "book the gym", "**{}** Book the gym."),
        // Any other paragraph.
        ("{}\n- the gala\n- the retreat\n\n[].", mixer, "[]."),
        ("{}\n- the gala\n- the retreat\n[].", mixer, "[]."),
        ("{}\n- the gala\n\nToo bad.\n\n[].", mixer, "[]."),
        ("{}\n\na DJ\n\n[]", mixer, "[]"),
        // In small letters it can go on with the last item, but the heading isn't about it.
        ("{}\n- the gala\nthe gym is ours", "the gym is ours", "- the gala the gym is ours"),
        ("{}\n- venues:\nthe gym", "the gym", "{} - venues: the gym"),
        ("{}\n- the gala\n\nToo bad.\n\n- []", mixer, "- []"),
        // Two lists.
        (
            "{}\n- a bus\n\nThis we do:\n- book the gym",
            "book the gym",
            "This we do: - book the gym",
        ),
        ("This we do:\n- a bus\n\n{}\n- book the gym", "book the gym", "{} - book the gym"),
    ] {
        let [text, whole] = [text, whole].map(|it| it.replace("{}", heading).replace("[]", mixer));
        assert_eq!(sentences(&text, quote), whole, "{text}");
    }
}

#[test]
fn what_is_too_long_is_cut_between_words() {
    let cut = |text: &str, most| cut_words(text.into(), most);
    assert_eq!(cut("one two three", 13), ("one two three".into(), false));
    assert_eq!(cut("one two three", 12), ("one two ...".into(), true));
    assert_eq!(cut("one two three", 11), ("one two ...".into(), true));
    assert_eq!(cut("one two three", 10), ("one ...".into(), true));
    assert_eq!(cut(&"\u{e4}".repeat(20), 10), ("\u{e4}".repeat(6) + " ...", true));
}

#[test]
fn a_title_of_several_words_is_no_name() {
    let names = ["VP of Design", "Head of Marketing - Maya", "Co-President and Founder Sam"];
    assert_eq!(names.map(|name| first_name(&normal(name)).to_owned()), ["", "maya", "sam"]);
    let names = names.map(Sensitive::from);
    let everyone: Vec<&Sensitive> = names.iter().collect();
    let (text, proof) = ("The date of the fair moves to Friday", "the fair moves to friday");
    assert!(!names_another(text, proof, &[], &everyone));
    assert!(!names_another("Sam and Maya order for all", "sam, maya: order", &[], &everyone));
}

#[test]
fn weekdays_and_months_are_compared_like_numbers() {
    for (text, proof) in [
        ("It moves to Thursday", "it moves to thursday"),
        ("It moves to Thursday", "THURS works"),
        ("Every Friday", "on fridays"),
        ("On Sept 4", "september 4"),
        ("People may march, and they sat in the sun", "they can walk"),
        ("The second one is monthly", "it is"),
        ("They sat there", "on Sun"),
        ("May need a bigger room", "we could need a bigger room"),
        ("May move to the gym", "it could move to the gym"),
    ] {
        assert!(has_days_of(text, proof, &[]), "{text} | {proof}");
    }
    for (text, proof) in [
        ("It moves to Friday", "it moves to thursday"),
        ("On May 4", "on june 4"),
        ("May 4 is the day", "june 4 is the day"),
        ("Moves to May", "it moves"),
        ("May works best for the fair", "june works best for the fair"),
        ("In december", "later"),
    ] {
        assert!(!has_days_of(text, proof, &[]), "{text} | {proof}");
    }
}

#[test]
fn a_day_in_the_name_of_an_event_is_not_compared() {
    let names = ["friday social", "March mixer", "!", "friday", "Mondays"];
    for (text, proof, is_proven) in [
        ("The Friday social moves to Thursday", "it moves to thursday", true),
        ("The Friday social's room", "the gym", true),
        ("The March mixer is in April", "that is in april", true),
        ("The Friday social moves to Friday", "it moves to thursday", false),
        ("The Friday social moves to Friday", "the friday social moves to thursday", false),
        ("The mixer is in March", "the march mixer is in april", false),
        // A name that is only a day.
        ("It moves to Friday", "it moves to thursday", false),
        ("It moves to Monday", "it moves to monday", true),
    ] {
        assert_eq!(has_days_of(text, proof, &names), is_proven, "{text} | {proof}");
    }
}
