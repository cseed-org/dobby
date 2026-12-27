//! Who counts as an active officer. For anyone else, a second officer has to approve. Whatever Dobby
//! can't find out counts as anyone else.

use super::places::{Document, Owner};
use crate::{
    App,
    connectors::{actions::drive, answer},
};
use dobby_core::{Error, ErrorKind, Result, Sensitive, ports::connectors::Service};
use serde_json::json;

/// If more people can open a folder, Dobby looks no further and can't tell.
const LOOKED_AT: usize = 100;

fn unless_known(result: Result<bool>, what: &'static str) -> bool {
    result.unwrap_or_else(|error| {
        if error.kind() != ErrorKind::NotConfigured {
            tracing::warn!(%error, what, "Dobby can't tell whether these are officers");
        }
        false
    })
}

/// Whether each of these addresses is an active officer's, as the dashboard says now.
pub async fn are_officers(app: &App, addresses: Vec<Sensitive>) -> bool {
    let ask = async {
        let answers = app.services.dashboard.are_active_officers(&addresses).await?;
        Ok(answers.len() == addresses.len() && answers.into_iter().all(|is_officer| is_officer))
    };
    unless_known(ask.await, "address")
}

/// Whether nobody but active officers and the club's own account can open this folder.
pub async fn only_officers_open(app: &App, folder: &Document) -> bool {
    let addresses = match who_opens(app, folder).await {
        Ok(Some(addresses)) => addresses,
        Ok(None) => return false,
        Err(error) => return unless_known(Err(error), "folder"),
    };
    addresses.is_empty() || are_officers(app, addresses).await
}

/// The addresses of everyone but the club's account. `None` if others than single people can open it, or
/// if Google doesn't name them all.
async fn who_opens(app: &App, folder: &Document) -> Result<Option<Vec<Sensitive>>> {
    let arguments = json!({
        "fileId": folder.id, "fields": "nextPageToken,permissions(type,role,emailAddress)",
        "pageSize": LOOKED_AT, "supportsAllDrives": true,
    });
    let answer = app.call_service(Service::GoogleDrive, drive::WHO_OPENS, arguments).await?;
    let people = answer::list(&answer, &["permissions"])
        .ok_or(Error::new(ErrorKind::Unavailable, "reading who can open a folder"))?;
    if people.is_empty() || answer::text(&answer, &["nextPageToken"]).is_some() {
        return Ok(None);
    }
    let mut addresses = Vec::new();
    for person in people {
        // A link that anyone can open, a group or a whole domain.
        if person["type"] != "user" {
            return Ok(None);
        }
        if folder.owner == Owner::Club && person["role"] == "owner" {
            continue;
        }
        match person["emailAddress"].as_str().filter(|address| !address.is_empty()) {
            Some(address) => addresses.push(Sensitive::from(address)),
            None => return Ok(None),
        }
    }
    Ok(Some(addresses))
}
