use super::Find;
use crate::{
    App,
    command::{CommandCall, CommandHandler},
    tool::{ReadTool, ToolCall},
};
use async_trait::async_trait;
use dobby_core::{Hidden, Result, output::Message};
use serde_json::json;
use twilight_interactions::command::{CommandModel, CreateCommand};

#[derive(CommandModel, CreateCommand)]
#[command(name = "notion", desc = "Search Notion or create a page")]
pub enum Notion {
    #[command(name = "search")]
    Search(Search),
    #[command(name = "note")]
    Note(Note),
}

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "search",
    desc = "Find documents in Notion by title, and in Google Drive also by text"
)]
pub struct Search {
    /// Words from the title, or a link
    #[command(max_length = 500)]
    words: String,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "note", desc = "Create a Notion page, after you confirm it")]
pub struct Note {
    /// The page's title
    #[command(max_length = 200)]
    title: String,
    /// The page's text
    text: String,
    /// The exact title or the link of the page to put it under
    #[command(max_length = 500)]
    parent: Option<String>,
}

pub struct NotionCommand;

#[async_trait]
impl CommandHandler for NotionCommand {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        match call.options()? {
            Notion::Search(Search { words }) => {
                let arguments = Hidden(json!({"words": words}));
                let call = ToolCall { caller, arguments, files: vec![] };
                Ok(Find.run(app, call).await?.message)
            }
            Notion::Note(Note { title, text, parent }) => {
                let page =
                    json!({"place": "notion", "title": title, "text": text, "parent": parent});
                app.ask_approval("create_document", caller, page, vec![]).await
            }
        }
    }
}
