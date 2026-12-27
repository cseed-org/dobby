//! Takes the addresses out of a text, also those that are written so that only Discord or a browser
//! sees them.

use super::is_invisible;

const REMOVED: &str = "(link removed)";

/// Without anything that can be clicked. Every address of the form `scheme://…` is replaced, and
/// `www.` and invite addresses without one. No label is left right before a bracket either: whatever
/// stands in the bracket, Discord then shows both as they are.
pub(super) fn clean(text: &str) -> String {
    part_labels(&remove_urls(text))
}

fn remove_urls(text: &str) -> String {
    let seen = Seen::new(text);
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut searched) = (0, 0);
    while let Some(at) = next_url(&seen.text[searched..]).map(|at| searched + at) {
        let is_end = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | ')' | ']' | '"' | '|');
        searched = seen.text[at..].find(is_end).map_or(seen.text.len(), |end| at + end);
        out.push_str(&text[copied..seen.from[at]]);
        out.push_str(REMOVED);
        copied = seen.from[searched];
    }
    out.push_str(&text[copied..]);
    out
}

fn next_url(text: &str) -> Option<usize> {
    let scheme = text.find("://").map(|at| {
        let is_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
        text[..at].trim_end_matches(is_scheme).len()
    });
    let bare = ["www.", "discord.gg/", "discord.com/", "discordapp.com/"]
        .into_iter()
        .filter_map(|start| text.find(start))
        .min();
    [scheme, bare].into_iter().flatten().min()
}

/// A space between a label and its address makes them ordinary text.
fn part_labels(text: &str) -> String {
    let seen = Seen::new(text);
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, label_end) in seen.text.match_indices("](") {
        let bracket = seen.from[at + label_end.len() - 1];
        out.push_str(&text[copied..bracket]);
        out.push(' ');
        copied = bracket;
    }
    out.push_str(&text[copied..]);
    out
}

/// A text as a program may read it that undoes escapes and look-alikes, in small letters.
struct Seen {
    text: String,
    /// Where each byte comes from in the original, and at last its end.
    from: Vec<usize>,
}

impl Seen {
    fn new(original: &str) -> Self {
        let mut seen =
            Self { text: String::with_capacity(original.len()), from: Vec::with_capacity(1) };
        let mut rest = original;
        while let Some(first) = rest.chars().next() {
            let at = original.len() - rest.len();
            let (character, size) = character_code(rest).unwrap_or((first, first.len_utf8()));
            rest = &rest[size..];
            let character = plain_form(character);
            // Discord drops a backslash before a sign. What nobody sees, someone may drop as well.
            if character != '\\' && (character.is_whitespace() || !is_invisible(character)) {
                seen.text.push(character.to_ascii_lowercase());
                seen.from.resize(seen.text.len(), at);
            }
        }
        seen.from.push(original.len());
        seen
    }
}

/// Browsers read full-width letters and signs, and some other dots, as the ordinary ones.
fn plain_form(character: char) -> char {
    match character {
        '\u{FF01}'..='\u{FF5E}' => {
            char::from_u32(u32::from(character) - 0xFEE0).unwrap_or(character)
        }
        '\u{2024}' | '\u{3002}' | '\u{FF61}' => '.',
        _ => character,
    }
}

/// The character that an HTML code such as `&#58;` or `&colon;` at the start stands for, and the
/// length of the code.
fn character_code(text: &str) -> Option<(char, usize)> {
    const LONGEST: usize = 12;
    let code = text.strip_prefix('&')?;
    let end = code.bytes().take(LONGEST).position(|byte| byte == b';')?;
    let code = code[..end].to_ascii_lowercase();
    let character = match code.as_str() {
        "colon" => ':',
        "sol" => '/',
        "period" => '.',
        "bsol" => '\\',
        "lpar" => '(',
        "rsqb" | "rbrack" => ']',
        _ => {
            let number = code.strip_prefix('#')?;
            let number = match number.strip_prefix('x') {
                Some(number) => u32::from_str_radix(number, 16),
                None => number.parse(),
            };
            char::from_u32(number.ok()?)?
        }
    };
    Some((character, end + 2))
}

#[cfg(test)]
mod tests;
