use super::*;
use jiff::civil::date;
use proptest::prelude::*;

const TODAY: Date = date(2026, 12, 26);

#[test]
fn money_is_read_strictly() {
    let cases = [
        ("12", 1200),
        ("$12.50", 1250),
        (" $ 1,200.00 ", 120_000),
        ("1200.05", 120_005),
        ("0", 0),
        ("1,000,000", 100_000_000),
    ];
    for (text, cents) in cases {
        assert_eq!(money(text), Some(cents), "{text}");
    }
    let unclear =
        ["", "$", "1,5", "12,50", "1.5", "1.234", "-3", "+3", "12 USD", "1000,000", ".50"];
    for text in unclear.into_iter().chain(["1000000.01", "99999999999999999999", "٣", "1e3"]) {
        assert_eq!(money(text), None, "{text}");
    }
}

proptest! {
    #[test]
    fn what_is_shown_is_read_the_same(cents in 0..=MAX_CENTS) {
        prop_assert_eq!(money(&dollars(cents)), Some(cents));
    }

    #[test]
    fn nothing_typed_breaks_it(text in ".*") {
        let _ = (money(&text), file_type(text.as_bytes()));
        prop_assert!(day(&text, TODAY).is_none_or(|day| day >= TODAY));
    }
}

#[test]
fn days_are_never_in_the_past() {
    for text in ["2027-01-12", "1/12", "1/12/2027", "Jan 12", "january 12th", "Jan 12, 2027"] {
        assert_eq!(day(text, TODAY), Some(date(2027, 1, 12)), "{text}");
    }
    assert_eq!(day("Dec 26", TODAY), Some(TODAY));
    assert_eq!(day("12/31", TODAY), Some(date(2026, 12, 31)));
    for text in ["2026-12-25", "12/25/2026", "13/1", "Feb 30", "Ja 12", "soon", "", "1/12/27"] {
        assert_eq!(day(text, TODAY), None, "{text}");
    }
}

#[test]
fn a_files_type_comes_from_its_bytes() {
    assert_eq!(file_type(b"%PDF-1.7"), Some("application/pdf"));
    assert_eq!(file_type(b"\x89PNG\r\n\x1a\n.."), Some("image/png"));
    assert_eq!(file_type(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
    assert_eq!(file_type(b"RIFF1234WEBPVP8 "), Some("image/webp"));
    assert_eq!(file_type(b"\0\0\0\x18ftypheic"), Some("image/heic"));
    for other in [&b""[..], b"MZ\x90", b"<html>", b"\0\0\0\x18ftypmp42", b"RIFF1234WAVE"] {
        assert_eq!(file_type(other), None);
    }
}
