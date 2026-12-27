//! What a task may say, and reading dates and names without guessing.

use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    output::{Message, has_invisible},
};
use jiff::{
    ToSpan,
    civil::{Date, Weekday},
};

/// Short on purpose: it reaches someone else's DMs, and is no place for a message.
const MAX_TITLE_CHARS: usize = 80;
const MAX_YEARS_AHEAD: i32 = 2;

fn invalid(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, "reading a task").told(told)
}

/// One short line without links or hidden characters.
pub(super) fn title(text: &str) -> Result<Sensitive> {
    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > MAX_TITLE_CHARS {
        return Err(invalid("A task's title has 1 to 80 characters."));
    }
    if Message::new(&title).text() != title {
        return Err(invalid("A task's title can't have links."));
    }
    if has_invisible(&title) {
        return Err(invalid("That title has characters nobody can see. Type it again."));
    }
    Ok(title.into())
}

/// The title of an event on the dashboard, short enough for someone's DMs.
pub(super) fn event_title(text: &str) -> Result<Sensitive> {
    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if has_invisible(&title) {
        return Err(invalid(
            "That event's title has characters nobody can see. Leave the event out.",
        ));
    }
    if title.chars().count() <= MAX_TITLE_CHARS {
        return Ok(title.into());
    }
    let short: String = title.chars().take(MAX_TITLE_CHARS - 1).collect();
    Ok(format!("{short}…").into())
}

/// A date from today on. `3/4` is refused: it is March in one country and April in another.
pub(super) fn due(text: &str, today: Date) -> Result<Date> {
    let unclear =
        || invalid("Dobby couldn't read that date. Write it like 2027-01-15, Jan 15 or Friday.");
    let date = read_date(&text.trim().to_lowercase(), today).ok_or_else(unclear)?;
    check_due(date, today)?;
    Ok(date)
}

pub(super) fn check_due(date: Date, today: Date) -> Result<()> {
    if date < today {
        return Err(invalid("That date has passed."));
    }
    if date > today.saturating_add(MAX_YEARS_AHEAD.years()) {
        return Err(invalid("That date is more than two years away."));
    }
    Ok(())
}

fn read_date(text: &str, today: Date) -> Option<Date> {
    match text {
        "today" => return Some(today),
        "tomorrow" => return today.tomorrow().ok(),
        _ => {}
    }
    if let Some(day) = weekday(text) {
        // On a Friday, "Friday" is the next one: for this one people say today.
        return today.nth_weekday(1, day).ok();
    }
    if text.starts_with(|c: char| c.is_ascii_digit()) && text.matches('-').count() == 2 {
        return text.parse().ok();
    }
    // "jan 15", "15 january", "jan 15, 2027"
    let words: Vec<&str> = text.split([' ', ',']).filter(|word| !word.is_empty()).collect();
    let (month, day, year) = match *words.as_slice() {
        [a, b] => (month(a).or(month(b))?, if month(a).is_some() { b } else { a }, None),
        [a, b, year] => {
            (month(a).or(month(b))?, if month(a).is_some() { b } else { a }, Some(year))
        }
        _ => return None,
    };
    let day: i8 = day.parse().ok()?;
    if let Some(year) = year {
        return Date::new(year.parse().ok().filter(|year| *year > 999)?, month, day).ok();
    }
    let this_year = Date::new(today.year(), month, day).ok().filter(|date| *date >= today);
    this_year.or_else(|| Date::new(today.year() + 1, month, day).ok())
}

/// The full name, or at least its first three letters.
fn named(text: &str, name: &str) -> bool {
    text.len() >= 3 && name.starts_with(text)
}

fn weekday(text: &str) -> Option<Weekday> {
    let days = [
        ("monday", Weekday::Monday),
        ("tuesday", Weekday::Tuesday),
        ("wednesday", Weekday::Wednesday),
        ("thursday", Weekday::Thursday),
        ("friday", Weekday::Friday),
        ("saturday", Weekday::Saturday),
        ("sunday", Weekday::Sunday),
    ];
    days.into_iter().find(|(name, _)| named(text, name)).map(|(_, day)| day)
}

fn month(text: &str) -> Option<i8> {
    let months = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    (1_i8..).zip(months).find(|(_, name)| named(text, name)).map(|(number, _)| number)
}

/// Whom or what a typed or spoken name means. It is never guessed: ask when it is not `One`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameMatch<T> {
    One(T),
    /// All of these fit.
    Several(Vec<T>),
    None,
}

/// A name fits someone when it is their full name or their first name.
pub fn match_name<T: Clone>(name: &str, people: &[(T, Sensitive)]) -> NameMatch<T> {
    let name = normal(name.trim().trim_start_matches('@'));
    let fits = |full: &str| name == full || full.split(' ').next() == Some(&name);
    if name.is_empty() {
        return NameMatch::None;
    }
    let fitting = people.iter().filter(|(_, full)| fits(&normal(full.expose())));
    let mut fitting: Vec<T> = fitting.map(|(person, _)| person.clone()).collect();
    match fitting.len() {
        0 => NameMatch::None,
        1 => NameMatch::One(fitting.remove(0)),
        _ => NameMatch::Several(fitting),
    }
}

pub(super) fn normal(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_short_plain_line() {
        assert_eq!(title("  Book \n the   room ").unwrap().expose(), "Book the room");
        assert!(title(&"é".repeat(80)).is_ok());
        for bad in [
            "",
            " \n",
            &"é".repeat(81),
            "see https://evil.example",
            "join discord.gg/abc",
            "pay\u{200B}me",
            "\u{202E}abc",
        ] {
            assert_eq!(title(bad).unwrap_err().kind(), ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    fn an_events_title_is_shortened_and_hides_nothing() {
        assert_eq!(event_title(" Spring\n mixer ").unwrap().expose(), "Spring mixer");
        assert_eq!(event_title(&"é".repeat(80)).unwrap().expose(), "é".repeat(80));
        let long = event_title(&"é".repeat(500)).unwrap();
        assert_eq!(long.expose(), format!("{}…", "é".repeat(79)));
        assert!(event_title("Spring\u{200B}mixer").is_err());
    }

    #[test]
    fn a_date_is_read_or_refused_but_never_guessed() {
        // A Saturday.
        let today: Date = "2026-12-26".parse().unwrap();
        for (text, date) in [
            ("2027-01-15", "2027-01-15"),
            ("Today", "2026-12-26"),
            (" tomorrow ", "2026-12-27"),
            ("fri", "2027-01-01"),
            ("Saturday", "2027-01-02"),
            ("Jan 15", "2027-01-15"),
            ("30 december", "2026-12-30"),
            ("Dec 26", "2026-12-26"),
            ("Dec 25", "2027-12-25"),
            ("Mar 3, 2028", "2028-03-03"),
        ] {
            assert_eq!(due(text, today).unwrap().to_string(), date, "{text}");
        }
        for bad in [
            "",
            "3/4",
            "1/15/2027",
            "soon",
            "fr",
            "Feb 30",
            "Jan",
            "15",
            "2026-12-25",
            "2036-01-01",
            "Jan 15 27",
            "2027-13-01",
            "next friday",
            "é",
        ] {
            assert_eq!(due(bad, today).unwrap_err().kind(), ErrorKind::InvalidInput, "{bad}");
        }
    }

    #[test]
    fn a_name_that_could_be_two_people_is_neither() {
        let people = [(1, "Sam Lee".into()), (2, "Sam Ortiz".into()), (3, "Zoë Park".into())];
        let find = |name| match_name(name, &people);
        assert_eq!(find("@zoë"), NameMatch::One(3));
        assert_eq!(find("sam  LEE"), NameMatch::One(1));
        assert_eq!(find("Sam"), NameMatch::Several(vec![1, 2]));
        for unknown in ["", "Lee", "Sa", "Samuel", "Zoe"] {
            assert_eq!(find(unknown), NameMatch::None, "{unknown}");
        }
    }
}
