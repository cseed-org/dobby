//! Keeping private values away from the model.
//!
//! A [`Redactor`] finds them. A [`RedactionScope`], made for one request, swaps each for a
//! placeholder such as `[[email:3fa9c1d2:1]]` and swaps it back afterwards, only for an audience
//! that was allowed to see it. The model port takes [`RedactedText`], which nothing else can make.

use crate::{
    Error, ErrorKind, Result,
    ids::{ChannelId, UserId},
};
use std::{fmt, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivateKind {
    Email,
    Phone,
    DiscordId,
    Link,
    Name,
    Money,
}

impl PrivateKind {
    const ALL: [Self; 6] =
        [Self::Email, Self::Phone, Self::DiscordId, Self::Link, Self::Name, Self::Money];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
            Self::DiscordId => "discord_id",
            Self::Link => "link",
            Self::Name => "name",
            Self::Money => "money",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// Byte range in the text.
    pub range: Range<usize>,
    pub kind: PrivateKind,
}

/// Finds private values. No detector finds everything, so also send the model less.
pub trait Redactor: Send + Sync {
    fn find(&self, text: &str) -> Vec<Finding>;
}

/// Where restored text will be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Audience {
    /// A DM or a private reply.
    Person(UserId),
    Channel(ChannelId),
}

/// Text that may go to the model.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedText(String);

impl RedactedText {
    /// Text written in Dobby's own code, such as a prompt.
    pub fn fixed(text: &'static str) -> Self {
        Self(text.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn join(parts: &[Self], separator: &'static str) -> Self {
        Self(parts.iter().map(Self::as_str).collect::<Vec<_>>().join(separator))
    }
}

impl fmt::Debug for RedactedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

struct Entry {
    kind: PrivateKind,
    original: String,
    audiences: Vec<Audience>,
}

/// The placeholders of one request. Not `Clone`, and dropped with the request.
pub struct RedactionScope {
    tag: String,
    entries: Vec<Entry>,
}

impl RedactionScope {
    /// `tag` is random per request, so a placeholder from another request is not known here.
    pub fn new(tag: u32) -> Self {
        Self { tag: format!("{tag:08x}"), entries: Vec::new() }
    }

    /// Replaces what `redactor` finds in `text`. `audiences` are those who can already see the
    /// text: usually the asker, and the channel it came from.
    pub fn redact(
        &mut self,
        redactor: &dyn Redactor,
        text: &str,
        audiences: &[Audience],
    ) -> Result<RedactedText> {
        let mut findings = redactor.find(text);
        findings.sort_by_key(|finding| (finding.range.start, finding.range.end));
        let mut merged: Vec<Finding> = Vec::new();
        for finding in findings {
            match merged.last_mut() {
                Some(last) if finding.range.start < last.range.end => {
                    last.range.end = last.range.end.max(finding.range.end);
                }
                _ => merged.push(finding),
            }
        }

        let mut out = String::with_capacity(text.len());
        let mut end = 0;
        for Finding { range, kind } in merged {
            let bad_range = || Error::internal("redacting: a finding is outside the text");
            let original = text.get(range.clone()).ok_or_else(bad_range)?;
            push_unforgeable(&mut out, text.get(end..range.start).ok_or_else(bad_range)?);
            out.push_str(&self.placeholder(kind, original, audiences));
            end = range.end;
        }
        push_unforgeable(&mut out, &text[end..]);
        Ok(RedactedText(out))
    }

    /// Puts the originals back. Refuses the whole text if it has a placeholder this request did not
    /// make, or one whose value `audience` could not already see.
    pub fn restore(&self, text: &str, audience: Audience) -> Result<String> {
        let refuse = || {
            Error::new(ErrorKind::NotAllowed, "restoring redacted text")
                .told("Dobby can't show that answer here. Try asking in a DM.")
        };
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("[[") {
            let (before, token) = rest.split_at(start);
            let end = token.find("]]").ok_or_else(refuse)?;
            let entry = self.lookup(&token[2..end]).ok_or_else(refuse)?;
            if !entry.audiences.contains(&audience) {
                return Err(refuse());
            }
            out.push_str(before);
            out.push_str(&entry.original);
            rest = &token[end + 2..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn placeholder(&mut self, kind: PrivateKind, original: &str, audiences: &[Audience]) -> String {
        let known =
            self.entries.iter().position(|entry| entry.kind == kind && entry.original == original);
        let index = known.unwrap_or_else(|| {
            self.entries.push(Entry { kind, original: original.to_owned(), audiences: Vec::new() });
            self.entries.len() - 1
        });
        let seen_by = &mut self.entries[index].audiences;
        for audience in audiences {
            if !seen_by.contains(audience) {
                seen_by.push(*audience);
            }
        }
        format!("[[{}:{}:{}]]", kind.as_str(), self.tag, index + 1)
    }

    fn lookup(&self, token: &str) -> Option<&Entry> {
        let mut parts = token.split(':');
        let (kind, tag, number) = (parts.next()?, parts.next()?, parts.next()?);
        let kind = PrivateKind::ALL.into_iter().find(|known| known.as_str() == kind)?;
        let index = number.parse::<usize>().ok()?.checked_sub(1)?;
        let entry = self.entries.get(index)?;
        (parts.next().is_none() && tag == self.tag && entry.kind == kind).then_some(entry)
    }
}

/// Copies text so that nothing in it can pass for a placeholder.
fn push_unforgeable(out: &mut String, text: &str) {
    for character in text.chars() {
        if character == '[' && out.ends_with('[') {
            out.push(' ');
        }
        out.push(character);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finds each listed word.
    struct Words(&'static [(&'static str, PrivateKind)]);

    impl Redactor for Words {
        fn find(&self, text: &str) -> Vec<Finding> {
            let matches = |(word, kind): &(&'static str, PrivateKind)| {
                let kind = *kind;
                text.match_indices(*word)
                    .map(move |(at, found)| Finding { range: at..at + found.len(), kind })
                    .collect::<Vec<_>>()
            };
            self.0.iter().flat_map(matches).collect()
        }
    }

    const ASKER: Audience = Audience::Person(UserId::new(1));
    const CHANNEL: Audience = Audience::Channel(ChannelId::new(7));
    const FINDER: Words =
        Words(&[("a@example.org", PrivateKind::Email), ("example.org/x", PrivateKind::Link)]);

    #[test]
    fn values_come_back_only_for_an_audience_that_saw_them() {
        let mut scope = RedactionScope::new(0xabc);
        let sent = scope.redact(&FINDER, "write a@example.org é", &[ASKER]).unwrap();
        assert_eq!(sent.as_str(), "write [[email:00000abc:1]] é");
        let answer = "Mail [[email:00000abc:1]].";
        assert_eq!(scope.restore(answer, ASKER).unwrap(), "Mail a@example.org.");
        assert!(scope.restore(answer, CHANNEL).is_err());
        assert!(scope.restore(answer, Audience::Person(UserId::new(2))).is_err());

        let again = scope.redact(&FINDER, "a@example.org", &[CHANNEL]).unwrap();
        assert_eq!(again.as_str(), "[[email:00000abc:1]]", "one value keeps one placeholder");
        assert!(scope.restore(answer, CHANNEL).is_ok());
    }

    proptest::proptest! {
        #[test]
        fn restoring_gives_the_text_back(text in "([a-z é]|a@example\\.org|example\\.org/x){0,20}") {
            let mut scope = RedactionScope::new(1);
            let sent = scope.redact(&FINDER, &text, &[ASKER]).unwrap();
            proptest::prop_assert!(!sent.as_str().contains("example.org"));
            proptest::prop_assert_eq!(scope.restore(sent.as_str(), ASKER).unwrap(), text);
            proptest::prop_assert!(sent.as_str().contains("[[") == scope.restore(sent.as_str(), CHANNEL).is_err());
        }
    }

    #[test]
    fn unknown_placeholders_are_refused() {
        let mut scope = RedactionScope::new(1);
        scope.redact(&FINDER, "a@example.org", &[ASKER]).unwrap();
        for text in [
            "[[email:00000001:2]]",
            "[[email:00000002:1]]",
            "[[phone:00000001:1]]",
            "[[email:00000001:1:1]]",
            "[[email:00000001:0]]",
            "[[email:00000001:1",
            "[[anything]]",
        ] {
            assert!(scope.restore(text, ASKER).is_err(), "{text}");
        }
    }

    #[test]
    fn people_cannot_write_a_placeholder() {
        let mut scope = RedactionScope::new(1);
        scope.redact(&FINDER, "a@example.org", &[ASKER]).unwrap();
        for text in ["[[email:00000001:1]]", "[[[email:00000001:1]]", "[a@example.org"] {
            let sent = scope.redact(&FINDER, text, &[CHANNEL]).unwrap();
            let forged = sent.as_str().matches("[[").count();
            assert_eq!(forged, usize::from(text.contains('@')), "{}", sent.as_str());
        }
    }

    #[test]
    fn prompts_join_redacted_text_and_logs_show_neither() {
        let mut scope = RedactionScope::new(1);
        let asked = scope.redact(&FINDER, "who is a@example.org?", &[ASKER]).unwrap();
        let prompt = RedactedText::join(&[RedactedText::fixed("Answer briefly."), asked], "\n");
        assert_eq!(prompt.as_str(), "Answer briefly.\nwho is [[email:00000001:1]]?");
        assert_eq!(format!("{prompt:?}"), "[hidden]");
    }

    #[test]
    fn a_broken_redactor_stops_the_text() {
        struct Broken(Range<usize>);
        impl Redactor for Broken {
            fn find(&self, _: &str) -> Vec<Finding> {
                vec![Finding { range: self.0.clone(), kind: PrivateKind::Phone }]
            }
        }
        // Past the end, and inside a character.
        for range in [2..99, 0..1] {
            assert!(RedactionScope::new(1).redact(&Broken(range), "é is private", &[]).is_err());
        }
    }

    #[test]
    fn overlapping_findings_hide_all_of_both() {
        let mut scope = RedactionScope::new(1);
        let sent = scope.redact(&FINDER, "see a@example.org/x now", &[ASKER]).unwrap();
        assert_eq!(sent.as_str(), "see [[email:00000001:1]] now");
        assert_eq!(scope.restore(sent.as_str(), ASKER).unwrap(), "see a@example.org/x now");
    }
}
