//! Pages in Notion and files in Google Drive. For officers: Dobby sees everything that was shared
//! with its accounts, and can't tell which officer may see what.
//!
//! Titles and content were written by anyone. They are shown to the person who asked and never go
//! to the chat model.

mod changes;
mod commands;
mod edit;
mod folders;
mod insiders;
mod links;
mod places;
mod read;
mod usual;

use crate::{
    App, Feature, HelpEntry,
    command::CommandSpec,
    tool::{Effect, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::ApprovalRule,
    output::{Message, Visibility},
    ports::model::ToolDefinition,
};
use dobby_store::Setting;
pub use places::notion_address;
use places::{Document, Owner, Place};
use serde_json::{Value, json};
pub use usual::page_from_link;

/// The ID of the Notion page that new pages go under, unless someone names another.
pub const NOTION_PARENT: Setting<String> = Setting::new("notion.parent_page").logged();

pub struct Documents;

impl Feature for Documents {
    fn name(&self) -> &'static str {
        "documents"
    }

    fn help(&self) -> Vec<HelpEntry> {
        let entry =
            |usage, description| HelpEntry { usage, description, access: AccessLevel::Officer };
        vec![
            entry(
                "/notion search",
                "Find documents in Notion by title, and in Google Drive also by text",
            ),
            entry("/notion note", "Create a Notion page, after you confirm it"),
            entry(
                "@Dobby, or a DM",
                "Ask about a Notion page or Google Doc, add text, or change text in a Google Doc. Create \
                 folders and move files in Drive. Give the title or link",
            ),
            entry(
                "@Dobby, or a DM",
                "Share a file in Drive, or move it to the trash. A second officer has to approve the trash, \
                 and whatever opens a file to people who aren't active officers",
            ),
        ]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::new::<commands::Notion>(
            AccessLevel::Officer,
            Visibility::Private,
            commands::NotionCommand,
        )]
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let text = |description: &str| json!({"type": "string", "description": description});
        let title = text("The exact title of the document, or its link");
        let place = json!({"type": "string", "enum": ["notion", "google"]});
        let tool = |name, description, properties: Value, required: Value, effect| ToolSpec {
            definition: ToolDefinition {
                name,
                description,
                parameters: json!({
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                }),
            },
            access: AccessLevel::Officer,
            effect,
        };
        vec![
            tool(
                "find_documents",
                "Finds documents in Notion by their title, and in Google Drive also by their text",
                json!({"words": text("Words from the title or text, or a link")}),
                json!(["words"]),
                Effect::Read(Box::new(Find)),
            ),
            tool(
                "read_document",
                "Answers a question from one Notion page or Google Doc",
                json!({"place": place, "title": title, "question": text("What they want to know")}),
                json!(["place", "title", "question"]),
                Effect::Read(Box::new(read::Read)),
            ),
            tool(
                "create_document",
                "Drafts a new Notion page or Google Doc",
                json!({
                    "place": place,
                    "title": text("The new document's title"),
                    "text": text("The complete text"),
                    "parent": {
                        "type": ["string", "null"],
                        "description": "Notion only: the exact title or link of the page to put it under",
                    },
                }),
                json!(["place", "title", "text", "parent"]),
                confirmed(changes::Create),
            ),
            tool(
                "add_to_document",
                "Drafts text to add at the end of a Notion page or Google Doc",
                json!({"place": place, "title": title, "text": text("The complete text to add")}),
                json!(["place", "title", "text"]),
                confirmed(changes::Add),
            ),
            tool(
                "change_document_text",
                "Drafts replacing a text inside a Google Doc with another one",
                json!({
                    "title": title,
                    "old": text("The text as it is there now, word for word, within one paragraph"),
                    "new": text("What takes its place. Empty to remove the text"),
                }),
                json!(["title", "old", "new"]),
                confirmed(edit::Change),
            ),
            tool(
                "create_folder",
                "Drafts a new folder in Google Drive",
                json!({
                    "title": text("The folder's name"),
                    "parent": {
                        "type": ["string", "null"],
                        "description": "The exact name or link of the folder to put it in, if they said one",
                    },
                }),
                json!(["title", "parent"]),
                confirmed(folders::CreateFolder),
            ),
            tool(
                "move_file",
                "Drafts moving a file in Google Drive into another folder",
                json!({
                    "title": text("The exact title of the file, or its link"),
                    "folder": text("The exact name of the folder to move it to, or its link"),
                }),
                json!(["title", "folder"]),
                confirmed(folders::Move),
            ),
            tool(
                "share_document",
                "Drafts sharing a file in Google Drive with one person",
                json!({
                    "title": title,
                    "email": text("That person's email address"),
                    "role": {"type": "string", "enum": ["reader", "commenter", "writer"]},
                }),
                json!(["title", "email", "role"]),
                confirmed(changes::Share),
            ),
            tool(
                "trash_document",
                "Drafts moving a file in Google Drive to the trash",
                json!({"title": title}),
                json!(["title"]),
                confirmed(changes::Trash),
            ),
        ]
    }
}

fn confirmed(tool: impl WriteTool + 'static) -> Effect {
    Effect::Write(ApprovalRule::Requester, Box::new(tool))
}

const CONTEXT: &str = "working with documents";

fn invalid(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, CONTEXT).told(told)
}

/// An argument's text. Empty is the same as missing.
fn argument<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments[name].as_str().map(str::trim).filter(|text| !text.is_empty())
}

struct Find;

#[async_trait]
impl ReadTool for Find {
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput> {
        let words = argument(&call.arguments.0, "words").ok_or(invalid("Say what to look for."))?;
        if let Some((place, id)) = links::named_by(words)? {
            let found = place.open(app, &id).await?;
            return Ok(Message::new(format!("{}:", place.name()))
                .then(line(&found))
                .cite(found.link()?)
                .into());
        }
        let (notion, google) =
            tokio::join!(Place::Notion.search(app, words), Place::Google.search(app, words));
        // With one of the two connected, it is no news that the other is not.
        let is_news = |error: &Error| error.kind() != ErrorKind::NotConfigured;
        let (notion, google) = match (notion, google) {
            (Err(notion), Err(google)) => {
                return Err(if is_news(&notion) { notion } else { google });
            }
            both => both,
        };
        let failed =
            [(Place::Notion, notion.as_ref().err()), (Place::Google, google.as_ref().err())]
                .into_iter()
                .find_map(|(place, error)| error.filter(|error| is_news(error)).map(|_| place));
        let mut message = Message::default();
        for (place, found) in [(Place::Notion, notion), (Place::Google, google)] {
            let Ok(found) = found else { continue };
            if found.is_empty() {
                continue;
            }
            message = message.then(format!("{}:", place.name()));
            for document in found {
                message = message.then(line(&document)).cite(document.link()?);
            }
            message = message.then("\n");
        }
        if message == Message::default() {
            message = message.then("Dobby found no document with those words.\n");
        }
        if let Some(place) = failed {
            message =
                message.then(format!("{} didn't answer, so this may not be all.", place.name()));
        }
        Ok(message.into())
    }
}

fn line(document: &Document) -> String {
    let title = document.title.replace(['\n', '\r'], " ");
    // Anyone can share a file with the club's address and fill it with words that people look for.
    let whose = match document.owner {
        Owner::Club => "",
        Owner::SharedDrive => "(in a shared drive) ",
        Owner::SomeoneElse => "(not the club's) ",
        Owner::Unknown => "(perhaps not the club's) ",
    };
    format!("\n- {title} {whose}")
}
