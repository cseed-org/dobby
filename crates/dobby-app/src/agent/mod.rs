//! The model's client, the redactor, the tool loop and chat, which answers what no other feature's
//! conversation claims.

mod redactor;

use crate::Feature;
use dobby_core::{Error, Result, redaction::RedactionScope};

pub use redactor::PatternRedactor;

/// The placeholders for one model request. Make a new one for each request and drop it with the
/// answer.
pub fn redaction_scope() -> Result<RedactionScope> {
    let tag = getrandom::u32()
        .map_err(|error| Error::internal("asking the system for randomness").caused_by(error))?;
    Ok(RedactionScope::new(tag))
}

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
