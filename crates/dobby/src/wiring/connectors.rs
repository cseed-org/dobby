use crate::config::Config;
use dobby_app::connectors::client::{Clients, Composio, Luma};
use dobby_core::{Result, ports::connectors::Connectors};
use std::sync::Arc;

/// A service whose key is missing is not connected; the rest of Dobby works without it.
pub fn connect(config: &Config) -> Result<Arc<dyn Connectors>> {
    let addresses = &config.connectors;
    let composio = config.secrets.get("COMPOSIO_API_KEY_FILE");
    let composio = composio.map(|key| Composio::new(key, addresses.composio_url.as_deref()));
    let luma = config.secrets.get("LUMA_API_KEY_FILE");
    let luma = luma.map(|key| Luma::new(key, addresses.luma_url.as_deref()));
    Ok(Arc::new(Clients::new(composio.transpose()?, luma.transpose()?)))
}
