//! Which document a link names. Only its ID is taken from it: Dobby asks the service about that ID with
//! the club's account, and never opens the address itself.

use super::{invalid, places::Place};
use dobby_core::Result;
use reqwest::Url;

/// The place and the ID, or `None` for what is no link, such as a title.
pub fn named_by(text: &str) -> Result<Option<(Place, String)>> {
    let text = text.trim().trim_start_matches('<').trim_end_matches('>');
    if !["https://", "http://"].iter().any(|start| {
        text.get(..start.len()).is_some_and(|beginning| beginning.eq_ignore_ascii_case(start))
    }) {
        return Ok(None);
    }
    let unknown = || invalid("Dobby can't tell which document that link is for. Give its title.");
    let url = Url::parse(text).map_err(|_| unknown())?;
    let place = match url.host_str().unwrap_or_default() {
        "docs.google.com" | "drive.google.com" => Place::Google,
        "notion.so" | "www.notion.so" | "notion.com" | "www.notion.com" | "app.notion.com" => {
            Place::Notion
        }
        host if host.ends_with(".notion.site") => Place::Notion,
        _ => {
            return Err(invalid(
                "Dobby can open links to Notion, Google Drive and Google Docs only.",
            ));
        }
    };
    let id = if place == Place::Google { google_id(&url) } else { notion_id(&url) };
    id.map(|id| Some((place, id))).ok_or_else(unknown)
}

fn query(url: &Url, name: &str) -> Option<String> {
    url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

/// `/document/d/ID/edit`, `/file/d/ID`, `/drive/folders/ID` or `/open?id=ID`.
fn google_id(url: &Url) -> Option<String> {
    let mut parts = url.path_segments()?;
    let in_path = parts.find(|part| matches!(*part, "d" | "folders")).and_then(|_| parts.next());
    let id = in_path.map(str::to_owned).or_else(|| query(url, "id"))?;
    // A published copy has `/d/e/` and another kind of ID.
    let is_id = id.len() >= 10
        && id.len() <= 200
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    is_id.then_some(id)
}

/// `/Title-ID` or `/workspace/Title-ID`. A page that lies open above a database is in `p`.
pub fn notion_id(url: &Url) -> Option<String> {
    let last = || url.path_segments()?.rfind(|part| !part.is_empty()).map(str::to_owned);
    ending_with_id(&query(url, "p").or_else(last)?)
}

/// The ID after a page's title, or alone, the way Notion's API writes it.
pub fn ending_with_id(text: &str) -> Option<String> {
    let text = text.replace('-', "");
    let id = text.get(text.len().checked_sub(32)?..)?.to_ascii_lowercase();
    if !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some([&id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]].join("-"))
}

#[cfg(test)]
mod tests;
