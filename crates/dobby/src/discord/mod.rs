//! Discord, through twilight. Lane A adds the gateway and the REST client here.

// Used by lane A's client; its tests hold the output rules until then.
#[cfg_attr(not(test), expect(dead_code))]
mod render;
