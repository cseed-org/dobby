use crate::config::{Config, DASHBOARD_ACCESS_ID, DASHBOARD_ACCESS_SECRET, DASHBOARD_TOKEN};
use dobby_app::dashboard::{Access, Client, Connection, Shared};
use dobby_core::{Error, ErrorKind, Result, SecretString, ports::Dashboard};
use std::{sync::Arc, time::Duration};

/// Before a read is tried again.
const PAUSE: Duration = Duration::from_millis(500);

/// Half of an Access token stops the start. Without a usable address or token Dobby still starts,
/// and whatever needs the dashboard says that it isn't set up.
pub fn connect(config: &Config) -> Result<Arc<dyn Dashboard>> {
    let secret = |name| config.secrets.get(name).cloned();
    let access = access(secret(DASHBOARD_ACCESS_ID), secret(DASHBOARD_ACCESS_SECRET))?;
    let connection = match (config.dashboard.url.clone(), secret(DASHBOARD_TOKEN)) {
        (Some(url), Some(token)) => {
            let version = env!("CARGO_PKG_VERSION").into();
            Some(Connection { url, token, access, version })
        }
        (None, None) => None,
        _ => {
            tracing::error!("the dashboard's address or token is missing");
            None
        }
    };
    let clock = config.clock()?;
    let client = Client::new(connection.as_ref(), PAUSE, clock.clone()).or_else(|error| {
        tracing::error!(%error, "the dashboard's settings can't be used");
        Client::new(None, PAUSE, clock.clone())
    })?;
    Ok(Arc::new(Shared::new(Arc::new(client), clock)))
}

fn access(id: Option<SecretString>, secret: Option<SecretString>) -> Result<Option<Access>> {
    match (id, secret) {
        (Some(id), Some(secret)) => Ok(Some(Access { id, secret })),
        (None, None) => Ok(None),
        _ => Err(Error::new(
            ErrorKind::NotConfigured,
            "reading the Cloudflare Access client ID and secret: one is missing",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_access_token_is_whole_or_absent() {
        let part = || Some(SecretString::from("synthetic"));
        assert!(access(part(), part()).unwrap().is_some());
        assert!(access(None, None).unwrap().is_none());
        for half in [access(part(), None), access(None, part())] {
            assert_eq!(half.unwrap_err().kind(), ErrorKind::NotConfigured);
        }
    }
}
