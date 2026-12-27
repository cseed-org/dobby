//! Finds emails, phone numbers, Discord IDs and links by their form. It prefers hiding a number too
//! many: the asker gets it back. Names, and values written in a form it doesn't know, stay.

use dobby_core::{
    Error, Result,
    redaction::{Finding, PrivateKind, Redactor},
};
use regex::Regex;
use std::ops::Range;

/// What may stand between two digits of a phone number, Markdown included. No line break.
const GAP: &str = r"[\p{Zs}\t.()*_~|`·•\p{Pd}]{0,4}";
const EMAIL_NAME: &str = r"[\p{L}\p{M}\p{N}!#$%&'*+/=?^_`{|}~.\\-]+";
const LABEL: &str = r"[\p{L}\p{M}\p{N}-]+";
/// Only for addresses without `https://` or a path. Endings that are also words, such as `.me`,
/// would hide text where someone forgot a space.
const ENDINGS: &str = "com|org|net|edu|gov|io|co|app|dev|gg|ai|xyz|info|uk|ca|ly|gle|link|site\
                       |online|tech|club|page";

pub struct PatternRedactor {
    links: Regex,
    emails: Regex,
    discord_ids: Regex,
    /// The number is group 1, because the character on each side must not be a digit.
    phones: Regex,
    /// Discord's times, such as `<t:1767225600:R>`. The model needs them.
    times: Regex,
}

impl PatternRedactor {
    pub fn new() -> Result<Self> {
        let links = [
            r"[a-z][a-z0-9+.-]*://[^\s<>]+".to_owned(),
            r"www\.[^\s<>]+".to_owned(),
            format!(r"(?:{LABEL}\.)+\p{{L}}{{2,}}(?::[0-9]+)?/[^\s<>]*"),
            format!(r"(?:{LABEL}\.)+(?:{ENDINGS})\b"),
            r"\b[0-9]{1,3}(?:\.[0-9]{1,3}){3}\b(?::[0-9]+)?(?:/[^\s<>]*)?".to_owned(),
        ];
        let at = r"\p{Zs}*[\[({<]\p{Zs}*(?:at|@)\p{Zs}*[\])}>]\p{Zs}*";
        let dot = r"(?:\.|\p{Zs}*[\[({<]\p{Zs}*(?:dot|\.)\p{Zs}*[\])}>]\p{Zs}*|\p{Zs}+dot\p{Zs}+)";
        let emails = [
            format!(r"{EMAIL_NAME}@{LABEL}(?:\.{LABEL})+"),
            format!(r"{EMAIL_NAME}\p{{Zs}}+@\p{{Zs}}+{LABEL}(?:\.{LABEL})+"),
            format!(r"{EMAIL_NAME}{at}{LABEL}(?:{dot}{LABEL})+"),
            format!(r"{EMAIL_NAME}\p{{Zs}}+at\p{{Zs}}+{LABEL}(?:\p{{Zs}}+dot\p{{Zs}}+{LABEL})+"),
        ];
        let discord_ids =
            [r"<(?:@[!&]?|#|a?:\w{2,32}:|/[^:<>\n]{1,100}:)\d+>".to_owned(), r"\d{17,}".to_owned()];
        let phones = [
            format!(r"\+{GAP}\d(?:{GAP}\d){{6,14}}"),
            format!(r"(?:1{GAP})?\d{{3}}{GAP}\d{{3}}{GAP}\d{{4}}"),
            format!(r"0\d(?:{GAP}\d){{7,10}}"),
            r"\d{3}[.\p{Pd}]\d{4}".to_owned(),
            r"\d{11,16}".to_owned(),
        ];
        let phones = format!(
            r"(?:^|\D)((?:{})(?:\p{{Zs}}*(?:extension|ext\.?|x)\p{{Zs}}*\d{{1,6}})?)(?:\D|$)",
            phones.join("|")
        );
        Ok(Self {
            links: pattern(&links.join("|"))?,
            emails: pattern(&emails.join("|"))?,
            discord_ids: pattern(&discord_ids.join("|"))?,
            phones: pattern(&phones)?,
            times: pattern(r"<t:-?[0-9]+(?::[a-z])?>")?,
        })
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
        let times: Vec<_> = self.times.find_iter(&plain.text).map(|time| time.range()).collect();
        let mut from = 0;
        while let Some(phone) =
            self.phones.captures_at(&plain.text, from).and_then(|groups| groups.get(1))
        {
            // The character after it may also be the one before the next number.
            from = phone.end();
            if !times.iter().any(|time| contains(time, &phone.range())) {
                found.add(phone.range(), PrivateKind::Phone);
            }
        }
        found.0.into_iter().map(|finding| plain.locate(finding)).collect()
    }
}

fn pattern(pattern: &str) -> Result<Regex> {
    Regex::new(&format!("(?i){pattern}"))
        .map_err(|error| Error::internal("preparing the redactor").caused_by(error))
}

fn is_closing(character: char) -> bool {
    ".,;:!?)]}'\"*_~|`".contains(character)
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// Findings that are not part of an earlier one: the ID in a link is not a phone number.
#[derive(Default)]
struct Found(Vec<Finding>);

impl Found {
    fn add(&mut self, range: Range<usize>, kind: PrivateKind) {
        if !range.is_empty() && !self.0.iter().any(|finding| contains(&finding.range, &range)) {
            self.0.push(Finding { range, kind });
        }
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
        _ => Some(character),
    }
}

#[cfg(test)]
mod tests;
