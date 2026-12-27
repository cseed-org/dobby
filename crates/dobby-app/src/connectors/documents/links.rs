//! Which document a link names. Only its ID is taken from it: Dobby asks the service about that ID with
//! the club's account, and never opens the address itself.

use super::{invalid, places::Place};
use dobby_core::Result;
use url::Url;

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
fn notion_id(url: &Url) -> Option<String> {
    let last = || url.path_segments()?.rfind(|part| !part.is_empty()).map(str::to_owned);
    let text = query(url, "p").or_else(last)?.replace('-', "");
    let id = text.get(text.len().checked_sub(32)?..)?.to_ascii_lowercase();
    if !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some([&id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]].join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_core::ErrorKind;

    #[test]
    fn a_link_names_a_document_by_its_id() {
        const FILE: &str = "1synthetic-File_ID";
        for link in [
            "https://docs.google.com/document/d/1synthetic-File_ID/edit?tab=t.0#heading=h.1",
            "https://docs.google.com/spreadsheets/u/0/d/1synthetic-File_ID/edit",
            "<https://drive.google.com/file/d/1synthetic-File_ID/view?usp=sharing>",
            "https://drive.google.com/drive/u/1/folders/1synthetic-File_ID",
            "HTTPS://drive.google.com/open?id=1synthetic-File_ID",
        ] {
            assert_eq!(named_by(link).unwrap(), Some((Place::Google, FILE.into())), "{link}");
        }
        const PAGE: &str = "59833787-2cf9-4fdf-8782-e53db20768a5";
        for link in [
            "https://www.notion.so/club/Plan-for-May-598337872cf94fdf8782e53db20768a5?pvs=4",
            "https://app.notion.com/598337872CF94FDF8782E53DB20768A5",
            "https://notion.so/59833787-2cf9-4fdf-8782-e53db20768a5/",
            "https://www.notion.so/00000000000000000000000000000000?v=1&p=598337872cf94fdf8782e53db20768a5",
        ] {
            assert_eq!(named_by(link).unwrap(), Some((Place::Notion, PAGE.into())), "{link}");
        }
        for title in ["Plan", "Plan: https://notion.so", "", "ü"] {
            assert_eq!(named_by(title).unwrap(), None, "{title}");
        }
    }

    #[test]
    fn any_other_link_is_refused() {
        for link in [
            "https://evil.example/document/d/1synthetic-File_ID",
            "https://docs.google.com.evil.example/document/d/1synthetic-File_ID",
            "https://docs.google.com@evil.example/document/d/1synthetic-File_ID",
            "https://docs.google.com/document/d/e/2PACX-synthetic/pub",
            "https://docs.google.com/document/d/a%27b%2F..%2Fsynthetic/edit",
            "https://drive.google.com/drive/my-drive",
            "https://www.notion.so/Plan",
            "https://www.notion.so/üüüüüüüüüüüüüüüüüüüüüüüüüüüüüüüü",
            "https://",
        ] {
            assert_eq!(named_by(link).unwrap_err().kind(), ErrorKind::InvalidInput, "{link}");
        }
    }
}
