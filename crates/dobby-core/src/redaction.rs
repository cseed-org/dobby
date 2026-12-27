//! Keeping private values away from the model.
//!
//! A [`Redactor`] finds them. A [`RedactionScope`], made for one request, swaps each for a
//! placeholder such as `[[email:3fa9c1d2:1]]` and swaps it back afterwards, only for an audience
//! that was allowed to see it. The model port takes [`RedactedText`], which nothing else can make.

use crate::{
    Error, ErrorKind, Result,
    ids::{ChannelId, UserId},
};
use serde_json::Value;
use std::{collections::HashMap, fmt, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivateKind {
    Email,
    Phone,
    Card,
    DiscordId,
    Link,
    Name,
    Money,
}

impl PrivateKind {
    const ALL: [Self; 7] = [
        Self::Email,
        Self::Phone,
        Self::Card,
        Self::DiscordId,
        Self::Link,
        Self::Name,
        Self::Money,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
            Self::Card => "card",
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

/// What a model wrote: untrusted, and with the placeholders still in it. It may go back to the
/// model as it is. What [`RedactionScope`] restores from it is a different type, so it may not.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FromModel(String);

impl FromModel {
    /// For the model's client only, with a reply as it arrived (tested).
    pub fn received(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for FromModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

struct Entry {
    kind: PrivateKind,
    original: String,
    audiences: Vec<Audience>,
}

/// A piece of a restored text.
#[derive(Clone, PartialEq, Eq)]
pub enum Restored {
    Text(String),
    /// A link that was hidden. Messages drop URLs in their text, so show it with `Message::cite`.
    Link(String),
}

/// The longest text that can be redacted, in bytes: a meeting of several hours. Cut longer ones up.
pub const MAX_REDACTED_BYTES: usize = 300_000;

/// The placeholders of one request. Not `Clone`, and dropped with the request.
pub struct RedactionScope {
    tag: String,
    entries: Vec<Entry>,
    /// The place of each value in `entries`.
    known: HashMap<(PrivateKind, String), usize>,
}

impl RedactionScope {
    /// `tag` is random per request, so a placeholder from another request is not known here.
    pub fn new(tag: u32) -> Self {
        Self { tag: format!("{tag:08x}"), entries: Vec::new(), known: HashMap::new() }
    }

    /// Replaces what `redactor` finds in `text`. `audiences` are those who can already see the
    /// text: usually the asker, and the channel it came from.
    pub fn redact(
        &mut self,
        redactor: &dyn Redactor,
        text: &str,
        audiences: &[Audience],
    ) -> Result<RedactedText> {
        if text.len() > MAX_REDACTED_BYTES {
            return Err(Error::new(ErrorKind::InvalidInput, "redacting: the text is too long")
                .told("That text is too long for Dobby."));
        }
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
            if out.ends_with('[') {
                out.push(' ');
            }
            out.push_str(&self.placeholder(kind, original, audiences));
            end = range.end;
        }
        push_unforgeable(&mut out, &text[end..]);
        Ok(RedactedText(out))
    }

    /// Puts the originals back. Refuses the whole text if it has a placeholder this request did not
    /// make, or one whose value `audience` could not already see. Other double brackets stay.
    pub fn restore(&self, text: &str, audience: Audience) -> Result<String> {
        let pieces = self.restore_pieces(text, audience)?;
        let text = |piece| match piece {
            Restored::Text(text) | Restored::Link(text) => text,
        };
        Ok(pieces.into_iter().map(text).collect())
    }

    /// The same as [`restore`](Self::restore), with the links apart.
    pub fn restore_pieces(&self, text: &str, audience: Audience) -> Result<Vec<Restored>> {
        let refuse = || {
            Error::new(ErrorKind::NotAllowed, "restoring redacted text")
                .told("Dobby can't show that answer here. Try asking in a DM.")
        };
        let mut pieces = vec![];
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("[[") {
            // Of more than two brackets, the last two belong to the placeholder.
            let brackets = rest[start..].chars().take_while(|character| *character == '[').count();
            let (before, token) = rest.split_at(start + brackets - 2);
            let is_placeholder = |kind: PrivateKind| {
                let after = token[2..].strip_prefix(kind.as_str());
                after.is_some_and(|after| after.starts_with(':'))
            };
            if !PrivateKind::ALL.into_iter().any(is_placeholder) {
                out.push_str(before);
                out.push_str("[[");
                rest = &token[2..];
                continue;
            }
            let end = token.find("]]").ok_or_else(refuse)?;
            let entry = self.lookup(&token[2..end]).ok_or_else(refuse)?;
            if !entry.audiences.contains(&audience) {
                return Err(refuse());
            }
            out.push_str(before);
            if entry.kind == PrivateKind::Link {
                pieces.push(Restored::Text(std::mem::take(&mut out)));
                pieces.push(Restored::Link(entry.original.clone()));
            } else {
                out.push_str(&entry.original);
            }
            rest = &token[end + 2..];
        }
        out.push_str(rest);
        pieces.push(Restored::Text(out));
        Ok(pieces)
    }

    /// The arguments of a tool call, with the originals in their strings. They are put into the
    /// parsed JSON, so an original with a quote in it cannot change the arguments.
    pub fn restore_arguments(&self, arguments: &FromModel, audience: Audience) -> Result<Value> {
        let mut value = serde_json::from_str(arguments.as_str()).map_err(|error| {
            Error::new(ErrorKind::InvalidInput, "reading a tool's arguments").caused_by(error)
        })?;
        self.restore_strings(&mut value, audience)?;
        Ok(value)
    }

    fn restore_strings(&self, value: &mut Value, audience: Audience) -> Result<()> {
        match value {
            Value::String(text) => *text = self.restore(text, audience)?,
            Value::Array(items) => {
                for item in items {
                    self.restore_strings(item, audience)?;
                }
            }
            Value::Object(fields) => {
                for field in fields.values_mut() {
                    self.restore_strings(field, audience)?;
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
        Ok(())
    }

    fn placeholder(&mut self, kind: PrivateKind, original: &str, audiences: &[Audience]) -> String {
        let entries = &mut self.entries;
        let index = *self.known.entry((kind, original.to_owned())).or_insert_with(|| {
            entries.push(Entry { kind, original: original.to_owned(), audiences: Vec::new() });
            entries.len() - 1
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
mod tests;
