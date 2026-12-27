//! Answering a question from one document. Its text goes only to the extractor, which has no tools:
//! an instruction hidden in it can at worst make the answer wrong.

use super::{
    CONTEXT, argument, invalid,
    places::{Kind, Place, document},
};
use crate::{
    App,
    agent::{Extraction, extract, redaction_scope},
    connectors::{
        actions::{docs, notion},
        answer,
    },
    tool::{ReadTool, ToolCall, ToolOutput},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    output::Message,
    ports::connectors::Service,
    redaction::{Audience, RedactedText},
};
use serde::Deserialize;
use serde_json::{Value, json};

/// About 15 pages. More takes the model too long, and hides the answer rather than finding it.
const MAX_CHARS: usize = 40_000;
const MAX_QUESTION_CHARS: usize = 500;

const TASK: Extraction = Extraction {
    name: "document_answer",
    instructions: "The text begins with an officer's question about a document. After the line \
        DOCUMENT comes the document. `answer` answers the question from the document alone, in at \
        most five short sentences of plain text, in the question's language. If the document does \
        not answer it, `answer` is empty.",
    schema,
    max_tokens: 800,
};

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {"answer": {"type": "string"}},
        "required": ["answer"],
        "additionalProperties": false,
    })
}

#[derive(Deserialize)]
struct Answer {
    answer: String,
}

pub struct Read;

#[async_trait]
impl ReadTool for Read {
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput> {
        let arguments = &call.arguments.0;
        let place = Place::parse(arguments["place"].as_str().unwrap_or_default())?;
        let title = argument(arguments, "title").ok_or(invalid("Say which document."))?;
        let question = argument(arguments, "question")
            .filter(|question| question.chars().count() <= MAX_QUESTION_CHARS)
            .ok_or(invalid("Ask a question of at most 500 characters."))?;
        let document = document(app, place, title).await?;
        if document.kind != Kind::Text {
            return Err(invalid("Dobby can read Notion pages and Google Docs, not that file."));
        }
        let (text, mut is_whole) = text(app, document.place, &document.id).await?;
        let mut start: String = text.chars().take(MAX_CHARS).collect();
        if start.len() < text.len() {
            is_whole = false;
            // Not in the middle of a word, which could be half of an address.
            start.truncate(start.rfind(char::is_whitespace).unwrap_or(start.len()));
        }
        let message = if start.trim().is_empty() {
            Message::new("There is no text in it that Dobby can read.")
        } else {
            let asker = Audience::Person(call.caller.user);
            let mut scope = redaction_scope()?;
            let mut redact = |text: &str| scope.redact(&*app.services.redactor, text, &[asker]);
            let parts = [redact(question)?, RedactedText::fixed("DOCUMENT"), redact(&start)?];
            let request = RedactedText::join(&parts, "\n\n");
            let Answer { answer } = extract(app, &TASK, &scope, request, asker).await?;
            match answer.trim() {
                "" => Message::new("The document doesn't say."),
                answer => Message::new(answer),
            }
        };
        let mut message = message.then(" ").cite(document.link()?);
        if !is_whole {
            message = message.then("\nIt is long, so Dobby read only the beginning.");
        }
        if let Some(warning) = document.owner.warning() {
            message = message.then("\n").then(warning);
        }
        Ok(message.into())
    }
}

/// The document's text, and whether the service gave all of it.
pub async fn text(app: &App, place: Place, id: &str) -> Result<(String, bool)> {
    let (service, action, arguments) = match place {
        Place::Notion => (Service::Notion, notion::READ_PAGE, json!({"page_id": id})),
        Place::Google => (Service::GoogleDocs, docs::READ, json!({"document_id": id})),
    };
    let answer = app.call_service(service, action, arguments).await?;
    let text = answer::content(&answer, &["markdown", "plain_text", "plaintext", "text"]);
    // Dobby doesn't say that a document is empty when it only didn't understand the answer.
    let text = text.ok_or(Error::new(ErrorKind::Unavailable, CONTEXT))?;
    Ok((text.to_owned(), !answer::is_true(&answer, "truncated")))
}
