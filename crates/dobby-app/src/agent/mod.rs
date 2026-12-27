//! The model's client, the redactor, the tool loop and chat, which answers what no other feature's
//! conversation claims.

use crate::Feature;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
