//! Follows the dashboard's list of changes, and tells the features whose people wait for one.

use crate::{
    App, Feature,
    features::{onboarding, requests},
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result,
    ports::dashboard::ChangeKind,
    schedule::{MissedRun, Schedule},
};
use dobby_store::ClaimedJob;
use std::collections::BTreeSet;

const CURSOR: &str = "changes_cursor";
/// The rest waits for the next run.
const MAX_PAGES: usize = 20;

pub struct Feed;

impl Feature for Feed {
    fn name(&self) -> &'static str {
        "dashboard"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "dashboard_changes",
            when: When::Every(Schedule::Minutes { minutes: 5 }),
            missed: MissedRun::RunOnce,
            // The next run begins where this one stopped.
            max_attempts: 1,
            runner: Runner::Everyday,
            handler: Box::new(Feed),
        }]
    }
}

#[async_trait]
impl JobHandler for Feed {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        match follow(app).await {
            Err(error) if error.kind() == ErrorKind::NotConfigured => {
                tracing::warn!(%error, "the dashboard's changes can't be read");
                Ok(())
            }
            result => result,
        }
    }
}

/// The cursor moves only after everything before it was handled. What was handled twice is told once,
/// because each notice is claimed.
async fn follow(app: &App) -> Result<()> {
    let notices = app.services.store.notices();
    let mut cursor = notices.get(CURSOR, CURSOR).await?.map(|notice| notice.value);
    for _ in 0..MAX_PAGES {
        let changes = app.services.dashboard.changes(cursor.as_deref()).await?;
        let has = |kinds: &[ChangeKind]| changes.items.iter().any(|it| kinds.contains(&it.kind));
        if changes.reset || has(&[ChangeKind::Officer, ChangeKind::Team]) {
            onboarding::welcome(app).await?;
        }
        for kind in [ChangeKind::PurchaseRequest, ChangeKind::DesignRequest] {
            let changed = changes.items.iter().filter(|it| it.kind == kind);
            let ids: BTreeSet<String> = changed.map(|it| it.id.clone()).collect();
            if changes.reset {
                requests::follow(app, kind, None).await?;
            } else if !ids.is_empty() {
                requests::follow(app, kind, Some(&ids)).await?;
            }
        }
        notices.claim(CURSOR, CURSOR, &changes.cursor, None, app.now()).await?;
        cursor = Some(changes.cursor);
        if !changes.more {
            break;
        }
    }
    Ok(())
}
