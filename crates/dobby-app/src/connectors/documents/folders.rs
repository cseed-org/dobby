//! Folders in Google Drive: making one, and moving a file into one.

use super::{
    CONTEXT, argument,
    changes::{done, file, name, named, only_text, parameter, target, title},
    edit::unchanged,
    invalid,
    places::{Document, Kind, Owner, Place, folder},
};
use crate::{
    App,
    connectors::{actions::drive, answer},
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{Error, ErrorKind, Hidden, Result, output::Message, ports::connectors::Service};
use serde_json::{Value, json};

/// The folder's exact title and a link to check that it is the right one.
fn show(card: Message, folder: &Document) -> Result<Message> {
    let card = card.then(" ").cite(folder.link()?).exact(&folder.title);
    Ok(if folder.owner == Owner::Club {
        card
    } else {
        card.then(
            "**Careful:** Dobby can't tell that this folder is the club's. Open it and check who can see it.",
        )
    })
}

pub struct CreateFolder;

#[async_trait]
impl WriteTool for CreateFolder {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        only_text(&call)?;
        let arguments = &call.arguments.0;
        let title = title(arguments)?;
        let mut parameters = json!({"title": title});
        let mut card = Message::new("Create this folder in Google Drive?").exact(title);
        if let Some(parent) = argument(arguments, "parent") {
            let parent = folder(app, parent).await?;
            card = show(card.then("It goes into this folder:"), &parent)?;
            parameters["parent"] = json!(parent.id);
        } else {
            card = card.then("It goes to the top of the Drive of the club's account.");
        }
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        Ok(match parameters["parent"].as_str() {
            Some(parent) => format!("document:{parent}"),
            None => "google:new".to_owned(),
        })
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let mut arguments = json!({"name": parameter(parameters, "title")?});
        if let Some(parent) = parameters["parent"].as_str() {
            arguments["parent_id"] = json!(parent);
        }
        let answer =
            app.call_service(Service::GoogleDrive, drive::CREATE_FOLDER, arguments).await?;
        let id = answer::text(&answer, &["id"]).filter(|id| answer::is_id(id));
        done("The folder is there.", Place::Google, id)
    }
}

pub struct Move;

#[async_trait]
impl WriteTool for Move {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let arguments = &call.arguments.0;
        let to = argument(arguments, "folder").ok_or(invalid("Say which folder to move it to."))?;
        let file = file(app, name(arguments)?).await?;
        let to = folder(app, to).await?;
        if file.folder.as_ref() == Some(&to.id) {
            return Err(invalid("The file is already in that folder."));
        }
        let card = named("Move this file?", &file)?.then("\nFrom:");
        let from = match &file.folder {
            Some(id) => Place::Google.open(app, id).await.ok(),
            None => None,
        };
        let card = match from {
            Some(from) => card.then(" ").cite(from.link()?).exact(&from.title),
            None => card.then(" a folder that the club's account can't see."),
        };
        let card = show(card.then("To:"), &to)?;
        let card = card.then("Everyone who can open the new folder can then open the file.");
        let parameters = json!({"document": file.id, "from": file.folder, "to": to.id});
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let (id, to) = (parameter(parameters, "document")?, parameter(parameters, "to")?);
        let from = parameters["from"].as_str();
        // Someone can have moved it since the card. So far nothing is changed.
        let now = Place::Google.open(app, id).await.map_err(unchanged)?;
        if now.folder.as_deref() != from {
            return Err(Error::new(ErrorKind::Conflict, CONTEXT).told(
                "Dobby can't see that file in the folder on the card any more, so it moved nothing. Ask once more.",
            ));
        }
        let mut arguments = json!({"file_id": id, "add_parents": to, "supports_all_drives": true});
        if let Some(from) = from {
            arguments["remove_parents"] = json!(from);
        }
        app.call_service(Service::GoogleDrive, drive::MOVE, arguments).await?;
        done("The file is moved.", Place::Google, Some(id.to_owned()))
    }
}

/// Whether something can be put into it.
pub fn is_folder(document: &Document) -> bool {
    document.place == Place::Google && document.kind == Kind::Folder
}
