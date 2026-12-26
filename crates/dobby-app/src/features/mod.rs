//! One module per feature. Adding one takes its file and a line here.

use crate::Feature;

/// Every feature, in the order `/help` lists them.
pub fn all() -> Vec<Box<dyn Feature>> {
    vec![]
}
