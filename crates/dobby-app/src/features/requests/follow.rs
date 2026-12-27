//! Telling people how the requests go that they made with Dobby. Each new status is told once.

use crate::{
    App,
    dashboard::{go_on, send_again},
};
use dobby_core::{
    ErrorKind, Result,
    ids::UserId,
    output::Message,
    ports::{
        dashboard::{ChangeKind, Design, DesignStage, Purchase, PurchaseStatus},
        discord::Destination,
    },
};
use dobby_store::Notice;
use std::collections::{BTreeMap, BTreeSet};

const PURCHASES: &str = "purchase_request";
const DESIGNS: &str = "design_request";
/// Each status of each request that its owner heard about. A request can go back to an earlier one.
const TOLD: &str = "request_told";

/// Which requests to look at.
#[derive(Clone, Copy)]
pub enum Look<'a> {
    Changed(&'a BTreeSet<String>),
    /// All that can still change.
    Open,
    /// The same after a restore: their status is noted, and nobody is told.
    InSilence,
}

/// A request's state, as it is noted, and what its owner hears about it.
struct State {
    id: String,
    value: &'static str,
    told: Option<String>,
}

pub async fn remember_purchase(app: &App, person: UserId, purchase: &Purchase) {
    remember(app, PURCHASES, person, &purchase_state(purchase)).await;
}

pub async fn remember_design(app: &App, person: UserId, design: &Design) {
    remember(app, DESIGNS, person, &design_state(design)).await;
}

/// The request was sent, whatever happens here.
async fn remember(app: &App, kind: &'static str, person: UserId, state: &State) {
    let notices = app.services.store.notices();
    let noted = notices.claim(kind, &state.id, state.value, Some(person), app.now()).await;
    if let Err(error) = noted {
        tracing::error!(%error, "a request can't be followed");
    }
}

/// Looks at requests and tells their owners what is new. Requests that
/// were made elsewhere are not Dobby's business.
pub async fn follow(app: &App, kind: ChangeKind, look: Look<'_>) -> Result<()> {
    let kind = match kind {
        ChangeKind::PurchaseRequest => PURCHASES,
        ChangeKind::DesignRequest => DESIGNS,
        _ => return Ok(()),
    };
    let mut wanted: BTreeMap<UserId, Vec<Notice>> = BTreeMap::new();
    for notice in app.services.store.notices().all(kind).await? {
        let is_open = !matches!(&*notice.value, "reimbursed" | "closed" | "cancelled");
        let is_wanted = match look {
            Look::Changed(ids) => ids.contains(&notice.id),
            Look::Open | Look::InSilence => is_open,
        };
        if is_wanted && let Some(person) = notice.person {
            wanted.entry(person).or_default().push(notice);
        }
    }
    let mut failed = None;
    for (person, known) in wanted {
        match follow_person(app, kind, person, &known, look).await {
            // They are no officer any more, or their account isn't linked.
            Err(error) if error.kind() == ErrorKind::NotAllowed => {}
            Err(error) => go_on(&mut failed, error),
            Ok(()) => {}
        }
    }
    failed.map_or(Ok(()), Err)
}

async fn follow_person(
    app: &App,
    kind: &'static str,
    person: UserId,
    known: &[Notice],
    look: Look<'_>,
) -> Result<()> {
    let dashboard = &app.services.dashboard;
    // One read for all of theirs. It has the newest 50.
    let mut states: Vec<State> = if kind == PURCHASES {
        dashboard.purchases(person).await?.iter().map(purchase_state).collect()
    } else {
        dashboard.designs(person).await?.iter().map(design_state).collect()
    };
    for notice in known {
        let mut state = states.iter().position(|state| state.id == notice.id);
        if state.is_none() && !matches!(look, Look::Open) {
            let older = if kind == PURCHASES {
                dashboard.purchase(person, &notice.id).await?.as_ref().map(purchase_state)
            } else {
                dashboard.design(person, &notice.id).await?.as_ref().map(design_state)
            };
            states.extend(older);
            state = states.iter().position(|state| state.id == notice.id);
        }
        let Some(state) = state.and_then(|at| states.get(at)) else { continue };
        tell(app, kind, person, notice, state, look).await?;
    }
    Ok(())
}

async fn tell(
    app: &App,
    kind: &'static str,
    person: UserId,
    notice: &Notice,
    state: &State,
    look: Look<'_>,
) -> Result<()> {
    let notices = app.services.store.notices();
    if !notices.claim(kind, &state.id, state.value, Some(person), app.now()).await? {
        return Ok(());
    }
    let Some(text) = &state.told else { return Ok(()) };
    let told = format!("{kind}:{}:{}", state.id, state.value);
    let is_new = notices.claim(TOLD, &told, "", Some(person), app.now()).await?;
    if !is_new || matches!(look, Look::InSilence) {
        return Ok(());
    }
    let message = Message::new(text);
    let Err(error) = app.services.discord.send(Destination::Person(person), &message).await else {
        return Ok(());
    };
    if send_again(error.kind()) {
        notices.release(TOLD, &told).await?;
        // As if it had not been looked at, so that the next run tells them.
        notices.claim(kind, &state.id, &notice.value, Some(person), app.now()).await?;
        return Err(error);
    }
    tracing::warn!(%error, "someone could not be told about their request");
    Ok(())
}

fn purchase_state(purchase: &Purchase) -> State {
    let (value, news) = match purchase.status {
        PurchaseStatus::Draft => ("draft", None),
        PurchaseStatus::Submitted => ("submitted", None),
        PurchaseStatus::Approved => ("approved", Some("was approved!")),
        PurchaseStatus::Denied => ("denied", Some("was not approved.")),
        PurchaseStatus::Fulfilling => ("fulfilling", Some("is being bought.")),
        PurchaseStatus::Fulfilled => ("fulfilled", Some("was bought!")),
        PurchaseStatus::Reimbursed => ("reimbursed", Some("was paid back to you!")),
        PurchaseStatus::Closed => ("closed", None),
        PurchaseStatus::Cancelled => ("cancelled", Some("was cancelled.")),
        PurchaseStatus::Other => ("other", None),
    };
    let told = news.map(|news| {
        let title = purchase.title.expose();
        let mut text = format!("Your request **{}** ({title}) {news}", purchase.number);
        // Only a decision has one that is new.
        let is_decision =
            matches!(purchase.status, PurchaseStatus::Approved | PurchaseStatus::Denied);
        let comment = purchase.comment.as_ref().map(|comment| comment.expose().trim());
        if let Some(comment) = comment.filter(|comment| is_decision && !comment.is_empty()) {
            text.push_str("\nThe approver wrote:");
            for line in comment.lines() {
                text.push_str("\n> ");
                text.push_str(line);
            }
        }
        text
    });
    State { id: purchase.id.clone(), value, told }
}

fn design_state(design: &Design) -> State {
    let (value, news) = match design.stage {
        DesignStage::New => ("new", None),
        DesignStage::Accepted => ("accepted", Some("was accepted!")),
        DesignStage::InProgress => ("in_progress", Some("is being worked on.")),
        DesignStage::InReview => ("in_review", Some("is ready for review.")),
        DesignStage::Delivered => ("delivered", Some("is done!")),
        DesignStage::Other => ("other", None),
    };
    let told = news.map(|news| format!("Your design request **{}** {news}", design.title.expose()));
    State { id: design.id.clone(), value, told }
}
