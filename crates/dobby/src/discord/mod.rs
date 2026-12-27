//! Discord, through twilight. Lane A adds the gateway and the REST client here.

mod not_built;
// Used by lane A's client; its tests hold the output rules until then.
#[cfg_attr(not(test), expect(dead_code))]
mod render;

use crate::config::Config;
use dobby_core::{Result, ports::Discord};
use std::sync::Arc;

pub fn connect(_: &Config) -> Result<Arc<dyn Discord>> {
    Ok(Arc::new(not_built::NotBuilt))
}
