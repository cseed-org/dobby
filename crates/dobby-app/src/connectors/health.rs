//! Whether each connection works now, and how its calls went in the last 24 hours. For Dobby's page.

use crate::{
    App, Feature,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ports::connectors::{ConnectionStatus, Service},
    schedule::{MissedRun, Schedule},
};
use dobby_store::ClaimedJob;
use jiff::{SignedDuration, Timestamp};
use tokio::task::JoinSet;

const HOURS: usize = 24;
const HOUR: SignedDuration = SignedDuration::from_hours(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceHealth {
    pub service: Service,
    /// At most a minute old. `None` when there was no answer, so it is not known.
    pub status: Option<ConnectionStatus>,
    /// With none that failed either, nobody used it: say "no calls", not that it is fine.
    pub worked: u32,
    /// Calls without a result, whoever was at fault.
    pub failed: u32,
    pub last_worked: Option<Timestamp>,
    pub last_failed: Option<Timestamp>,
    /// Oldest first; the last is the current hour.
    pub hours: [HourCount; HOURS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HourCount {
    pub worked: u32,
    pub failed: u32,
}

/// Has no commands: it only removes old counts.
pub(super) struct Health;

impl Feature for Health {
    fn name(&self) -> &'static str {
        "connector_health"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        let time = jiff::civil::time(0, 30, 0, 0);
        vec![JobSpec {
            name: "connector_health_tidy",
            when: When::Every(Schedule::Day { zone: "UTC".into(), time }),
            missed: MissedRun::RunOnce,
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(Tidy),
        }]
    }
}

struct Tidy;

#[async_trait]
impl JobHandler for Tidy {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        // What is left is at most a day older when this runs again.
        app.services.store.connector_health().forget_before(app.now() - HOUR * 23).await
    }
}

impl App {
    /// Every service, in the order of [`Service::ALL`]. The caller checks who may see it.
    pub async fn connector_health(&self) -> Result<Vec<ServiceHealth>> {
        let mut asking = JoinSet::new();
        for service in Service::ALL {
            let connectors = std::sync::Arc::clone(&self.services.connectors);
            asking.spawn(async move { (service, connectors.status(service).await) });
        }
        let mut statuses = Vec::new();
        while let Some(answer) = asking.join_next().await {
            let (service, status) = answer.map_err(|error| {
                Error::internal("asking for a connection's status").caused_by(error)
            })?;
            match status {
                Ok(status) => statuses.push((service, status)),
                Err(error) => {
                    tracing::warn!(service = service.as_str(), %error, "a connection's status is not known");
                }
            }
        }

        let now = self.now();
        let this_hour = now.as_second().div_euclid(HOUR.as_secs());
        let rows = self.services.store.connector_health().since(now - HOUR * 23).await?;
        let health = Service::ALL.map(|service| {
            let status = statuses.iter().find(|(of, _)| *of == service).map(|(_, status)| *status);
            let mut health = ServiceHealth {
                service,
                status,
                worked: 0,
                failed: 0,
                last_worked: None,
                last_failed: None,
                hours: [HourCount::default(); HOURS],
            };
            for row in rows.iter().filter(|row| row.service == service) {
                let ago = this_hour - row.hour.as_second().div_euclid(HOUR.as_secs());
                let place = usize::try_from(ago).ok().and_then(|ago| (HOURS - 1).checked_sub(ago));
                let Some(hour) = place.and_then(|place| health.hours.get_mut(place)) else {
                    continue;
                };
                *hour = HourCount { worked: row.worked, failed: row.failed };
                health.worked += row.worked;
                health.failed += row.failed;
                health.last_worked = health.last_worked.max(row.last_worked);
                health.last_failed = health.last_failed.max(row.last_failed);
            }
            health
        });
        Ok(health.into())
    }
}
