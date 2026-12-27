//! Chooses the real implementation of every port. Each lane has a file here for its own port: replace
//! `NotBuilt` there. This file stays as it is.

mod connectors;
mod dashboard;
mod model;
mod redactor;
mod transcriber;

use crate::{config::Config, discord};
use dobby_app::{App, Registry, Services, features};
use dobby_core::Result;
use dobby_store::Store;
use std::sync::Arc;

pub fn app(config: &Config, store: Store) -> Result<Arc<App>> {
    let services = Services {
        store,
        clock: config.clock()?,
        redactor: redactor::redactor(config)?,
        discord: discord::connect(config)?,
        model: model::connect(config)?,
        dashboard: dashboard::connect(config)?,
        connectors: connectors::connect(config)?,
        transcriber: transcriber::connect(config)?,
    };
    Ok(Arc::new(App { services, registry: Registry::new(&features::all())? }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_core::{ids::UserId, redaction::RedactionScope};

    #[tokio::test]
    async fn every_registered_feature_fits_together() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        let app = app(&Config::default(), store).unwrap();
        let error = app.services.discord.member(UserId::new(1)).await.unwrap_err();
        assert_eq!(error.user_text(), "Dobby can't do that yet.");

        let mut scope = RedactionScope::new(1);
        let sent = scope.redact(&*app.services.redactor, "private words", &[]).unwrap();
        assert_eq!(sent.as_str(), "[[name:00000001:1]]", "without a redactor, nothing is sent");
    }
}
