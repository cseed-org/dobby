use crate::config::Config;
use dobby_core::{
    Result,
    redaction::{Finding, PrivateKind, Redactor},
};
use std::sync::Arc;

pub fn redactor(_: &Config) -> Result<Arc<dyn Redactor>> {
    Ok(Arc::new(NotBuilt))
}

struct NotBuilt;

impl Redactor for NotBuilt {
    /// Hides everything.
    fn find(&self, text: &str) -> Vec<Finding> {
        vec![Finding { range: 0..text.len(), kind: PrivateKind::Name }]
    }
}
