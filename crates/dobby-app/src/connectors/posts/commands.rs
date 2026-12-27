use super::instagram::Recent;
use crate::{
    App,
    command::{CommandCall, CommandHandler, attachment},
    tool::{ReadTool, ToolCall},
};
use async_trait::async_trait;
use dobby_core::{Hidden, Result, output::Message};
use serde_json::json;
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::channel::Attachment;

#[derive(CommandModel, CreateCommand)]
#[command(name = "instagram", desc = "Post to the club's Instagram")]
pub enum Instagram {
    #[command(name = "posts")]
    Posts(Posts),
    #[command(name = "post")]
    Post(Post),
    #[command(name = "story")]
    Story(Story),
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "posts", desc = "List our latest posts, numbered")]
pub struct Posts {}

#[derive(CommandModel, CreateCommand)]
#[command(name = "post", desc = "Post a picture, after two officers confirm it")]
pub struct Post {
    /// A JPEG of at most 8 MB
    picture: Attachment,
    /// The caption
    #[command(max_length = 2200)]
    caption: Option<String>,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "story", desc = "Post a story, after two officers confirm it")]
pub struct Story {
    /// The number of one of our posts, from /instagram posts
    #[command(min_value = 1, max_value = 10)]
    post: Option<i64>,
    /// Or a JPEG of at most 8 MB
    picture: Option<Attachment>,
}

pub struct InstagramCommand;

#[async_trait]
impl CommandHandler for InstagramCommand {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        match call.options()? {
            Instagram::Posts(Posts {}) => {
                let call = ToolCall { caller, arguments: Hidden(json!({})), files: vec![] };
                Ok(Recent.run(app, call).await?.message)
            }
            Instagram::Post(Post { picture, caption }) => {
                let files = vec![attachment(&picture)];
                let post = json!({"caption": caption});
                app.ask_approval("post_to_instagram", caller, post, files).await
            }
            Instagram::Story(Story { post, picture }) => {
                let files = picture.iter().map(attachment).collect();
                let story = json!({"post_number": post});
                app.ask_approval("post_instagram_story", caller, story, files).await
            }
        }
    }
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "linkedin", desc = "Post to the club's LinkedIn")]
pub enum LinkedIn {
    #[command(name = "post")]
    Post(Text),
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "post", desc = "Post a text, after two officers confirm it")]
pub struct Text {
    /// The complete post
    #[command(max_length = 3000)]
    text: String,
}

pub struct LinkedInCommand;

#[async_trait]
impl CommandHandler for LinkedInCommand {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let LinkedIn::Post(Text { text }) = call.options()?;
        app.ask_approval("post_to_linkedin", caller, json!({"text": text}), vec![]).await
    }
}
