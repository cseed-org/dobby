//! Changing one text inside a Google Doc.

use super::{
    CONTEXT, argument,
    changes::{done, named, only_text, parameter, target},
    invalid,
    places::{Kind, Place, document},
};
use crate::{
    App,
    connectors::{actions::docs, answer},
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{Error, ErrorKind, Hidden, Result, ports::connectors::Service};
use serde_json::{Value, json};

const MAX_OLD_CHARS: usize = 2000;
const MAX_NEW_CHARS: usize = 20_000;

pub struct Change;

/// Google replaces a text wherever it is, so it has to be there exactly once: in all tabs, and also in
/// tables, headers, footers and footnotes.
async fn check_that_it_is_there_once(app: &App, id: &str, old: &str) -> Result<()> {
    let arguments = json!({
        "document_id": id, "include_tabs_content": true, "include_tables": true,
        "include_headers": true, "include_footers": true, "include_footnotes": true,
    });
    let answer = app.call_service(Service::GoogleDocs, docs::READ, arguments).await?;
    let text = answer::content(&answer, &["plain_text", "plaintext", "text"]);
    let text = text.ok_or(Error::new(ErrorKind::Unavailable, CONTEXT))?;
    // Also where two of them overlap.
    let mut places = 0;
    let mut rest = text;
    while let Some(at) = rest.find(old) {
        places += 1;
        let next = rest[at..].chars().next().map_or(1, char::len_utf8);
        rest = &rest[at + next..];
    }
    match places {
        1 if answer::is_true(&answer, "truncated") => Err(invalid(
            "The document is too long for Dobby to be sure that the text is there only once. Change it \
             in Google Docs.",
        )),
        1 => Ok(()),
        0 => Err(Error::new(ErrorKind::NotFound, CONTEXT).told(
            "That text isn't in the document exactly like this. Copy it from there, within one paragraph.",
        )),
        _ => Err(invalid(
            "That text is in the document more than once. Which one? Give more of the words around it.",
        )),
    }
}

#[async_trait]
impl WriteTool for Change {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        only_text(&call)?;
        let arguments = &call.arguments.0;
        let old = argument(arguments, "old")
            .filter(|old| old.chars().count() <= MAX_OLD_CHARS)
            .ok_or(invalid("Give the text to change, of at most 2,000 characters."))?;
        if old.contains(['\n', '\r']) {
            return Err(invalid(
                "Dobby can change text only within one paragraph. Give one at a time.",
            ));
        }
        let new = arguments["new"].as_str().map(str::trim);
        let new = new
            .filter(|new| new.chars().count() <= MAX_NEW_CHARS)
            .ok_or(invalid("Give the new text, of at most 20,000 characters."))?;
        if old == new {
            return Err(invalid("The new text is the same as the old one."));
        }
        let title = argument(arguments, "title").ok_or(invalid("Say which document."))?;
        let document = document(app, Place::Google, title).await?;
        if document.place != Place::Google || document.kind != Kind::Text {
            return Err(invalid("Dobby can change text only inside a Google Doc."));
        }
        check_that_it_is_there_once(app, &document.id, old).await?;
        let card = named("Change text in this document?", &document)?;
        let card = card.then("\nOld text:").exact(old);
        let card = if new.is_empty() {
            card.then("Nothing takes its place: the text is removed.")
        } else {
            card.then("New text:").exact(new)
        };
        let parameters = json!({"document": document.id, "old": old, "new": new});
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let (id, old) = (parameter(parameters, "document")?, parameter(parameters, "old")?);
        // Someone can have changed the document since the card. So far nothing is written.
        check_that_it_is_there_once(app, id, old).await.map_err(unchanged)?;
        let arguments = json!({
            "document_id": id, "find_text": old, "replace_text": parameter(parameters, "new")?,
            "match_case": true, "search_by_regex": false,
        });
        let answer = app.call_service(Service::GoogleDocs, docs::REPLACE, arguments).await?;
        let text = match changed_places(&answer).ok_or(Error::new(ErrorKind::Unsure, CONTEXT))? {
            0 => {
                return Err(Error::new(ErrorKind::NotFound, CONTEXT).told(
                    "Google Docs found nothing to change. Text over several paragraphs has to be changed there.",
                ));
            }
            1 => "The text is changed.".to_owned(),
            places => format!(
                "It was there {places} times by then, and Dobby changed all of them. Check the document."
            ),
        };
        done(&text, Place::Google, Some(id.to_owned()))
    }
}

/// In how many places Google replaced the text. `None` when its answer doesn't say: then nobody knows
/// whether something changed.
fn changed_places(answer: &Value) -> Option<u64> {
    let replaced =
        answer::list(answer, &["replies"])?.first()?.get("replaceAllText")?.as_object()?;
    // Google leaves the number out when it is zero.
    replaced.get("occurrencesChanged").map_or(Some(0), Value::as_u64)
}

/// For a failure before the first write.
pub fn unchanged(error: Error) -> Error {
    if error.kind().had_no_effect() {
        return error;
    }
    error
        .with_kind(ErrorKind::Conflict)
        .told("Dobby couldn't check the document again, so nothing was changed. Ask once more.")
}
