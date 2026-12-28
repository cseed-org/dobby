//! The model's client, the redactor, the tool loop and chat, which answers what no other feature's
//! conversation claims.

mod chat;
mod check;
mod client;
mod extract;
mod lanes;
mod limits;
mod own_address;
mod redactor;

use crate::{App, Feature};
use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{ModelReply, ModelRequest},
    redaction::RedactionScope,
};

pub use check::{ModelCheck, try_model};
pub use client::{ModelClient, Provider, Thinking, Trouble, Waking};
pub use extract::{Extraction, extract, extract_once, is_cut_off, is_unusable};
pub(crate) use limits::{Commands, Questions};
pub use redactor::PatternRedactor;

const ASLEEP: &str = "Dobby's thinking-magic isn't answering just now. Please ask again in a few minutes. \
     Commands still work: try /help.";
const NO_ANSWER: &str =
    "Dobby's magic came back empty-handed. Please ask again, perhaps more simply?";

/// The placeholders for one model request. Make a new one for each request and drop it with the
/// answer.
pub fn redaction_scope() -> Result<RedactionScope> {
    let tag = getrandom::u32()
        .map_err(|error| Error::internal("asking the system for randomness").caused_by(error))?;
    Ok(RedactionScope::new(tag))
}

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(chat::Chat)]
}

/// Asks the model for a person who is waiting for the answer.
async fn ask(app: &App, request: &ModelRequest) -> Result<ModelReply> {
    complete(app, request).await.map_err(in_voice)
}

/// Every question goes through here, and so shows whether the model works.
async fn complete(app: &App, request: &ModelRequest) -> Result<ModelReply> {
    // While it is paused or not set up, nothing is asked.
    let is_asked = app.services.model.ready().is_ok();
    let reply = app.services.model.complete(request).await;
    if is_asked {
        app.checks.model(reply.as_ref().err().map(Error::kind));
    }
    reply
}

fn in_voice(error: Error) -> Error {
    // Something an admin has to fix keeps its own text, and so does what the client knows better.
    let is_vague = error.user_text() == error.kind().user_text();
    if error.kind().may_pass() && is_vague { error.told(ASLEEP) } else { error }
}

/// The model answered with something Dobby can't use.
fn no_answer() -> Error {
    Error::new(ErrorKind::Unavailable, "using the model's answer").told(NO_ANSWER)
}
