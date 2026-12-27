//! Finds emails, phone and card numbers, Discord IDs and links by their form. It prefers hiding a
//! number too many: the asker gets it back. Names, and values written in a form it doesn't know, stay.
//! `docs/privacy.md` lists the common ones.

use dobby_core::{
    Error, Result,
    redaction::{Finding, PrivateKind, Redactor},
};
use regex::Regex;
use std::{cmp::Reverse, ops::Range};

/// What may stand between two digits of a phone number, Markdown included. No line break.
const GAP: &str = r"[\p{Zs}\t.()*_~|`·•\p{Pd}]{0,4}";
const EMAIL_NAME: &str = r"[\p{L}\p{M}\p{N}!#$%&'*+/=?^_`{|}~.\\-]+";
const LABEL: &str = r"[\p{L}\p{M}\p{N}-]+";
/// The end of an email's host. A letter first, so that `demo @ 5.30` stays a time.
const LAST_LABEL: &str = r"\p{L}[\p{L}\p{M}\p{N}-]+";
/// Only for addresses without `https://` or a path. Endings that are also common words, such as
/// `.so`, would hide text where someone forgot a space.
const ENDINGS: &str = "com|org|net|edu|gov|io|co|app|dev|gg|ai|xyz|info|uk|us|ca|de|ee|me|ly|gle\
                       |link|site|online|tech|club|page";
/// Seven digits without a dash are a phone number only when one of these is this near.
const PHONE_WORDS: &str = "call|text|txt|phone|ph|cell|cellphone|number|mobile|tel|sms|whatsapp|dial\
                           |reach|contact";
const NEAR: usize = 30;

pub struct PatternRedactor {
    links: Regex,
    emails: Regex,
    discord_ids: Regex,
    /// Thirteen digits or more, with at most one space or dash between two of them.
    card_digits: Regex,
    /// With `+` and a country code. How long one is, is not known, so it can run into the next.
    international_phones: Phones,
    /// Ten digits.
    phones: Phones,
    /// Forms that also fit dates and amounts, looked for where neither stands, nor ten digits.
    loose_phones: [Phones; 3],
    /// Seven digits, see [`PHONE_WORDS`].
    short_phones: Phones,
    phone_words: Regex,
    dates: Phones,
    amounts: Regex,
    /// Discord's times, such as `<t:1767225600:R>`. The model needs them.
    times: Regex,
}

impl PatternRedactor {
    pub fn new() -> Result<Self> {
        let links = [
            r"[a-z][a-z0-9+.-]*://[^\s<>]+".to_owned(),
            r"www\.[^\s<>]+".to_owned(),
            format!(r"(?:{LABEL}\.)+\p{{L}}{{2,}}(?::[0-9]+)?/[^\s<>]*"),
            format!(r"(?:{LABEL}\.)+(?:{ENDINGS})\b(?::[0-9]+)?(?:[/?#][^\s<>]*)?"),
            r"\b[0-9]{1,3}(?:\.[0-9]{1,3}){3}\b(?::[0-9]+)?(?:/[^\s<>]*)?".to_owned(),
        ];
        let at = r"\p{Zs}*[\[({<]\p{Zs}*(?:at|@)\p{Zs}*[\])}>]\p{Zs}*";
        let dot = r"(?:\.|\p{Zs}*[\[({<]\p{Zs}*(?:dot|\.)\p{Zs}*[\])}>]\p{Zs}*|\p{Zs}+dot\p{Zs}+)";
        let emails = [
            format!(r"{EMAIL_NAME}@(?:{LABEL}\.)+{LAST_LABEL}"),
            format!(r"{EMAIL_NAME}\p{{Zs}}+@\p{{Zs}}+(?:{LABEL}\.)+{LAST_LABEL}"),
            format!(r"{EMAIL_NAME}{at}(?:{LABEL}{dot})+{LAST_LABEL}"),
            format!(
                r"{EMAIL_NAME}\p{{Zs}}+at\p{{Zs}}+(?:{LABEL}\p{{Zs}}+dot\p{{Zs}}+)+{LAST_LABEL}"
            ),
        ];
        let discord_ids =
            [r"<(?:@[!&]?|#|a?:\w{2,32}:|/[^:<>\n]{1,100}:)\d+>".to_owned(), r"\d{17,}".to_owned()];
        let (year, separator) = ("(?:19|20)[0-9]{2}", r"[/.\p{Pd}]");
        let (month, day) = ("(?:0?[1-9]|1[0-2])", "(?:0?[1-9]|[12][0-9]|3[01])");
        let dates = [
            format!("{year}{separator}{month}{separator}{day}"),
            format!("{month}{separator}{day}{separator}{year}"),
            format!("{day}{separator}{month}{separator}{year}"),
        ];
        Ok(Self {
            links: pattern(&links.join("|"))?,
            emails: pattern(&emails.join("|"))?,
            discord_ids: pattern(&discord_ids.join("|"))?,
            card_digits: pattern(r"[0-9](?:[\p{Zs}\p{Pd}]?[0-9]){12,}")?,
            international_phones: Phones::new(&format!(r"\+{GAP}\d(?:{GAP}\d){{6,14}}"))?,
            phones: Phones::new(&format!(r"(?:1{GAP})?\d{{3}}{GAP}\d{{3}}{GAP}\d{{4}}"))?,
            loose_phones: [
                Phones::new(&format!(r"0\d(?:{GAP}\d){{7,10}}"))?,
                Phones::new(r"[2-9]\d{2}[.\p{Pd}]\d{4}")?,
                Phones::new(r"\d{11,16}")?,
            ],
            short_phones: Phones::new(r"[2-9]\d{2}\p{Zs}?\d{4}")?,
            phone_words: pattern(&format!(r"\b(?:{PHONE_WORDS})(?:s|ed|ing)?\b"))?,
            dates: Phones(pattern(&format!(r"(?:^|[^\d+])({})(?:\D|$)", dates.join("|")))?),
            amounts: pattern(r"\p{Sc}\p{Zs}?[0-9][0-9,]*(?:\.[0-9]{1,2})?")?,
            times: pattern(r"<t:-?[0-9]+(?::[a-z])?>")?,
        })
    }

    fn find_numbers(&self, text: &str, found: &mut Found) {
        let text = blank(text, self.times.find_iter(text).map(|time| time.range()));
        let mut without_dates = blank(&text, self.dates.find(&text));
        for card in self.card_digits.find_iter(&without_dates) {
            for range in cards(card.as_str()) {
                found.add(card.start() + range.start..card.start() + range.end, PrivateKind::Card);
            }
        }
        for phone in self.international_phones.find(&text) {
            found.add(phone, PrivateKind::Phone);
        }
        let phones: Vec<_> = self.phones.find(&text).collect();
        without_dates = blank(&without_dates, phones.iter().cloned());
        phones.into_iter().for_each(|phone| found.add(phone, PrivateKind::Phone));
        let rest =
            blank(&without_dates, self.amounts.find_iter(&without_dates).map(|it| it.range()));
        for phone in self.loose_phones.iter().flat_map(|form| form.find(&rest)) {
            found.add(phone, PrivateKind::Phone);
        }
        for phone in self.short_phones.find(&rest) {
            if self.phone_words.is_match(around(&text, &phone)) {
                found.add(phone, PrivateKind::Phone);
            }
        }
    }
}

impl Redactor for PatternRedactor {
    fn find(&self, text: &str) -> Vec<Finding> {
        let plain = Plain::of(text);
        let mut found = Found::default();
        for link in self.links.find_iter(&plain.text) {
            // The end of a sentence or of Markdown is not part of the address.
            let address = link.as_str().trim_end_matches(is_closing);
            found.add(link.start()..link.start() + address.len(), PrivateKind::Link);
        }
        for email in self.emails.find_iter(&plain.text) {
            found.add(email.range(), PrivateKind::Email);
        }
        for id in self.discord_ids.find_iter(&plain.text) {
            found.add(id.range(), PrivateKind::DiscordId);
        }
        self.find_numbers(&plain.text, &mut found);
        found.outermost().into_iter().map(|finding| plain.locate(finding)).collect()
    }
}

/// One form of a number. Group 1 is the number: the character on each side must not be a digit.
struct Phones(Regex);

impl Phones {
    fn new(form: &str) -> Result<Self> {
        let extension = r"(?:\p{Zs}*(?:extension|ext\.?|x)\p{Zs}*\d{1,6})?";
        pattern(&format!(r"(?:^|\D)({form}{extension})(?:\D|$)")).map(Self)
    }

    /// Also those that overlap: a match can begin in some other number and end inside this one.
    fn find(&self, text: &str) -> impl Iterator<Item = Range<usize>> {
        let mut from = 0;
        std::iter::from_fn(move || {
            let number = self.0.captures_at(text, from)?.get(1)?;
            from = number.start() + number.as_str().chars().next().map_or(1, char::len_utf8);
            Some(number.range())
        })
    }
}

/// The card numbers in digits with single spaces or dashes between them: 13 to 19 digits, from the
/// start of a group to the end of one, whose last digit is the right check digit.
fn cards(text: &str) -> Vec<Range<usize>> {
    let digits: Vec<(usize, u32)> = text
        .char_indices()
        .filter_map(|(at, character)| Some((at, character.to_digit(10)?)))
        .collect();
    let is_joined = |second: usize| {
        second > 0 && second < digits.len() && digits[second].0 == digits[second - 1].0 + 1
    };
    let mut found = vec![];
    for start in (0..digits.len()).filter(|start| !is_joined(*start)) {
        for end in (start + 13..=start + 19).filter(|end| *end <= digits.len() && !is_joined(*end))
        {
            if has_check_digit(&digits[start..end]) {
                found.push(digits[start].0..digits[end - 1].0 + 1);
            }
        }
    }
    found
}

/// Luhn's rule: every second digit from the right counts double.
fn has_check_digit(digits: &[(usize, u32)]) -> bool {
    let value = |(place, (_, digit)): (usize, &(usize, u32))| match place % 2 {
        0 => *digit,
        _ => digit * 2 / 10 + digit * 2 % 10,
    };
    digits.iter().rev().enumerate().map(value).sum::<u32>() % 10 == 0
}

/// The same text, as long as before, with letters in these places.
fn blank(text: &str, places: impl Iterator<Item = Range<usize>>) -> String {
    let mut bytes = text.as_bytes().to_vec();
    places.for_each(|place| bytes[place].fill(b'x'));
    // Each place is whole characters, so this is still valid.
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The place and the characters near it.
fn around<'a>(text: &'a str, place: &Range<usize>) -> &'a str {
    let before = text[..place.start].char_indices().rev().take(NEAR).last();
    let after = text[place.end..].char_indices().nth(NEAR);
    let start = before.map_or(place.start, |(at, _)| at);
    &text[start..after.map_or(text.len(), |(at, _)| place.end + at)]
}

fn pattern(pattern: &str) -> Result<Regex> {
    Regex::new(&format!("(?i:{pattern})"))
        .map_err(|error| Error::internal("preparing the redactor").caused_by(error))
}

fn is_closing(character: char) -> bool {
    ".,;:!?)]}'\"*_~|`".contains(character)
}

/// Findings, first the kinds that win when two are the same.
#[derive(Default)]
struct Found(Vec<Finding>);

impl Found {
    fn add(&mut self, range: Range<usize>, kind: PrivateKind) {
        if !range.is_empty() {
            self.0.push(Finding { range, kind });
        }
    }

    /// Without those inside another: the ID in a link is not a phone number.
    fn outermost(mut self) -> Vec<Finding> {
        self.0.sort_by_key(|finding| (finding.range.start, Reverse(finding.range.end)));
        let mut end = 0;
        self.0.retain(|finding| {
            let is_new = finding.range.end > end;
            end = end.max(finding.range.end);
            is_new
        });
        self.0
    }
}

/// The text as a reader sees it: without invisible characters, and with ordinary letters for
/// full-width ones. Otherwise a stray character would hide an address from the patterns.
struct Plain {
    text: String,
    /// For each byte of `text`, where its character is in the original.
    origins: Vec<Range<usize>>,
}

impl Plain {
    fn of(original: &str) -> Self {
        let mut plain = Self {
            text: String::with_capacity(original.len()),
            origins: Vec::with_capacity(original.len()),
        };
        for (at, character) in original.char_indices() {
            let Some(shown) = as_shown(character) else { continue };
            plain.text.push(shown);
            plain.origins.resize(plain.text.len(), at..at + character.len_utf8());
        }
        plain
    }

    /// The same finding in the original. Invisible characters inside it are hidden with it.
    fn locate(&self, Finding { range, kind }: Finding) -> Finding {
        let start = self.origins[range.start].start;
        let end = self.origins[range.end - 1].end;
        Finding { range: start..end, kind }
    }
}

fn as_shown(character: char) -> Option<char> {
    match character {
        '\u{00AD}'
        | '\u{034F}'
        | '\u{061C}'
        | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{20E3}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}' => None,
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(character) - 0xFEE0),
        '\u{2024}' | '\u{3002}' | '\u{FF61}' => Some('.'),
        '\u{FE6B}' => Some('@'),
        // The minus sign.
        '\u{2212}' => Some('-'),
        _ => Some(character),
    }
}

#[cfg(test)]
mod tests;
