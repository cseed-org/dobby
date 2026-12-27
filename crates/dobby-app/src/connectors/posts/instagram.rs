//! Publishing takes two steps: a draft that nobody can see, and then the post.

use super::{
    invalid, no_account, parameter,
    picture::{self, Picture},
};
use crate::{
    App,
    connectors::{actions::instagram, answer},
    tool::{ApprovedCall, Proposal, ReadTool, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    output::{Link, LinkPolicy, Message},
    ports::connectors::Service,
};
use reqwest::Url;
use serde_json::{Value, json};
use std::{net::IpAddr, time::Duration};

/// Instagram's limit.
const MAX_CAPTION_CHARS: usize = 2200;
const MAX_URL_CHARS: usize = 2000;
const RECENT: usize = 10;
/// For Instagram to fetch the image or video; the whole action has two minutes.
const WAIT_SECONDS: u32 = 60;
/// For finding the link of a new post.
const LINK_TIME: Duration = Duration::from_secs(10);

struct Account {
    id: String,
    name: String,
}

async fn account(app: &App) -> Result<Account> {
    let arguments = json!({"ig_user_id": "me", "fields": "id,user_id,username"});
    let answer = app.call_service(Service::Instagram, instagram::ACCOUNT, arguments).await?;
    let id = answer::text(&answer, &["user_id", "id"]).filter(|id| answer::is_id(id));
    let name = answer::text(&answer, &["username"]);
    let (Some(id), Some(name)) = (id, name) else { return Err(no_account()) };
    Ok(Account { id, name })
}

struct Media {
    id: String,
    caption: String,
    is_video: bool,
    /// Where the image or video is. Carousels have none.
    url: Option<String>,
    link: Option<Link>,
}

/// The latest posts, newest first.
async fn recent(app: &App) -> Result<Vec<Media>> {
    let arguments = json!({
        "ig_user_id": "me",
        "fields": "id,caption,media_type,media_url,permalink",
        "limit": RECENT,
    });
    let answer = app.call_service(Service::Instagram, instagram::POSTS, arguments).await?;
    let posts = answer::list(&answer, &["data"])
        .ok_or(Error::new(ErrorKind::Unavailable, "reading Instagram posts"))?;
    let sites = LinkPolicy::new(["www.instagram.com".to_owned()]);
    let media = posts.iter().take(RECENT).map(|post| {
        let field = |name| post[name].as_str().map(str::to_owned);
        Media {
            id: field("id").unwrap_or_default(),
            caption: field("caption").unwrap_or_default(),
            is_video: post["media_type"] == "VIDEO",
            url: field("media_url").filter(|_| post["media_type"] != "CAROUSEL_ALBUM"),
            link: field("permalink").and_then(|url| sites.link("Open", &url).ok()),
        }
    });
    Ok(media.collect())
}

pub struct Recent;

#[async_trait]
impl ReadTool for Recent {
    async fn run(&self, app: &App, _: ToolCall) -> Result<ToolOutput> {
        let posts = recent(app).await?;
        if posts.is_empty() {
            return Ok(Message::new("There are no Instagram posts yet.").into());
        }
        let mut message = Message::new("Latest Instagram posts:");
        for (number, post) in (1..).zip(posts) {
            let first_line = post.caption.lines().next().unwrap_or_default();
            let mut caption: String = first_line.chars().take(100).collect();
            if caption.is_empty() {
                caption.push_str("(no caption)");
            }
            message = message.then(format!("\n{number}. {caption} "));
            if let Some(link) = post.link {
                message = message.cite(link);
            }
        }
        Ok(message.into())
    }
}

/// Instagram fetches it, so it has to be reachable for everyone.
fn check_media_url(text: &str) -> Result<()> {
    let refuse = || invalid("The image needs a public https address that anyone can open.");
    let url = Url::parse(text).map_err(|error| refuse().caused_by(error))?;
    // The parser writes every form of an IPv4 address as four numbers. IPv6 has no dots.
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    let is_public = host.contains('.')
        && ![".local", ".internal", ".localhost"].iter().any(|end| host.ends_with(end))
        && host.parse::<IpAddr>().is_err();
    let is_plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    // What people approve is what is sent, so it may not mean something else once parsed.
    let is_clean = text.is_ascii() && !text.contains(|c: char| c.is_whitespace() || c.is_control());
    if url.scheme() == "https" && is_public && is_plain && is_clean && text.len() <= MAX_URL_CHARS {
        Ok(())
    } else {
        Err(refuse())
    }
}

/// Makes the draft and publishes it. `media` are the draft's own arguments.
async fn publish(app: &App, call: &ApprovedCall, mut media: Value) -> Result<String> {
    const CONTEXT: &str = "publishing on Instagram";
    let account = parameter(&call.parameters.0, "account")?;
    media["ig_user_id"] = json!(account);
    let nothing_posted = || {
        Error::new(ErrorKind::InvalidInput, CONTEXT)
            .told("Instagram didn't accept the image or video, so nothing was posted.")
    };
    // A draft is invisible, so whatever goes wrong here, nothing was posted.
    let draft =
        app.call_service(Service::Instagram, instagram::PREPARE, media).await.map_err(|error| {
            if error.kind().had_no_effect() { error } else { nothing_posted().caused_by(error) }
        })?;
    let draft = answer::text(&draft, &["id", "creation_id"]);
    let draft = draft.filter(|id| answer::is_id(id)).ok_or_else(nothing_posted)?;
    let arguments = json!({
        "ig_user_id": account, "creation_id": draft, "max_wait_seconds": WAIT_SECONDS,
    });
    let posted = app.call_service(Service::Instagram, instagram::PUBLISH, arguments).await?;
    // Without the ID it is not certain that it is there.
    answer::text(&posted, &["id"])
        .filter(|id| answer::is_id(id))
        .ok_or(Error::new(ErrorKind::Unsure, CONTEXT))
}

fn target(parameters: &Value) -> Result<String> {
    Ok(format!("instagram:{}", parameter(parameters, "account")?))
}

fn question(what: &str, account: &Account) -> Message {
    let name = &account.name;
    Message::new(format!("Publish this {what} on Instagram as @{name}? Everyone can see it."))
}

pub struct Post;

#[async_trait]
impl WriteTool for Post {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let caption = call.arguments.0["caption"].as_str().unwrap_or_default().trim();
        if caption.chars().count() > MAX_CAPTION_CHARS {
            return Err(invalid("Instagram allows 2,200 characters in a caption. Shorten it."));
        }
        let picture = Picture::attached(app, &call).await?;
        let account = account(app).await?;
        let mut card = question("picture", &account);
        if picture.has_odd_shape() {
            card = card
                .then("\nInstagram may refuse its shape: it takes 4:5 (upright) to 1.91:1 (wide).");
        }
        card = if caption.is_empty() {
            card.then("\nIt has no caption.")
        } else {
            card.then("\nCaption:").exact(caption)
        };
        let parameters =
            json!({"account": account.id, "picture": picture.parameter(), "caption": caption});
        Ok(Proposal { parameters: Hidden(parameters), card: card.file(picture.file) })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let media = json!({
            "image_url": picture::approved(&call)?,
            "caption": parameter(&call.parameters.0, "caption")?,
        });
        let id = publish(app, &call, media).await?;
        let mut message = Message::new("Posted on Instagram.");
        // Only for the link: the post is there. Waiting longer could use up the action's time, and
        // then Dobby would say that it can't tell.
        if let Ok(Ok(posts)) = tokio::time::timeout(LINK_TIME, recent(app)).await
            && let Some(link) = posts.into_iter().find(|post| post.id == id).and_then(|p| p.link)
        {
            message = message.link(link);
        }
        Ok(ToolOutput { message, for_model: None, external_id: Some(id) })
    }
}

pub struct Story;

#[async_trait]
impl WriteTool for Story {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let number = &call.arguments.0["post_number"];
        if number.is_null() {
            let picture = Picture::attached(app, &call).await?;
            let account = account(app).await?;
            let parameters = json!({"account": account.id, "picture": picture.parameter()});
            let card = question("story", &account).file(picture.file);
            return Ok(Proposal { parameters: Hidden(parameters), card });
        }
        if !call.files.is_empty() {
            return Err(invalid("Give either a picture or the number of one of our posts."));
        }
        let place = number.as_u64().and_then(|number| usize::try_from(number).ok());
        let place = place.and_then(|number| number.checked_sub(1));
        let mut posts = recent(app).await?;
        let post = place
            .filter(|place| *place < posts.len())
            .map(|place| posts.swap_remove(place))
            .ok_or(invalid("There is no post with that number in the latest ten."))?;
        let field = if post.is_video { "video_url" } else { "image_url" };
        let url = post.url.ok_or(invalid(
            "That post has several images, and Dobby can't make a story of those.",
        ))?;
        check_media_url(&url)?;
        let account = account(app).await?;
        let caption = if post.caption.is_empty() { "(no caption)" } else { &post.caption };
        let mut card =
            question("story", &account).then("\nIt shows the image or video of our post");
        if let Some(link) = post.link {
            card = card.then(" ").cite(link);
        }
        let card = card.then(":").exact(caption).then("Image or video:").exact(&url);
        let parameters = json!({"account": account.id, field: url});
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let mut media = json!({"media_type": "STORIES"});
        if parameters["picture"].is_object() {
            media["image_url"] = json!(picture::approved(&call)?);
        } else {
            let field = if parameters["video_url"].is_string() { "video_url" } else { "image_url" };
            media[field] = json!(parameter(parameters, field)?);
        }
        let id = publish(app, &call, media).await?;
        let message = Message::new("Posted the story on Instagram. It stays up for 24 hours.");
        Ok(ToolOutput { message, for_model: None, external_id: Some(id) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_that_everyone_can_open_are_taken() {
        for good in ["https://cdn.example.com/a.jpg", "https://cdn.example.com/a.jpg?ex=1&hm=2"] {
            assert!(check_media_url(good).is_ok(), "{good}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_CHARS));
        for bad in [
            "",
            "a photo of a picnic",
            "http://example.com/a.jpg",
            "https://user:pass@example.com/a.jpg",
            "https://example.com:8443/a.jpg",
            "https://localhost/a.jpg",
            "https://printer/a.jpg",
            "https://nas.local/a.jpg",
            "https://nas.internal./a.jpg",
            "https://127.0.0.1/a.jpg",
            "https://2130706433/a.jpg",
            "https://[::1]/a.jpg",
            "https://example.com/a\n.jpg",
            &long,
        ] {
            assert!(check_media_url(bad).is_err(), "{bad}");
        }
    }
}
