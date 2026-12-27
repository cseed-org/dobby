//! The cards and buttons that approve what [`App::propose`](crate::App::propose) made.

use crate::Feature;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}
