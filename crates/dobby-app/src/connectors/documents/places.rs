//! Finding documents. The services search; this code decides which one was meant.

use super::{CONTEXT, folders::is_folder, invalid, links};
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
const FIELDS: &str =
    "nextPageToken,incompleteSearch,files(id,name,mimeType,ownedByMe,driveId,parents)";
const FILE_FIELDS: &str = "id,name,mimeType,ownedByMe,driveId,parents,trashed";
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
    pub kind: Kind,
    pub owner: Owner,
    /// The ID of the folder it is in, if Google told it.
    pub folder: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A Notion page or a Google Doc.
    Text,
    /// Whatever happens to it happens to everything in it.
    Folder,
    Other,
    /// Google didn't say.
    Unknown,
}

/// Anyone can share a file or a whole drive with the club's address, under any title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Owned by the club's account, or in Notion, which has only what the club connected.
    Club,
    /// Perhaps the club's drive, perhaps somebody else's.
    SharedDrive,
    SomeoneElse,
    /// Google didn't say.
    Unknown,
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

    /// In tool arguments and parameters.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Notion => "notion",
            Self::Google => "google",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Notion => "Notion",
            Self::Google => "Google Drive",
        }
    }

    /// Documents with these words in their title, in Drive also in their text.
    pub async fn search(self, app: &App, words: &str) -> Result<Vec<Document>> {
        let query = match self {
            Self::Notion => words.to_owned(),
            Self::Google => {
                let words = quoted(words);
                format!(
                    "(name contains '{words}' or fullText contains '{words}') and trashed = false"
                )
            }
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
        self.only(app, title, &query).await
    }

    async fn only(self, app: &App, title: &str, query: &str) -> Result<Document> {
        let wanted = title.trim().to_lowercase();
        let mut only: Option<Document> = None;
        let mut page = None;
        for _ in 0..MAX_PAGES {
            let found = self.ask(app, query, LOOKED_AT, page.as_deref()).await?;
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

    /// The document with this ID, if the club's account may open it.
    pub async fn open(self, app: &App, id: &str) -> Result<Document> {
        let (service, action, arguments) = match self {
            Self::Notion => (Service::Notion, notion::PAGE, json!({"page_id": id})),
            Self::Google => (
                Service::GoogleDrive,
                drive::FILE,
                json!({"fileId": id, "fields": FILE_FIELDS, "supportsAllDrives": true}),
            ),
        };
        let answer = app.call_service(service, action, arguments).await.map_err(|error| {
            // Neither service says whether it failed or the account may not open it.
            let is_unclear = matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Unavailable);
            if is_unclear { error.told(CANT_OPEN) } else { error }
        })?;
        let item = answer::inner(&answer);
        if item["trashed"] == true || item["in_trash"] == true {
            return Err(invalid("That document is in the trash."));
        }
        let is_same = |document: &Document| document.id.replace('-', "") == id.replace('-', "");
        self.document(item)
            .filter(is_same)
            .ok_or(Error::new(ErrorKind::Unavailable, CONTEXT).told(CANT_OPEN))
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
        let (title, kind, owner): (String, _, _) = match self {
            Self::Notion => {
                if item["in_trash"] == true || item["archived"] == true {
                    return None;
                }
                let mut properties = item["properties"].as_object()?.values();
                let title = properties.find(|property| property["type"] == "title")?;
                let parts = title["title"].as_array()?.iter();
                let title = parts.filter_map(|part| part["plain_text"].as_str()).collect();
                (title, Kind::Text, Owner::Club)
            }
            Self::Google => {
                let kind = match item["mimeType"].as_str() {
                    Some(GOOGLE_DOC) => Kind::Text,
                    Some(FOLDER) => Kind::Folder,
                    Some(kind) if !kind.is_empty() => Kind::Other,
                    _ => Kind::Unknown,
                };
                let owner = match item["ownedByMe"].as_bool() {
                    Some(true) => Owner::Club,
                    _ if item["driveId"].is_string() => Owner::SharedDrive,
                    Some(false) => Owner::SomeoneElse,
                    None => Owner::Unknown,
                };
                (item["name"].as_str()?.to_owned(), kind, owner)
            }
        };
        let title = if title.trim().is_empty() { "Untitled".to_owned() } else { title };
        let folder = item["parents"][0].as_str().filter(|id| answer::is_id(id));
        let folder = folder.map(str::to_owned);
        Some(Document { place: self, id, title, kind, owner, folder })
    }
}

const CANT_OPEN: &str = "Dobby can't open that link. Check that the club's account can open it, or \
                         try again later.";

/// The one document that someone named by its exact title or its link. A link says itself where it is.
pub async fn document(app: &App, place: Place, name: &str) -> Result<Document> {
    match links::named_by(name)? {
        Some((place, id)) => place.open(app, &id).await,
        None => place.find(app, name).await,
    }
}

/// The one folder in Drive with this exact title or link. A file with the same title doesn't count.
pub async fn folder(app: &App, name: &str) -> Result<Document> {
    let folder = match links::named_by(name)? {
        Some((place, id)) => place.open(app, &id).await?,
        None => Place::Google.only(app, name, &folders_named(name)).await?,
    };
    if is_folder(&folder) {
        Ok(folder)
    } else {
        Err(invalid("That is not a folder in Google Drive."))
    }
}

fn folders_named(name: &str) -> String {
    format!("name = '{}' and mimeType = '{FOLDER}' and trashed = false", quoted(name))
}

/// Whether Drive has a folder with this name, wherever it is.
pub async fn has_folder(app: &App, name: &str) -> Result<bool> {
    let found = Place::Google.ask(app, &folders_named(name), LOOKED_AT, None).await?;
    let wanted = name.trim().to_lowercase();
    Ok(found.documents.iter().any(|folder| folder.title.trim().to_lowercase() == wanted))
}

impl Owner {
    /// What people should know before they trust or change it.
    pub const fn warning(self) -> Option<&'static str> {
        match self {
            Self::Club => None,
            Self::SharedDrive => Some(
                "**Careful:** this file is in a shared drive. Open it and check that it is the club's.",
            ),
            Self::SomeoneElse => {
                Some("**Careful:** this file belongs to someone else, not to the club's account.")
            }
            Self::Unknown => Some(
                "**Careful:** Dobby can't tell that this file is the club's. Open it and check.",
            ),
        }
    }
}

impl Document {
    pub fn link(&self) -> Result<Link> {
        link(self.place, &self.id)
    }
}

pub fn notion_address(id: &str) -> String {
    format!("https://www.notion.so/{}", id.replace('-', ""))
}

/// Made from the ID, so an answer can't lead anywhere else.
pub fn link(place: Place, id: &str) -> Result<Link> {
    let sites = ["www.notion.so", "drive.google.com"].map(str::to_owned);
    let url = match place {
        Place::Notion => notion_address(id),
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
