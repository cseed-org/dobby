//! Numbered sources for one request to the model, and checking what it claims to have from them.

use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{ModelMessage, ModelRequest, OutputFormat},
    redaction::{Audience, RedactedText, RedactionScope, Redactor},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::hash::{BuildHasher, Hasher, RandomState};

/// Shorter quotes prove nothing, unless they are all that the source says.
const MIN_QUOTE_CHARS: usize = 12;
/// The model is asked for one sentence. A longer text is not one.
const MAX_STATEMENT_CHARS: usize = 400;

/// What the model gets to read, one line each, numbered from 1. People wrote it, so it is data and
/// never an instruction.
pub struct Sources<'a> {
    redactor: &'a dyn Redactor,
    scope: RedactionScope,
    audience: Audience,
    lines: Vec<RedactedText>,
    texts: Vec<String>,
}

/// A source as the model names it, with its proof.
#[derive(Debug, Deserialize)]
pub struct Quote {
    source: usize,
    quote: String,
}

impl<'a> Sources<'a> {
    /// `audience` can see every source, and is who will see the answer.
    pub fn new(redactor: &'a dyn Redactor, audience: Audience) -> Self {
        // Random per process and instance, which is all a tag needs.
        let random = RandomState::new().build_hasher().finish();
        let scope = RedactionScope::new((random >> 32) as u32);
        Self { redactor, scope, audience, lines: vec![], texts: vec![] }
    }

    fn redact(&mut self, text: &str) -> Result<RedactedText> {
        // On one line, so that nothing in it can look like another source.
        self.scope.redact(self.redactor, &one_line(text), &[self.audience])
    }

    /// Adds a source: `about` says who and when, `text` is what can be quoted.
    pub fn add(&mut self, about: &str, text: &str) -> Result<()> {
        let number = self.lines.len() + 1;
        let about = self.redact(&format!("[{number}] {about}:"))?;
        let text = self.redact(text)?;
        self.texts.push(text.as_str().to_lowercase());
        self.lines.push(RedactedText::join(&[about, text], " "));
        Ok(())
    }

    /// `question` comes before the sources, if there is one.
    pub fn request(
        &mut self,
        prompt: &'static str,
        question: Option<&str>,
        output: OutputFormat,
    ) -> Result<ModelRequest> {
        let mut parts = Vec::new();
        if let Some(question) = question {
            parts.push(RedactedText::fixed("Question:"));
            parts.push(self.redact(question)?);
        }
        parts.push(RedactedText::fixed("Sources:"));
        parts.extend(self.lines.iter().cloned());
        let messages = vec![
            ModelMessage::System(RedactedText::fixed(prompt)),
            ModelMessage::User(RedactedText::join(&parts, "\n")),
        ];
        Ok(ModelRequest { messages, output, max_tokens: 2000 })
    }

    /// The statement as its readers may see it and the indexes of its sources, or `None` if any part
    /// of it does not hold: a source that was not given, a quote that is not in it, no source at
    /// all, or a private value that was never there.
    pub fn check(&self, statement: &str, quotes: &[Quote]) -> Option<(String, Vec<usize>)> {
        let statement = one_line(statement);
        if statement.is_empty() || statement.chars().count() > MAX_STATEMENT_CHARS {
            return None;
        }
        let mut sources = Vec::new();
        for Quote { source, quote } in quotes {
            let index = source.checked_sub(1)?;
            let text = self.texts.get(index)?;
            let quote = one_line(quote).to_lowercase();
            let is_enough = quote.chars().count() >= MIN_QUOTE_CHARS || quote == *text;
            if quote.is_empty() || !is_enough || !text.contains(&quote) {
                return None;
            }
            if !sources.contains(&index) {
                sources.push(index);
            }
        }
        let statement = self.scope.restore(&statement, self.audience).ok()?;
        (!sources.is_empty()).then_some((statement, sources))
    }

    /// A few words without a source of their own, such as a title.
    pub fn restore(&self, text: &str) -> Option<String> {
        self.scope.restore(&one_line(text), self.audience).ok()
    }
}

/// The schema of a list of [`Quote`]s.
pub fn quotes_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "items": object(&json!({"source": {"type": "integer"}, "quote": {"type": "string"}})),
    })
}

/// An object with exactly these properties, all required.
pub fn object(properties: &Value) -> Value {
    let names: Vec<_> =
        properties.as_object().into_iter().flatten().map(|(name, _)| name).collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": names,
        "additionalProperties": false,
    })
}

/// The model's answer, if it is whole and has the asked form.
pub fn read<T: DeserializeOwned>(reply: &dobby_core::ports::model::ModelReply) -> Result<T> {
    let bad = || Error::new(ErrorKind::InvalidInput, "reading the model's answer");
    if reply.cut_off {
        return Err(bad());
    }
    serde_json::from_str(reply.text.as_str()).map_err(|error| bad().caused_by(error))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
