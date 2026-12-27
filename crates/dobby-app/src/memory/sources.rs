//! Numbered sources for one request to the model, and checking what it claims to have from them.

use super::budget::{self, Work};
use crate::{
    App,
    agent::{self, Extraction},
};
use dobby_core::{
    Result,
    redaction::{Audience, RedactedText, RedactionScope, Redactor},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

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
    /// As the answer comes back: with the private values that `audience` may see.
    texts: Vec<String>,
}

/// A source as the model names it, with its proof.
#[derive(Debug, Deserialize)]
pub struct Quote {
    source: usize,
    quote: String,
}

impl Quote {
    /// The number of its source, and the words. They count only after [`Sources::check`].
    pub fn said(&self) -> (usize, &str) {
        (self.source, &self.quote)
    }
}

impl<'a> Sources<'a> {
    /// `audience` can see every source, and is who will see the answer.
    pub fn new(redactor: &'a dyn Redactor, audience: Audience) -> Result<Self> {
        let scope = agent::redaction_scope()?;
        Ok(Self { redactor, scope, audience, lines: vec![], texts: vec![] })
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
        self.texts.push(self.scope.restore(text.as_str(), self.audience)?);
        self.lines.push(RedactedText::join(&[about, text], " "));
        Ok(())
    }

    /// Asks the model. `question` comes before the sources, if there is one.
    pub async fn ask<T: DeserializeOwned>(
        &mut self,
        app: &App,
        task: &Extraction,
        question: Option<&str>,
    ) -> Result<T> {
        let text = self.text(question)?;
        agent::extract(app, task, &self.scope, text, self.audience).await
    }

    /// Asks the model for a summary's part, and counts each request.
    pub async fn ask_counted<T: DeserializeOwned>(
        &mut self,
        app: &App,
        task: &Extraction,
        work: Work,
    ) -> Result<T> {
        budget::count(app, work).await?;
        match self.ask_once(app, task).await {
            Err(error) if agent::is_unusable(&error) => {
                budget::count(app, work).await?;
                self.ask_once(app, task).await
            }
            answered => answered,
        }
    }

    /// Asks the model with a single request, for work that counts its requests.
    pub async fn ask_once<T: DeserializeOwned>(
        &mut self,
        app: &App,
        task: &Extraction,
    ) -> Result<T> {
        let text = self.text(None)?;
        agent::extract_once(app, task, &self.scope, text, self.audience).await
    }

    fn text(&mut self, question: Option<&str>) -> Result<RedactedText> {
        let mut parts = Vec::new();
        if let Some(question) = question {
            parts.push(RedactedText::fixed("Question:"));
            parts.push(self.redact(question)?);
        }
        parts.push(RedactedText::fixed("Sources:"));
        parts.extend(self.lines.iter().cloned());
        Ok(RedactedText::join(&parts, "\n"))
    }

    /// All that this source says, on one line, as `audience` may see it.
    pub fn source(&self, number: usize) -> Option<&str> {
        self.texts.get(number.checked_sub(1)?).map(String::as_str)
    }

    /// The statement and the indexes of its sources, or `None` if any part of it does not hold: a
    /// source that was not given, a quote that is not in it, or no source at all.
    pub fn check(&self, statement: &str, quotes: &[Quote]) -> Option<(String, Vec<usize>)> {
        let statement = one_line(statement);
        if statement.is_empty() || statement.chars().count() > MAX_STATEMENT_CHARS {
            return None;
        }
        let mut sources = Vec::new();
        for Quote { source, quote } in quotes {
            let index = source.checked_sub(1)?;
            let text = self.texts.get(index)?.to_lowercase();
            let quote = one_line(quote).to_lowercase();
            let is_enough = quote.chars().count() >= MIN_QUOTE_CHARS || quote == text;
            if quote.is_empty() || !is_enough || !text.contains(&quote) {
                return None;
            }
            if !sources.contains(&index) {
                sources.push(index);
            }
        }
        (!sources.is_empty()).then_some((statement, sources))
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

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
