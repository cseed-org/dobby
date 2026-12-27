use super::*;
use dobby_core::{
    ids::UserId,
    redaction::{Audience, RedactionScope},
};
use std::sync::LazyLock;

static REDACTOR: LazyLock<PatternRedactor> = LazyLock::new(|| PatternRedactor::new().unwrap());
const ASKER: Audience = Audience::Person(UserId::new(1));

/// The text with each finding replaced by its kind.
fn hidden(text: &str) -> String {
    let mut scope = RedactionScope::new(0);
    let sent = scope.redact(&*REDACTOR, text, &[ASKER]).unwrap();
    assert_eq!(scope.restore(sent.as_str(), ASKER).unwrap(), text, "it must come back as it was");
    let mut out = String::new();
    let mut rest = sent.as_str();
    while let Some((before, token)) = rest.split_once("[[") {
        let (token, after) = token.split_once("]]").unwrap();
        out.push_str(before);
        out.push_str(&token.split(':').next().unwrap().to_uppercase());
        rest = after;
    }
    out + rest
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(hidden(text), *expected, "{text}");
    }
}

#[test]
fn emails_are_found_however_they_are_written() {
    check(&[
        ("Mail robin.o'neil+club@mail.example.org.", "Mail EMAIL."),
        ("<robin@example.org>, (sam@example.org)", "<EMAIL>, (EMAIL)"),
        ("mailto:robin@example.org", "mailto:EMAIL"),
        ("zoë@exämple.org", "EMAIL"),
        ("robin [at] example [dot] org", "EMAIL"),
        ("robin(at)example.org", "EMAIL"),
        ("ask robin at example dot org please", "ask EMAIL please"),
        ("robin @ example.org", "EMAIL"),
        // Full-width, and with a zero-width space.
        ("robin＠example．org", "EMAIL"),
        ("ro\u{200B}bin@exam\u{200B}ple.org", "EMAIL"),
        ("robin\\_s@example.org", "EMAIL"),
        ("robin@example。org", "EMAIL"),
        ("robin@example․org", "EMAIL"),
        ("robin@example｡org", "EMAIL"),
        ("robin﹫example.org", "EMAIL"),
    ]);
}

#[test]
fn no_invisible_character_hides_an_email() {
    let ranges = ['\u{200B}'..='\u{200F}', '\u{202A}'..='\u{202E}', '\u{2060}'..='\u{206F}'];
    let single = ['\u{00AD}', '\u{034F}', '\u{061C}', '\u{180E}', '\u{20E3}', '\u{FEFF}'];
    let styles = '\u{FE00}'..='\u{FE0F}';
    for character in ranges.into_iter().flatten().chain(single).chain(styles) {
        let text = format!("ro{character}bin@example.org");
        assert_eq!(hidden(&text), "EMAIL", "{:04X}", u32::from(character));
    }
}

#[test]
fn phone_numbers_are_found_however_they_are_written() {
    check(&[
        ("Call (206) 555-0123.", "Call (PHONE."),
        ("206.555.0123 or 2065550123", "PHONE or PHONE"),
        ("206-555-0123,425-555-0123", "PHONE,PHONE"),
        ("206-555-0123 425-555-0123", "PHONE PHONE"),
        ("+1 206 555 0123 ext. 45", "PHONE"),
        ("1-206-555-0123x45", "PHONE"),
        ("tel:+12065550123", "tel:PHONE"),
        ("+44 20 7946 0958", "PHONE"),
        ("020 7946 0958", "PHONE"),
        ("+49 (0)30 901820", "PHONE"),
        ("206–555–0123", "PHONE"),
        ("206-**555**-0123", "PHONE"),
        ("555-0123", "PHONE"),
        ("２０６-５５５-０１２３", "PHONE"),
        ("206\u{200B}5550123", "PHONE"),
        ("my number2065550123now", "my numberPHONEnow"),
        ("206−555−0123", "PHONE"),
        ("23800138000", "PHONE"),
    ]);
}

#[test]
fn seven_digits_are_a_phone_number_beside_a_word_for_it() {
    check(&[
        ("call me: 5550123", "call me: PHONE"),
        ("555 0123 is my cell", "PHONE is my cell"),
        ("Texting 555 0123, 555 0199", "Texting PHONE, PHONE"),
        ("txt me 5550123", "txt me PHONE"),
        ("ph: 5550123", "ph: PHONE"),
        ("WhatsApp 5550123", "WhatsApp PHONE"),
        ("contact: 555 0123", "contact: PHONE"),
        ("order 5550123, seats 555 0123", "order 5550123, seats 555 0123"),
        (
            "a phone was left in the room that we booked under 5550123",
            "a phone was left in the room \
            that we booked under 5550123",
        ),
    ]);
}

#[test]
fn a_number_does_not_leak_or_vanish_because_of_its_neighbour() {
    check(&[
        ("2026-01-05 206-555-0123", "2026-01-05 PHONE"),
        ("0900 206-555-0123", "0900 PHONE"),
        ("+1 206 555 0123 425 555 0199", "PHONE"),
        ("Robin | +1 206 555 0123 | 425 555 0199", "Robin | PHONE"),
        ("+44 20 7946 0958 020 7946 0959", "PHONE"),
        ("01/05/2026 020 7946 0958", "01/05/2026 PHONE"),
        ("$5000 555-0123", "$5000 PHONE"),
    ]);
}

#[test]
fn card_numbers_are_found_by_their_check_digit() {
    check(&[
        ("4111 1111 1111 1111", "CARD"),
        ("card 4111-1111-1111-1111, 12/28", "card CARD, 12/28"),
        ("3782 822463 10005", "CARD"),
        ("4111111111111111", "CARD"),
        // With the code from the back, and after a date.
        ("4111 1111 1111 1111 123", "CARD 123"),
        ("2026-01-05 4111 1111 1111 1111", "2026-01-05 CARD"),
        // One digit is wrong.
        ("4111 1111 1111 1112", "4111 1111 1111 1112"),
    ]);
}

#[test]
fn discord_ids_are_found_and_times_stay() {
    check(&[
        ("<@123456789012345678> and <@!7>", "DISCORD_ID and DISCORD_ID"),
        ("<@&123456789012345678> in <#123456789012345678>", "DISCORD_ID in DISCORD_ID"),
        ("<:wave:123456789012345678><a:hi:123456789012345678>", "DISCORD_IDDISCORD_ID"),
        ("</event show:123456789012345678>", "DISCORD_ID"),
        ("id 123456789012345678", "id DISCORD_ID"),
        ("due <t:1767225600:R> or <t:1767225600>", "due <t:1767225600:R> or <t:1767225600>"),
        ("<t:1767225600:R> 206-555-0123", "<t:1767225600:R> PHONE"),
    ]);
}

#[test]
fn links_are_found_with_and_without_a_scheme() {
    check(&[
        ("See https://example.org/a?b=c#d.", "See LINK."),
        ("[form](https://example.org/form)!", "[form](LINK)!"),
        ("HTTPS://EXAMPLE.ORG and www.example.org", "LINK and LINK"),
        ("join discord.gg/abc or lu.ma/xyz", "join LINK or LINK"),
        ("example.org, docs.example.com", "LINK, LINK"),
        ("notion://example/page", "LINK"),
        ("http://192.0.2.1:8080/x and 192.0.2.1", "LINK and LINK"),
        ("https://robin:key@example.org/x", "LINK"),
        ("https://discord.com/channels/123456789012345678/123456789012345678", "LINK"),
        ("https://example.org/?to=sam@example.org&tel=2065550123", "LINK"),
        ("sam@example.org/x", "EMAIL"),
        ("exam\u{200B}ple.org", "LINK"),
        ("www.example.museum", "LINK"),
        ("example.org?token=secretvalue", "LINK"),
        ("example.org#secretvalue or example.org:443?k=secretvalue", "LINK or LINK"),
        ("Is it example.org?", "Is it LINK?"),
        ("zoom.us, linktr.ee, example.de, example.me", "LINK, LINK, LINK, LINK"),
    ]);
}

#[test]
fn ordinary_text_stays_as_it_is() {
    for text in [
        "",
        "Move the demo to 2026-12-26 at 10:30, room 105.",
        "12/26/2026, 08-01-2026, 5:30-7:00 pm, 2025-2026",
        "We spent $1,234.56 of $5000 on 120 shirts.",
        "e.g. the README.md, v1.2.3, and/or a.m./p.m.",
        "Thanks.So nice... see @robin and #general",
        "2026-01-05 - 2026-01-09, 2026-01-05 2026-01-09",
        "01-05-2026 10:30, 08-01-2026 10am, 25.12.2026 0900",
        // Each fits only one order of month and day.
        "01-25-2026 0900",
        "25.01.2026 0900",
        "demo @ 5.30, $5 @ 1.50, dinner (at) 5.30",
        "budget $500-1000, $1,500-2000, € 500-1000, 100-2000 people",
        "120\n350\n4000",
        "Look at the poster. Meet at noon!",
        "日本語 émoji 🎉 1️⃣",
        "[brackets] and `code`",
    ] {
        assert_eq!(REDACTOR.find(text), [], "{text}");
    }
}

#[test]
fn a_long_text_is_read_whole() {
    let text = "Nothing to see here, call 206-555-0123 later. ".repeat(2000);
    assert_eq!(REDACTOR.find(&text).len(), 2000);
}

proptest::proptest! {
    #[test]
    fn a_private_value_never_gets_through(
        before in "[a-zé .,:(*🎉\u{200B}$+0-6|/-]{0,12}|2026-01-05|01-05-2026 10:30|0[1-6]00|\\+44 20 [0-6]{8}",
        name in "[a-z][a-z0-9._+-]{0,10}",
        host in "[a-z0-9]{1,8}\\.[a-z]{2,6}",
        // The last four can't be in `before`.
        digits in "[2-9][0-9]{5}[7-9]{4}",
        path in "[a-zA-Z0-9]{4,12}",
        after in "[ .,)*!?🎉\u{200B}]{1,4}",
    ) {
        let phone = format!("({}) {}-{}", &digits[..3], &digits[3..6], &digits[6..]);
        let values = [
            format!("{name}@{host}"),
            phone,
            format!("<@{digits}>"),
            format!("https://{host}/{path}"),
        ];
        let secrets = [&*host, &digits[6..], &digits, &path];
        for (value, secret) in values.iter().zip(secrets) {
            let text = format!("{before} {value}{after}");
            let mut scope = RedactionScope::new(0xFFFF_FFFF);
            let sent = scope.redact(&*REDACTOR, &text, &[ASKER]).unwrap();
            proptest::prop_assert!(!sent.as_str().contains(secret), "{} in {}", secret, sent.as_str());
            proptest::prop_assert_eq!(scope.restore(sent.as_str(), ASKER).unwrap(), text);
        }
    }

    #[test]
    fn any_text_can_be_read(text in "\\PC{0,60}|[<>@#:+0-9a. \u{200B}\u{FF10}-\u{FF19}-]{0,60}") {
        for finding in REDACTOR.find(&text) {
            proptest::prop_assert!(!text.get(finding.range).unwrap().is_empty());
        }
    }
}
