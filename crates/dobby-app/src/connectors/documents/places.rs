//! Finding documents. The services search; this code decides which one was meant.

use super::{CONTEXT, invalid};
use crate::{
    App,
    connectors::{
        actions::{drive, notion},
        answer,
    },
};
use dobby_core::{
    Error, ErrorKind, Result,
    output::{Link, LinkPolicy},
    ports::connectors::Service,
};
use serde_json::{Value, json};

const SHOWN: usize = 10;
/// To find one document, Dobby looks through this many at a time, and at most this many times.
const LOOKED_AT: usize = 50;
const MAX_PAGES: usize = 5;
const GOOGLE_DOC: &str = "application/vnd.google-apps.document";
const FIELDS: &str = "nextPageToken,incompleteSearch,files(id,name,mimeType,ownedByMe,driveId)";
const FOLDER: &str = "application/vnd.google-apps.folder";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Notion,
    Google,
}

pub struct Document {
    pub place: Place,
    pub id: String,
    pub title: String,
    /// A Google Doc, not another kind of file. Always true in Notion.
    pub has_text: bool,
    /// Whatever happens to a folder happens to everything in it.
    pub is_folder: bool,
    /// Owned by the club's account or in a shared drive. Anyone can share a file with the club's
    /// address, under any title. Always true in Notion, which has only what the club connected.
    pub is_ours: bool,
}

/// One page of a search.
struct Found {
    documents: Vec<Document>,
    next: Option<String>,
    /// There is more, and no way to get it.
    is_cut: bool,
}

impl Place {
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "notion" => Ok(Self::Notion),
            "google" => Ok(Self::Google),
            _ => Err(invalid("Say whether it is in Notion or in Google Drive.")),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Notion => "Notion",
            Self::Google => "Google Drive",
        }
    }

    /// Documents with these words in their title.
    pub async fn search(self, app: &App, words: &str) -> Result<Vec<Document>> {
        let query = match self {
            Self::Notion => words.to_owned(),
            Self::Google => format!("name contains '{}' and trashed = false", quoted(words)),
        };
        Ok(self.ask(app, &query, SHOWN, None).await?.documents)
    }

    /// The one document with exactly this title, apart from upper and lower case. A card that names
    /// it so tells nobody a title they did not already write.
    pub async fn find(self, app: &App, title: &str) -> Result<Document> {
        let query = match self {
            Self::Notion => title.to_owned(),
            Self::Google => format!("name = '{}' and trashed = false", quoted(title)),
        };
        let wanted = title.trim().to_lowercase();
        let mut only: Option<Document> = None;
        let mut page = None;
        for _ in 0..MAX_PAGES {
            let found = self.ask(app, &query, LOOKED_AT, page.as_deref()).await?;
            for document in found.documents {
                let is_same = document.title.trim().to_lowercase() == wanted;
                if !is_same || only.as_ref().is_some_and(|only| only.id == document.id) {
                    continue;
                }
                if only.replace(document).is_some() {
                    return Err(invalid(
                        "Several documents have that title, so Dobby can't tell which one you mean.",
                    ));
                }
            }
            if found.is_cut {
                break;
            }
            page = found.next;
            if page.is_none() {
                return only.ok_or(
                    Error::new(ErrorKind::NotFound, CONTEXT)
                        .told("Dobby found no document with exactly that title."),
                );
            }
        }
        // Another one with the same title could be in what Dobby did not see.
        Err(invalid(
            "Dobby couldn't look through everything, so it can't be sure which one you mean.",
        ))
    }

    async fn ask(self, app: &App, query: &str, limit: usize, page: Option<&str>) -> Result<Found> {
        let (service, action, mut arguments, field) = match self {
            Self::Notion => (
                Service::Notion,
                notion::SEARCH,
                json!({"query": query, "filter_value": "page", "page_size": limit}),
                "results",
            ),
            Self::Google => (
                Service::GoogleDrive,
                drive::FIND,
                json!({"q": query, "fields": FIELDS, "pageSize": limit}),
                "files",
            ),
        };
        if let Some(page) = page {
            let name = if self == Self::Notion { "start_cursor" } else { "pageToken" };
            arguments[name] = json!(page);
        }
        let answer = app.call_service(service, action, arguments).await?;
        let found = answer::list(&answer, &[field])
            .ok_or(Error::new(ErrorKind::Unavailable, "reading a document search"))?;
        let (next, is_cut) = match self {
            Self::Notion => {
                let has_more = answer::is_true(&answer, "has_more");
                let next = answer::text(&answer, &["next_cursor"]).filter(|_| has_more);
                let is_cut = has_more && next.is_none();
                (next, is_cut)
            }
            Self::Google => (
                answer::text(&answer, &["nextPageToken"]),
                answer::is_true(&answer, "incompleteSearch"),
            ),
        };
        let documents = found.iter().filter_map(|item| self.document(item)).take(limit).collect();
        Ok(Found { documents, next, is_cut })
    }

    fn document(self, item: &Value) -> Option<Document> {
        let id = item["id"].as_str().filter(|id| answer::is_id(id))?.to_owned();
        let (title, has_text) = match self {
            Self::Notion => {
                if item["in_trash"] == true || item["archived"] == true {
                    return None;
                }
                let mut properties = item["properties"].as_object()?.values();
                let title = properties.find(|property| property["type"] == "title")?;
                let parts = title["title"].as_array()?.iter();
                (parts.filter_map(|part| part["plain_text"].as_str()).collect(), true)
            }
            Self::Google => (item["name"].as_str()?.to_owned(), item["mimeType"] == GOOGLE_DOC),
        };
        let title: String = title;
        let title = if title.trim().is_empty() { "Untitled".to_owned() } else { title };
        let is_folder = self == Self::Google && item["mimeType"] == FOLDER;
        let is_ours =
            self == Self::Notion || item["ownedByMe"] == true || item["driveId"].is_string();
        Some(Document { place: self, id, title, has_text, is_folder, is_ours })
    }
}

impl Document {
    pub fn link(&self) -> Result<Link> {
        link(self.place, &self.id)
    }
}

/// Made from the ID, so an answer can't lead anywhere else.
pub fn link(place: Place, id: &str) -> Result<Link> {
    let sites = ["www.notion.so", "drive.google.com"].map(str::to_owned);
    let url = match place {
        Place::Notion => format!("https://www.notion.so/{}", id.replace('-', "")),
        Place::Google => format!("https://drive.google.com/open?id={id}"),
    };
    LinkPolicy::new(sites).link("Open the document", &url)
}

/// For a text in Drive's search language.
fn quoted(text: &str) -> String {
    text.replace('\\', r"\\").replace('\'', r"\'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_cannot_leave_their_quotes() {
        assert_eq!(quoted(r"it's' or name contains '\"), r"it\'s\' or name contains \'\\");
    }
}
