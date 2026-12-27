//! The Notion page that new pages go under, as an admin chooses it on Dobby's page.

use super::{
    links::{ending_with_id, notion_id},
    places::Place,
    read::text,
};
use crate::App;
use dobby_core::{Error, ErrorKind, Result};
use reqwest::Url;
use std::time::Duration;

/// Someone is waiting for the page, and others for their turn to save.
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// The ID of the page that this link leads to, once the club's Notion account opened it. Every error
/// is `InvalidInput`, and its text is for the admin.
pub async fn page_from_link(app: &App, link: &str) -> Result<String> {
    let refuse =
        |text| Error::new(ErrorKind::InvalidInput, "choosing the usual Notion page").told(text);
    let id = id_in(link).ok_or(refuse(
        "That isn't a link to a Notion page. In Notion, open the page and choose Copy link. Nothing \
         was saved.",
    ))?;
    let opened = tokio::time::timeout(TIME_LIMIT, text(app, Place::Notion, &id)).await;
    let kind = match opened {
        Ok(Ok(_)) => return Ok(id),
        Ok(Err(error)) => error.kind(),
        Err(_) => ErrorKind::Timeout,
    };
    Err(refuse(match kind {
        ErrorKind::NotConfigured => {
            "Dobby isn't connected to Notion, or its sign-in there has expired. Nothing was saved."
        }
        ErrorKind::Timeout => "Notion didn't answer in time. Nothing was saved. Try again.",
        // Composio doesn't say whether the page or Notion was the problem.
        _ => {
            "Dobby can't open that page. Check that it is a page, not a database, and that it is \
             shared with the club's integration in Notion, or try again later. Nothing was saved."
        }
    }))
}

/// From a link of any host, as Notion's own come in several, or from the ID alone.
fn id_in(link: &str) -> Option<String> {
    let link = link.trim();
    match Url::parse(link) {
        Ok(url) => notion_id(&url),
        Err(_) => ending_with_id(link.trim_end_matches('/').rsplit('/').next()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pages_id_is_found_in_every_kind_of_link() {
        let id = "59833787-2cf9-4fdf-8782-e53db20768a5";
        let short = "598337872cf94fdf8782e53db20768a5";
        for link in [
            format!("https://www.notion.so/club/Meeting-notes-{short}?pvs=4"),
            format!("https://www.notion.so/{short}#part"),
            format!("https://club.notion.site/Caf%C3%A9-{short}/"),
            format!("https://www.notion.so/club/{}?v=1&p={short}&pm=s", "a".repeat(32)),
            format!(" {} ", short.to_uppercase()),
            id.to_owned(),
        ] {
            assert_eq!(id_in(&link).as_deref(), Some(id), "{link}");
        }
        for wrong in [
            "",
            "Meeting notes",
            "https://www.notion.so/club/Meeting-notes",
            "https://www.notion.so/59833787",
            "ééééééééééééééééééééééééééééééééé",
        ] {
            assert_eq!(id_in(wrong), None, "{wrong}");
        }
    }
}
