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
/// Enough to notice that a title is not unique.
const LOOKED_AT: usize = 50;
const GOOGLE_DOC: &str = "application/vnd.google-apps.document";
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
        self.ask(app, query, SHOWN).await
    }

    /// The one document with exactly this title, apart from upper and lower case. A card that names
    /// it so tells nobody a title they did not already write.
    pub async fn find(self, app: &App, title: &str) -> Result<Document> {
        let query = match self {
            Self::Notion => title.to_owned(),
            Self::Google => format!("name = '{}' and trashed = false", quoted(title)),
        };
        let wanted = title.trim().to_lowercase();
        let found = self.ask(app, query, LOOKED_AT).await?.into_iter();
        let mut same = found.filter(|found| found.title.trim().to_lowercase() == wanted);
        match (same.next(), same.next()) {
            (Some(document), None) => Ok(document),
            (Some(_), Some(_)) => Err(invalid(
                "Several documents have that title, so Dobby can't tell which one you mean.",
            )),
            (None, _) => Err(Error::new(ErrorKind::NotFound, CONTEXT)
                .told("Dobby found no document with exactly that title.")),
        }
    }

    async fn ask(self, app: &App, query: String, limit: usize) -> Result<Vec<Document>> {
        let (service, action, arguments, field) = match self {
            Self::Notion => (
                Service::Notion,
                notion::SEARCH,
                json!({"query": query, "filter_value": "page", "page_size": limit}),
                "results",
            ),
            Self::Google => (
                Service::GoogleDrive,
                drive::FIND,
                json!({"q": query, "fields": "files(id,name,mimeType)", "pageSize": limit}),
                "files",
            ),
        };
        let answer = app.call_service(service, action, arguments).await?;
        let found = answer::list(&answer, &[field])
            .ok_or(Error::new(ErrorKind::Unavailable, "reading a document search"))?;
        Ok(found.iter().filter_map(|item| self.document(item)).take(limit).collect())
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
        Some(Document { place: self, id, title, has_text, is_folder })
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
