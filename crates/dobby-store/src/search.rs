//! Words to look for, in a form that SQLite's full-text search cannot misread.

/// Words that say nothing about what is asked.
const COMMON: &[&str] = &[
    "about", "all", "and", "any", "are", "been", "but", "can", "could", "did", "does", "for",
    "from", "had", "has", "have", "how", "into", "its", "know", "our", "said", "say", "she",
    "should", "tell", "that", "the", "their", "them", "then", "there", "they", "this", "was",
    "were", "what", "when", "where", "which", "who", "why", "will", "with", "would", "you", "your",
];
const MAX_WORDS: usize = 12;

/// At least one word. Any of them may match; more and rarer matches come first.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchWords(String);

impl SearchWords {
    /// `None` when there is nothing to look for.
    pub fn new(text: &str) -> Option<Self> {
        let mut words: Vec<String> = Vec::new();
        for word in text.split(|character: char| !character.is_alphanumeric()) {
            let word = word.to_lowercase();
            let is_short = word.chars().count() < 3 && !word.chars().any(char::is_numeric);
            if word.is_empty() || is_short || COMMON.contains(&&*word) {
                continue;
            }
            let stem = stem(&word);
            if !words.contains(&stem) && words.len() < MAX_WORDS {
                words.push(stem);
            }
        }
        // Only letters and digits, in quotes: nothing in them is an operator.
        let any = words.iter().map(|word| format!("\"{word}\"*")).collect::<Vec<_>>().join(" OR ");
        (!any.is_empty()).then_some(Self(any))
    }

    pub(crate) fn expression(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SearchWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[hidden]")
    }
}

/// So that "moved" finds "move" and "events" finds "event": the search takes any ending.
fn stem(word: &str) -> String {
    let ending = ["ing", "ed", "es", "s", "e"].into_iter().find_map(|end| word.strip_suffix(end));
    ending.filter(|stem| stem.chars().count() >= 3).unwrap_or(word).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_a_harmless_search() {
        let of = |text| SearchWords::new(text).map(|words| words.0);
        assert_eq!(of("When was the mixer moved?").unwrap(), "\"mixer\"* OR \"mov\"*");
        assert_eq!(of("room 12, Room 12").unwrap(), "\"room\"* OR \"12\"*");
        assert_eq!(of("\" OR content:x* NEAR(").unwrap(), "\"content\"* OR \"near\"*");
        assert_eq!(of("what is it?"), None);
        assert_eq!(of("¿?"), None);
    }
}
