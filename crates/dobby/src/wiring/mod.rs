//! Chooses the real implementation of every port. Each lane has a file here for its own port: replace
//! `NotBuilt` there. This file stays as it is.

mod connectors;
mod dashboard;
mod meeting_notes;
pub mod model;
mod redactor;
pub mod transcriber;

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
        meeting_notes: meeting_notes::connect(config)?,
    };
    Ok(Arc::new(App::new(services, Registry::new(&features::all())?)))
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
        assert_eq!(error.kind(), dobby_core::ErrorKind::NotConfigured);

        let mut scope = RedactionScope::new(1);
        let sent = scope.redact(&*app.services.redactor, "mail robin@example.org", &[]).unwrap();
        assert_eq!(sent.as_str(), "mail [[email:00000001:1]]");
    }
}
