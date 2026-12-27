//! Recording a meeting, its transcript and its notes.

pub mod recording;

use crate::Feature;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(recording::Recordings)]
}
