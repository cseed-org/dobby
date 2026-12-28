//! Who counts as an active officer. For anyone else, a second officer has to approve. Whatever Dobby
//! can't find out counts as anyone else.

use super::places::{Document, Owner};
use crate::{
    App,
    connectors::{actions::drive, answer},
    dashboard::status::OFFICERS_CHECK,
};
use dobby_core::{Error, ErrorKind, Result, Sensitive, ids::UserId, ports::connectors::Service};
use serde_json::json;

/// If this many people or more can open a folder, Dobby looks no further and can't tell.
const LOOKED_AT: usize = 100;
/// Nor does it ask about more addresses than this. The dashboard answers for 30 a minute, and Dobby asks
/// for the card and once more after the approval.
const ASKED_ABOUT: usize = 15;

/// Who a file would be open to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Officers,
    Others,
    /// Dobby couldn't find out, so it counts like `Others`.
    Unknown,
}

fn unless_known(result: Result<Reach>, what: &'static str) -> Reach {
    result.unwrap_or_else(|error| {
        if error.kind() != ErrorKind::NotConfigured {
            tracing::warn!(%error, what, "Dobby can't tell whether these are officers");
        }
        Reach::Unknown
    })
}

/// Whether each of these addresses is an active officer's, as the dashboard says now to `asker`.
pub async fn whose(app: &App, asker: UserId, addresses: Vec<Sensitive>) -> Reach {
    if addresses.len() > ASKED_ABOUT {
        return Reach::Unknown;
    }
    let ask = async {
        app.need_from_dashboard(OFFICERS_CHECK).await?;
        let answers = app.services.dashboard.are_active_officers(asker, &addresses).await?;
        Ok(if answers.len() != addresses.len() {
            Reach::Unknown
        } else if answers.into_iter().all(|is_officer| is_officer) {
            Reach::Officers
        } else {
            Reach::Others
        })
    };
    unless_known(ask.await, "address")
}

/// `Officers` if nobody but active officers and the club's own account can open this folder.
pub async fn who_opens(app: &App, asker: UserId, folder: &Document) -> Reach {
    match addresses(app, folder).await {
        Ok(Ok(addresses)) if addresses.is_empty() => Reach::Officers,
        Ok(Ok(addresses)) => whose(app, asker, addresses).await,
        Ok(Err(reach)) => reach,
        Err(error) => unless_known(Err(error), "folder"),
    }
}

/// The addresses of everyone but the club's account who can open it, or what is known without them.
async fn addresses(
    app: &App,
    folder: &Document,
) -> Result<std::result::Result<Vec<Sensitive>, Reach>> {
    let arguments = json!({
        "fileId": folder.id, "fields": "nextPageToken,permissions(type,role,emailAddress)",
        "pageSize": LOOKED_AT, "supportsAllDrives": true,
    });
    let answer = app.call_service(Service::GoogleDrive, drive::WHO_OPENS, arguments).await?;
    let people = answer::list(&answer, &["permissions"])
        .ok_or(Error::new(ErrorKind::Unavailable, "reading who can open a folder"))?;
    if people.iter().any(|person| person["type"] == "anyone") {
        return Ok(Err(Reach::Others));
    }
    // A full page can be cut off, also if nothing says that there is another.
    let is_cut = people.len() >= LOOKED_AT || answer::text(&answer, &["nextPageToken"]).is_some();
    if people.is_empty() || is_cut {
        return Ok(Err(Reach::Unknown));
    }
    let mut addresses = Vec::new();
    for person in people {
        // Nobody says who is in a group or a domain.
        if person["type"] != "user" {
            return Ok(Err(Reach::Unknown));
        }
        if folder.owner == Owner::Club && person["role"] == "owner" {
            continue;
        }
        match person["emailAddress"].as_str().filter(|address| !address.is_empty()) {
            Some(address) => addresses.push(Sensitive::from(address)),
            None => return Ok(Err(Reach::Unknown)),
        }
    }
    Ok(Ok(addresses))
}
