use crate::config::Config;
use dobby_app::agent::PatternRedactor;
use dobby_core::{Result, redaction::Redactor};
use std::sync::Arc;

pub fn redactor(_: &Config) -> Result<Arc<dyn Redactor>> {
    Ok(Arc::new(PatternRedactor::new()?))
}
