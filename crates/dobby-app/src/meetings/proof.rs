//! Whether a text says only what its proof says: the same names and numbers, and not the opposite.

use super::about::normal;
use dobby_core::{Sensitive, ids::UserId};

/// No names, but often at the start of one.
const NO_NAMES: [&str; 8] = ["the", "a", "an", "our", "my", "dr", "mr", "ms"];
/// What people do in the club. Many have it in front of their name, and every meeting has these words.
const TITLES: [&str; 34] = [
    "event",
    "events",
    "design",
    "president",
    "vp",
    "vice",
    "co-president",
    "lead",
    "co-lead",
    "head",
    "chair",
    "treasurer",
    "secretary",
    "officer",
    "director",
    "manager",
    "coordinator",
    "founder",
    "captain",
    "marketing",
    "finance",
    "outreach",
    "tech",
    "social",
    "media",
    "program",
    "project",
    "club",
    "team",
    "member",
    "mentor",
    "admin",
    "alumni",
    "advisor",
];
/// First names that are words too: they count only with a capital letter.
const WORDS_TOO: [&str; 10] =
    ["will", "may", "can", "mark", "art", "hope", "bill", "grant", "chase", "drew"];
/// Beside all words that end in "n't".
const NEGATIONS: [&str; 23] = [
    "no", "not", "never", "none", "nobody", "nothing", "without", "cannot", "dont", "cant", "wont",
    "isnt", "arent", "doesnt", "didnt", "shouldnt", "wasnt", "werent", "wouldnt", "couldnt",
    "havent", "hasnt", "hadnt",
];

/// Whether the words stand there in this order, as whole words. "Don" isn't in "don't".
pub fn has_words(text: &str, words: &str) -> bool {
    let is_part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let goes_on = |rest: &str| {
        let not =
            rest.strip_prefix(['\'', '\u{2019}']).and_then(|rest| rest.strip_prefix(['t', 'T']));
        is_part(rest.chars().next()) || not.is_some_and(|rest| !is_part(rest.chars().next()))
    };
    !words.is_empty()
        && text.match_indices(words).any(|(at, _)| {
            !is_part(text[..at].chars().next_back()) && !goes_on(&text[at + words.len()..])
        })
}

/// What people call somebody with this name, which is in small letters: "maya" for "event lead maya". Empty if
/// it is only a title.
pub fn first_name(name: &str) -> &str {
    let words = name.split(' ').map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()));
    let mut names =
        words.filter(|word| !word.is_empty() && !NO_NAMES.contains(word) && !TITLES.contains(word));
    names.next().unwrap_or_default()
}

/// Which speakers are mentioned in it. Discord's text has only their IDs.
pub fn mentioned<'a>(
    text: &str,
    speakers: &[(&'a Sensitive, Option<UserId>)],
) -> Vec<&'a Sensitive> {
    let is_in = |id: UserId| mentions(id).iter().any(|mention| text.contains(mention));
    speakers.iter().filter(|(_, id)| id.is_some_and(is_in)).map(|(name, _)| *name).collect()
}

/// With their names in place of the mentions.
pub fn with_names(text: &str, speakers: &[(&Sensitive, Option<UserId>)]) -> String {
    let mut text = text.to_owned();
    for (name, id) in speakers {
        for mention in id.iter().flat_map(|id| mentions(*id)) {
            text = text.replace(&mention, name.expose());
        }
    }
    text
}

fn mentions(id: UserId) -> [String; 2] {
    [format!("<@{}>", id.get()), format!("<@!{}>", id.get())]
}

/// Whether the text names somebody from the meeting whom its proof doesn't name, and who didn't write it. "I"
/// stands for the writer.
pub fn names_another(
    text: &str,
    proof: &str,
    writers: &[&Sensitive],
    everyone: &[&Sensitive],
) -> bool {
    let writers: Vec<String> = writers.iter().map(|name| normal(name.expose())).collect();
    let lower = normal(text);
    let says = |name: &str| {
        if WORDS_TOO.contains(&name) {
            let capital: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
            has_words(text, &(capital + name.get(1..).unwrap_or_default()))
        } else {
            has_words(&lower, name)
        }
    };
    everyone.iter().any(|name| {
        let full = normal(name.expose());
        let short = first_name(&full);
        let is_full = full.contains(' ') && has_words(&lower, &full);
        let is_known = has_words(proof, &full)
            || has_words(proof, short)
            || writers.contains(&full)
            // Two people can share a first name.
            || !is_full && writers.iter().any(|writer| first_name(writer) == short);
        (is_full || says(short)) && !is_known
    })
}

/// Whether each number in the text also stands in its proof: a wrong amount or date does the most harm.
pub fn has_numbers_of(text: &str, proof: &str) -> bool {
    let (written, said) = (numbers(text), numbers(proof));
    // "1,2,3" is "1, 2 and 3" if all of them are there. One alone would be a part of a number.
    let has_all = |all: &[Number], of: &Number| {
        of.parts.iter().all(|part| all.iter().any(|one| one.is_only(part)))
    };
    written.iter().all(|number| {
        said.iter().any(|known| {
            number.is(known)
                || number.is_day_of(known)
                || known.can_be_several()
                    && known.parts.iter().any(|part| number.is_only(part))
                    && has_all(&written, known)
        }) || number.is_list() && has_all(&said, number)
    })
}

/// A number whole, or what is written like one: 6:30, 4/11 or 1,2,3.
struct Number {
    parts: Vec<String>,
    /// What stands between them.
    marks: Vec<char>,
}

impl Number {
    fn is_only(&self, part: &str) -> bool {
        matches!(&self.parts[..], [only] if only == part)
    }

    /// 6.30 is 6:30 and 4.11 is 4/11, but the time 4:11 isn't the date 4/11.
    fn is(&self, other: &Self) -> bool {
        let is_same = |(one, other): (&char, &char)| {
            one == other || (*one != '/' && *other != '/') || *one == '.' || *other == '.'
        };
        self.parts == other.parts && self.marks.iter().zip(&other.marks).all(is_same)
    }

    /// 5/3 is said with 5/3/2027. The other way round, nobody said the year.
    fn is_day_of(&self, date: &Self) -> bool {
        let ([day, month, year], [mark, other]) = (&date.parts[..], &date.marks[..]) else {
            return false;
        };
        let day = Self { parts: vec![day.clone(), month.clone()], marks: vec![*mark] };
        "/.".contains(*mark) && mark == other && matches!(year.len(), 2 | 4) && self.is(&day)
    }

    fn can_be_several(&self) -> bool {
        self.marks.len() > 1 || self.marks.contains(&'/')
    }

    fn is_list(&self) -> bool {
        self.marks.len() > 1 && self.marks.iter().all(|mark| *mark == ',')
    }
}

/// In one spelling: 1,200 is 1200, and 6:00 is 6.
fn numbers(text: &str) -> Vec<Number> {
    let chars: Vec<char> = text.chars().collect();
    let is_digit = |index: usize| chars.get(index).is_some_and(char::is_ascii_digit);
    let mut found: Vec<Number> = Vec::new();
    // Whether the last one can go on.
    let mut is_open = false;
    for (index, c) in chars.iter().enumerate() {
        let is_inside = is_open && is_digit(index + 1);
        let is_thousand = (index + 1..index + 4).all(is_digit) && !is_digit(index + 4);
        match (c, found.last_mut()) {
            ('0'..='9', Some(number)) if is_open => {
                if let Some(part) = number.parts.last_mut() {
                    part.push(*c);
                }
            }
            ('0'..='9', _) => {
                found.push(Number { parts: vec![c.to_string()], marks: vec![] });
                is_open = true;
            }
            (',', _) if is_inside && is_thousand => {}
            (',' | '.' | ':' | '/', Some(number)) if is_inside => {
                number.marks.push(*c);
                number.parts.push(String::new());
            }
            _ => is_open = false,
        }
    }
    for number in &mut found {
        let is_full = number.parts.last().is_some_and(|part| part == "00");
        if is_full && number.marks.last().is_some_and(|mark| *mark != '/') {
            number.parts.pop();
            number.marks.pop();
        }
    }
    found
}

/// Whether it says that something is not so.
pub fn is_negated(text: &str) -> bool {
    let text = normal(text).replace('\u{2019}', "'");
    let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '\'');
    words.any(|word| word.ends_with("n't") || NEGATIONS.contains(&word))
}

#[cfg(test)]
mod tests;
