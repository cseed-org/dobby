use super::{invalid, no_account, parameter};
use crate::{
    App,
    connectors::{actions::linkedin, answer},
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Hidden, Result,
    output::{LinkPolicy, Message},
    ports::connectors::Service,
};
use serde_json::{Value, json};

/// LinkedIn's limit, which counts the backslashes too.
const MAX_CHARS: usize = 3000;

/// The post's text in LinkedIn's "little text format", where these characters mean something unless
/// a backslash is before them. A `#` before a letter stays, so that hashtags work; mentions don't,
/// because an `@` could name someone the card does not show.
fn little_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let is_hashtag = characters.peek().is_some_and(|next| next.is_alphabetic());
        if r"\|{}@[]()<>*_~".contains(character) || (character == '#' && !is_hashtag) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Whom Dobby posts as: the URN and the name.
async fn author(app: &App) -> Result<(String, String)> {
    let answer = app.call_service(Service::LinkedIn, linkedin::ACCOUNT, json!({})).await?;
    let urn = answer::text(&answer, &["author", "author_id", "author_urn", "urn"])
        .filter(|urn| urn.starts_with("urn:li:"))
        .or_else(|| Some(format!("urn:li:person:{}", answer::text(&answer, &["sub", "id"])?)))
        .filter(|urn| answer::is_id(urn))
        .ok_or_else(no_account)?;
    let name = answer::text(&answer, &["name", "localizedFirstName", "given_name"]);
    let name = name.unwrap_or_else(|| urn.clone());
    Ok((urn, name))
}

pub struct Post;

#[async_trait]
impl WriteTool for Post {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        if !call.files.is_empty() {
            // Otherwise the officers could believe that it is part of the post.
            return Err(invalid(
                "Dobby can post only text on LinkedIn. Ask again without the file.",
            ));
        }
        let text = call.arguments.0["text"].as_str().unwrap_or_default().trim();
        if text.is_empty() {
            return Err(invalid("A LinkedIn post needs a text."));
        }
        if little_text(text).chars().count() > MAX_CHARS {
            return Err(invalid("LinkedIn allows 3,000 characters in a post. Shorten it."));
        }
        let (author, name) = author(app).await?;
        let question = format!("Publish this on LinkedIn as {name}? Everyone can see it.");
        let card = Message::new(question).exact(text);
        Ok(Proposal { parameters: Hidden(json!({"author": author, "text": text})), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        Ok(format!("linkedin:{}", parameter(parameters, "author")?))
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let arguments = json!({
            "author": parameter(&call.parameters.0, "author")?,
            "commentary": little_text(parameter(&call.parameters.0, "text")?),
            "visibility": "PUBLIC",
            "lifecycleState": "PUBLISHED",
        });
        let answer = app.call_service(Service::LinkedIn, linkedin::POST, arguments).await?;
        let names = ["id", "share_id", "x_restli_id", "x-restli-id", "urn"];
        let id = answer::text(&answer, &names).filter(|id| answer::is_id(id));
        let mut message = Message::new("Posted on LinkedIn.");
        if let Some(urn) = id.as_deref().filter(|id| id.starts_with("urn:li:")) {
            let sites = LinkPolicy::new(["www.linkedin.com".to_owned()]);
            let url = format!("https://www.linkedin.com/feed/update/{urn}");
            message = message.link(sites.link("Open the post", &url)?);
        }
        Ok(ToolOutput { message, for_model: None, external_id: id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_characters_are_escaped_and_hashtags_are_not() {
        let text = "Join us (free) @[Ada](urn:li:person:1) #picnic a_b \\ 50% ünï";
        let sent = r"Join us \(free\) \@\[Ada\]\(urn:li:person:1\) #picnic a\_b \\ 50% ünï";
        assert_eq!(little_text(text), sent);
        assert_eq!(little_text("C# is #1, #über ##a #"), r"C\# is \#1, #über \##a \#");
    }
}
