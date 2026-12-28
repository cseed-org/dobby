use super::{
    CONTEXT, NOTION_PARENT, argument,
    insiders::{Reach, whose},
    invalid,
    places::{Document, Kind, Place, document, link},
};
use crate::{
    App,
    connectors::{
        actions::{docs, drive, notion},
        answer, is_email,
    },
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{Error, ErrorKind, Hidden, Result, output::Message, ports::connectors::Service};
use serde_json::{Value, json};

const MAX_TITLE_CHARS: usize = 200;
const MAX_TEXT_CHARS: usize = 20_000;
/// Notion's limits: characters in one text, and paragraphs in one request.
const NOTION_TEXT_CHARS: usize = 2000;
const NOTION_PARAGRAPHS: usize = 100;

pub fn title(arguments: &Value) -> Result<&str> {
    argument(arguments, "title")
        .filter(|title| title.chars().count() <= MAX_TITLE_CHARS)
        .ok_or(invalid("Give a title of at most 200 characters."))
}

/// How they named a document that exists.
pub fn name(arguments: &Value) -> Result<&str> {
    argument(arguments, "title").ok_or(invalid("Say which document."))
}

fn text(arguments: &Value) -> Result<&str> {
    argument(arguments, "text")
        .filter(|text| text.chars().count() <= MAX_TEXT_CHARS)
        .ok_or(invalid("Give a text of at most 20,000 characters."))
}

pub fn parameter<'a>(parameters: &'a Value, name: &str) -> Result<&'a str> {
    parameters[name].as_str().ok_or(Error::new(ErrorKind::InvalidInput, CONTEXT))
}

fn place(parameters: &Value) -> Result<Place> {
    Place::parse(parameters["place"].as_str().unwrap_or_default())
}

/// The existing document that the parameters name.
pub fn target(parameters: &Value) -> Result<String> {
    Ok(format!("document:{}", parameter(parameters, "document")?))
}

pub fn done(text: &str, place: Place, id: Option<String>) -> Result<ToolOutput> {
    let mut message = Message::new(text);
    if let Some(id) = &id {
        message = message.link(link(place, id)?);
    }
    Ok(ToolOutput { message, for_model: None, external_id: id })
}

/// Otherwise the person could believe that their file is part of it.
pub fn only_text(call: &ToolCall) -> Result<()> {
    if call.files.is_empty() {
        return Ok(());
    }
    Err(invalid("Dobby can put only text into a document. Ask again without the file."))
}

pub struct Create;

#[async_trait]
impl WriteTool for Create {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        only_text(&call)?;
        let arguments = &call.arguments.0;
        let (title, text) = (title(arguments)?, text(arguments)?);
        let mut parameters = json!({"place": arguments["place"], "title": title, "text": text});
        let mut card = Message::new("Create this ");
        match place(arguments)? {
            Place::Google => card = card.then("Google Doc?"),
            Place::Notion => {
                card = card.then("Notion page?");
                if let Some(parent) = argument(arguments, "parent") {
                    let parent = document(app, Place::Notion, parent).await?;
                    if parent.place != Place::Notion {
                        return Err(invalid("That is a link to Google. Give a page in Notion."));
                    }
                    card = card.then(" It goes under this page: ").cite(parent.link()?);
                    card = card.exact(&parent.title);
                    parameters["parent"] = json!(parent.id);
                } else {
                    let parent = app.services.store.settings().get(&NOTION_PARENT).await?;
                    let parent = parent.filter(|id| answer::is_id(id)).ok_or(invalid(
                        "Name the Notion page to put it under. An admin can also choose a \
                         usual one on Dobby's page.",
                    ))?;
                    card = card
                        .then(" It goes under the usual page. ")
                        .cite(link(Place::Notion, &parent)?);
                    parameters["parent"] = json!(parent);
                }
            }
        }
        let card = card.then("\nTitle:").exact(title).then("Text:").exact(text);
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        Ok(match place(parameters)? {
            Place::Google => "google:new".to_owned(),
            Place::Notion => format!("notion:{}", parameter(parameters, "parent")?),
        })
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let (title, text) = (parameter(parameters, "title")?, parameter(parameters, "text")?);
        let place = place(parameters)?;
        let (service, action, arguments) = match place {
            Place::Google => {
                (Service::GoogleDocs, docs::CREATE, json!({"title": title, "text": text}))
            }
            Place::Notion => {
                let parent = parameter(parameters, "parent")?;
                let page = json!({"parent_id": parent, "title": title, "markdown": text});
                (Service::Notion, notion::CREATE_PAGE, page)
            }
        };
        let answer = app.call_service(service, action, arguments).await?;
        let id = answer::text(&answer, &["documentId", "document_id", "id"]);
        done("The document is there.", place, id.filter(|id| answer::is_id(id)))
    }
}

/// One block for each line, and more for a line that is too long for one.
fn paragraphs(text: &str) -> Vec<Value> {
    let mut blocks = Vec::new();
    for line in text.lines() {
        let characters: Vec<char> = line.chars().collect();
        // Notion counts UTF-16 units, of which a character has at most two.
        let parts: Vec<String> =
            characters.chunks(NOTION_TEXT_CHARS / 2).map(|part| part.iter().collect()).collect();
        let parts: Vec<Value> = parts
            .into_iter()
            .map(|part| json!({"type": "text", "text": {"content": part}}))
            .collect();
        blocks.push(json!({
            "object": "block", "type": "paragraph", "paragraph": {"rich_text": parts},
        }));
    }
    blocks
}

pub struct Add;

#[async_trait]
impl WriteTool for Add {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        only_text(&call)?;
        let arguments = &call.arguments.0;
        let text = text(arguments)?;
        let place = place(arguments)?;
        let document = document(app, place, name(arguments)?).await?;
        let place = document.place;
        if place == Place::Notion && text.lines().count() > NOTION_PARAGRAPHS {
            return Err(invalid("Notion takes 100 lines at a time. Shorten the text."));
        }
        if document.kind != Kind::Text {
            return Err(invalid("Dobby can add text only to a Google Doc, not to that file."));
        }
        let card = named("Add text to the end of this document?", &document)?;
        let card = card.then("\nText to add:").exact(text);
        let parameters = json!({"place": place.as_str(), "document": document.id, "text": text});
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let (id, text) = (parameter(parameters, "document")?, parameter(parameters, "text")?);
        let place = place(parameters)?;
        let (service, action, arguments) = match place {
            Place::Google => (
                Service::GoogleDocs,
                docs::ADD_TEXT,
                json!({
                    "document_id": id, "text_to_insert": format!("\n{text}"), "append_to_end": true,
                }),
            ),
            Place::Notion => (
                Service::Notion,
                notion::ADD_TO_PAGE,
                json!({"block_id": id, "children": paragraphs(text)}),
            ),
        };
        app.call_service(service, action, arguments).await?;
        done("The text is added.", place, Some(id.to_owned()))
    }
}

/// The question, with the document's exact title and a link to check that it is the right one.
pub fn named(question: &str, document: &Document) -> Result<Message> {
    let card = Message::new(question).then(" ").cite(document.link()?);
    let card = card.exact(&document.title);
    Ok(match document.owner.warning() {
        Some(warning) => card.then(warning).then("\n"),
        None => card,
    })
}

/// The one file in Drive with this title or link. Not a folder: the card would not show what is in it.
pub async fn file(app: &App, name: &str) -> Result<Document> {
    let document = document(app, Place::Google, name).await?;
    if document.place != Place::Google {
        return Err(invalid("That is a page in Notion. Dobby does this only in Google Drive."));
    }
    match document.kind {
        Kind::Text | Kind::Other => Ok(document),
        Kind::Folder => Err(invalid("That is a folder. Do this in Google Drive.")),
        Kind::Unknown => Err(invalid(
            "Dobby can't tell whether that is a file or a folder. Do this in Google Drive.",
        )),
    }
}

pub struct Share;

#[async_trait]
impl WriteTool for Share {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let arguments = &call.arguments.0;
        let email = argument(arguments, "email").filter(|email| is_email(email));
        let email = email.ok_or(invalid("Give the email address of one person."))?;
        let role = argument(arguments, "role").unwrap_or_default();
        let may = match role {
            "reader" => "read it",
            "commenter" => "read it and comment",
            "writer" => "change it",
            _ => return Err(invalid("Say whether they may read, comment or change it.")),
        };
        let document = file(app, name(arguments)?).await?;
        let card = named("Share this file?", &document)?;
        let card = card.then(format!("This person can then {may}, and gets an email:"));
        let card = card.exact(email);
        let whose = whose(app, call.caller.user, vec![email.into()]).await;
        let card = match whose {
            Reach::Officers => card,
            Reach::Others => card.then(
                "**A second officer has to approve this:** no active officer signs in to the dashboard with \
                 that address.",
            ),
            Reach::Unknown => card.then(
                "**A second officer has to approve this:** Dobby can't tell right now whether that is an \
                 active officer's address.",
            ),
        };
        let parameters = json!({
            "document": document.id, "email": email, "role": role,
            "to_officer": whose == Reach::Officers,
        });
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    fn needs_second(&self, parameters: &Value) -> bool {
        parameters["to_officer"] != true
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let id = parameter(parameters, "document")?;
        let email = parameter(parameters, "email")?;
        // They can have left since the card.
        if !self.needs_second(parameters)
            && whose(app, call.requester, vec![email.into()]).await != Reach::Officers
        {
            return Err(Error::new(ErrorKind::Conflict, CONTEXT).told(
                "Dobby can't tell any more that this is an active officer's address, so it shared nothing. \
                 Ask once more, then a second officer has to approve it too.",
            ));
        }
        let arguments = json!({
            "file_id": id,
            "type": "user",
            "role": parameter(parameters, "role")?,
            "email_address": email,
            "supports_all_drives": true,
        });
        app.call_service(Service::GoogleDrive, drive::SHARE, arguments).await?;
        done("The file is shared.", Place::Google, Some(id.to_owned()))
    }
}

pub struct Trash;

#[async_trait]
impl WriteTool for Trash {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let document = file(app, name(&call.arguments.0)?).await?;
        let question = "Move this to the trash? Google deletes it for good after 30 days.";
        let card = named(question, &document)?;
        Ok(Proposal { parameters: Hidden(json!({"document": document.id})), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    /// Always. The tool's own rule asks only for the requester, so that others in the channel learn from no
    /// answer which files there are.
    fn needs_second(&self, _: &Value) -> bool {
        true
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let id = parameter(&call.parameters.0, "document")?;
        app.call_service(Service::GoogleDrive, drive::TRASH, json!({"file_id": id})).await?;
        let mut output = done("It is in Google Drive's trash.", Place::Google, None)?;
        output.external_id = Some(id.to_owned());
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notion_gets_a_block_for_each_line_and_short_enough_texts() {
        let blocks = paragraphs(&format!("one\n\n{}", "ü".repeat(2500)));
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0]["paragraph"]["rich_text"][0]["text"]["content"], "one");
        assert_eq!(blocks[1]["paragraph"]["rich_text"], json!([]));
        assert_eq!(blocks[2]["paragraph"]["rich_text"].as_array().unwrap().len(), 3);
    }
}
