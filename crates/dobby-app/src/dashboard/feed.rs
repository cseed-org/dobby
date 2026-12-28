//! Follows the dashboard's list of changes, and tells the features whose people wait for one.

use crate::{
    App, Feature,
    dashboard::{new_restore, restore_noted},
    features::{
        onboarding,
        requests::{self, Look},
    },
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result,
    ports::dashboard::{ChangeKind, Changes},
    schedule::{MissedRun, Schedule},
};
use dobby_store::ClaimedJob;
use std::collections::BTreeSet;

const CURSOR: &str = "changes_cursor";
const PART: &str = "feed";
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
    if let Some(restore) = new_restore(app, PART).await? {
        start_afresh(app).await?;
        return restore_noted(app, PART, &restore).await;
    }
    let notices = app.services.store.notices();
    let mut cursor = notices.get(CURSOR, CURSOR).await?.map(|notice| notice.value);
    for _ in 0..MAX_PAGES {
        let changes = read(app, cursor.as_deref()).await?;
        let has = |kinds: &[ChangeKind]| changes.items.iter().any(|it| kinds.contains(&it.kind));
        if changes.reset || has(&[ChangeKind::Officer, ChangeKind::Team]) {
            onboarding::welcome(app).await?;
        }
        for kind in [ChangeKind::PurchaseRequest, ChangeKind::DesignRequest] {
            let changed = changes.items.iter().filter(|it| it.kind == kind);
            let ids: BTreeSet<String> = changed.map(|it| it.id.clone()).collect();
            if changes.reset {
                requests::follow(app, kind, Look::Open).await?;
            } else if !ids.is_empty() {
                requests::follow(app, kind, Look::Changed(&ids)).await?;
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

async fn read(app: &App, cursor: Option<&str>) -> Result<Changes> {
    let changes = app.services.dashboard.changes(cursor).await;
    app.checks.feed(changes.is_ok());
    changes
}

/// Notes how everything is now and tells nobody.
async fn start_afresh(app: &App) -> Result<()> {
    // The cursor first: what changes while the rest is read comes after it.
    let start = read(app, None).await?;
    onboarding::welcome(app).await?;
    for kind in [ChangeKind::PurchaseRequest, ChangeKind::DesignRequest] {
        requests::follow(app, kind, Look::InSilence).await?;
    }
    let notices = app.services.store.notices();
    notices.claim(CURSOR, CURSOR, &start.cursor, None, app.now()).await.map(drop)
}
