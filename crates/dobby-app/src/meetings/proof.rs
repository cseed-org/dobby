//! Whether a text says only what its proof says: the same names and numbers, and not the opposite.

use super::about::normal;
use dobby_core::{Sensitive, ids::UserId};

/// No names, but often in one.
const NO_NAMES: [&str; 14] =
    ["the", "a", "an", "our", "my", "dr", "mr", "ms", "of", "and", "for", "in", "at", "to"];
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
/// The weekdays and months, each with its short forms.
const DAYS: [&[&str]; 19] = [
    &["monday", "mon"],
    &["tuesday", "tue", "tues"],
    &["wednesday", "wed"],
    &["thursday", "thu", "thur", "thurs"],
    &["friday", "fri"],
    &["saturday", "sat"],
    &["sunday", "sun"],
    &["january", "jan"],
    &["february", "feb"],
    &["march", "mar"],
    &["april", "apr"],
    &["may"],
    &["june", "jun"],
    &["july", "jul"],
    &["august", "aug"],
    &["september", "sep", "sept"],
    &["october", "oct"],
    &["november", "nov"],
    &["december", "dec"],
];
const WORDS_LIKE_DAYS: [&str; 7] = ["may", "march", "mar", "sat", "sun", "mon", "wed"];
/// What follows "May" at the start of a statement when it is no month.
const AFTER_MAY: [&str; 18] = [
    "need", "be", "have", "not", "also", "still", "only", "take", "cost", "require", "want", "get",
    "move", "change", "go", "start", "happen", "cancel",
];
/// Words that end in a full stop without ending their sentence, beside the short [`DAYS`].
const SHORT: [&str; 7] = ["dr", "mr", "mrs", "ms", "st", "vs", "prof"];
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

/// Whether each weekday and month in the text also stands in its proof, as the numbers do. The names of events
/// don't count on either side: the Friday social can be on a Thursday.
pub fn has_days_of(text: &str, proof: &str, names: &[&str]) -> bool {
    let (mut text, mut proof) = (words(text), words(proof));
    // "May need a bigger room" says no month, but "May 5" and "May works best" do.
    if let ["May", next, ..] = text[..]
        && AFTER_MAY.contains(&&*next.to_lowercase())
    {
        text.remove(0);
    }
    for name in names {
        take_out(&mut text, name);
        take_out(&mut proof, name);
    }
    let said = days(&proof, false);
    days(&text, true).iter().all(|day| said.contains(day))
}

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphabetic()).filter(|word| !word.is_empty()).collect()
}

fn take_out(all: &mut Vec<&str>, name: &str) {
    let name = words(name);
    // One that is nothing but a day says when it is. This is also true for an empty one.
    if days(&name, false).len() == name.len() {
        return;
    }
    let name: Vec<String> = name.into_iter().map(str::to_lowercase).collect();
    let is_name =
        |some: &[&str]| some.iter().zip(&name).all(|(one, other)| one.to_lowercase() == *other);
    while let Some(at) = all.windows(name.len()).position(is_name) {
        all.drain(at..at + name.len());
    }
}

/// The number of each of them in [`DAYS`]. `is_strict` takes a word like "may" for a month only with a capital
/// letter.
fn days(words: &[&str], is_strict: bool) -> Vec<usize> {
    let day = |word: &&str| {
        let lower = word.to_lowercase();
        let is_word = is_strict && !word.starts_with(char::is_uppercase);
        if is_word && WORDS_LIKE_DAYS.contains(&&*lower) {
            return None;
        }
        // On Fridays too.
        let one = lower.strip_suffix('s').unwrap_or(&lower);
        DAYS.iter().position(|forms| forms.contains(&&*lower) || forms.contains(&one))
    };
    words.iter().filter_map(day).collect()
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

/// The whole sentences that the quote stands in: a "not" can be in another part. With the headings of the list
/// they are in, or the one right above their paragraph. All of the text if the quote isn't found.
///
/// How people write lists has no end. Add no case here that no real meeting had.
pub fn sentences(text: &str, quote: &str) -> String {
    // Each word with the number of its sentence, and for each sentence the numbers of its headings.
    let (mut words, mut above, mut was_empty) = (Vec::new(), vec![Vec::new()], false);
    // The headings that still count, each with how deep it stands.
    let mut headings: Vec<(usize, usize)> = Vec::new();
    // Whether the line before was one, and how far the item before is indented.
    let (mut is_under, mut item): (bool, Option<usize>) = (false, None);
    // The numbers of the words that can go on with a list's last item, or have nothing to do with the list.
    let mut loose: Vec<usize> = Vec::new();
    for line in text.lines() {
        let mut in_line = line.split_whitespace().peekable();
        let Some(first) = in_line.peek() else {
            was_empty = true;
            continue;
        };
        let is_item = is_list_mark(first);
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        let depth = 2 * indent + usize::from(is_item);
        // A line can go on with the sentence before it, but not the next one of a list. What follows a list with
        // a capital letter is no part of it, unless it says "no" to the last item.
        let is_below = !is_item && item.is_some_and(|item| indent <= item);
        let is_after = is_below && first.starts_with(char::is_uppercase) && !is_negated(first);
        let is_loose = is_below && !was_empty && !is_after && !is_under;
        if was_empty || is_item || is_after {
            let is_in_list = is_item || item.is_some() && indent > 0;
            if !is_in_list {
                item = None;
                // Only what stands right under a heading belongs to it.
                if !is_under {
                    headings.clear();
                }
            }
            let over = headings.iter().filter(|(other, _)| !is_in_list || *other < depth);
            above.push(over.map(|(_, sentence)| *sentence).collect());
        }
        if is_item {
            item = Some(indent);
        }
        was_empty = false;
        for word in in_line {
            if is_loose {
                loose.push(words.len());
            }
            words.push((word, above.len() - 1));
            if ends_sentence(word) {
                above.push(above.last().cloned().unwrap_or_default());
            }
        }
        let heading = words.last().filter(|(word, _)| without_marks(word).ends_with(':'));
        is_under = heading.is_some();
        if let Some((_, sentence)) = heading {
            headings.retain(|(other, _)| *other < depth);
            headings.push((depth, *sentence));
        }
    }
    let (mut all, mut ends) = (String::new(), Vec::new());
    for (word, _) in &words {
        all.push_str(&word.to_lowercase());
        ends.push(all.len());
        all.push(' ');
    }
    let quote = normal(quote);
    let (mut wanted, mut over): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    for (at, _) in all.match_indices(&quote).filter(|_| !quote.is_empty()) {
        let first = ends.partition_point(|end| *end <= at);
        let last = ends.partition_point(|end| *end < at + quote.len());
        let found = words.iter().take(last + 1).skip(first).map(|(_, sentence)| *sentence);
        if !(first..=last).all(|word| loose.contains(&word)) {
            over.extend(found.clone().filter_map(|sentence| above.get(sentence)).flatten());
        }
        wanted.extend(found);
    }
    wanted.extend(over);
    let is_wanted = |sentence: usize| wanted.is_empty() || wanted.contains(&sentence);
    let words = words.into_iter().filter(|(_, sentence)| is_wanted(*sentence));
    words.map(|(word, _)| word).collect::<Vec<_>>().join(" ")
}

fn is_list_mark(word: &str) -> bool {
    let number = word.strip_suffix(['.', ')']);
    ["-", "*", "\u{2022}"].contains(&word)
        || number.is_some_and(|it| !it.is_empty() && it.chars().all(|c| c.is_ascii_digit()))
}

fn without_marks(word: &str) -> &str {
    word.trim_end_matches(['"', '\'', ')', '*', '_', '\u{201d}', '\u{2019}'])
}

/// Not after "e.g.", "6 p.m.", "Dr.", "Fri." or "well...", where it can go on, and not after a question: its
/// answer can be a "no".
fn ends_sentence(word: &str) -> bool {
    let word = without_marks(word);
    let is_short = |word: &str| {
        let word = word.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        SHORT.contains(&&*word) || DAYS.iter().any(|forms| forms[1..].contains(&&*word))
    };
    word.ends_with('!')
        || word.strip_suffix('.').is_some_and(|word| !word.contains('.') && !is_short(word))
}

/// At most this many characters, with whole words and a mark where something is missing, and whether that is so.
pub fn cut_words(text: String, most: usize) -> (String, bool) {
    const MARK: &str = " ...";
    if text.chars().count() <= most {
        return (text, false);
    }
    // One more: the last word may end right there.
    let start: String = text.chars().take(most.saturating_sub(MARK.len()) + 1).collect();
    let whole = start.rsplit_once(' ').map(|(whole, _)| whole.trim_end().to_owned());
    let start = whole
        .filter(|it| !it.is_empty())
        .unwrap_or_else(|| start.chars().take(most.saturating_sub(MARK.len())).collect());
    (start + MARK, true)
}

/// Whether it says that something is not so.
pub fn is_negated(text: &str) -> bool {
    let text = normal(text).replace('\u{2019}', "'");
    let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '\'');
    words.any(|word| word.ends_with("n't") || NEGATIONS.contains(&word))
}

#[cfg(test)]
mod tests;
