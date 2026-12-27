use crate::{clock, config::Config, discord, disk, health, lock::DataLock, web, wiring};
use dobby_app::{
    dashboard::status,
    jobs::{IdleReport, JobRunner, Runner},
};
use dobby_core::{Error, Result};
use dobby_store::Store;
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

/// How long work in progress may take after the signal to stop. Compose waits 30 seconds.
const LAST_WORK: Duration = Duration::from_secs(20);

/// `docs/privacy.md` says how soon deleted words are gone from the search index.
const SWEEP_EVERY: Duration = Duration::from_mins(10);
/// After one that failed, for example because a backup was reading.
const SWEEP_AGAIN: Duration = Duration::from_mins(1);

/// Runs one future to its end, for commands that are not async.
pub fn block_on<T>(future: impl Future<Output = T>) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| Error::internal("starting").caused_by(error))?;
    Ok(runtime.block_on(future))
}

pub fn run(config: &Config) -> Result<()> {
    block_on(serve(config))?
}

async fn serve(config: &Config) -> Result<()> {
    // Before anything else, so a signal during startup is not lost.
    let signal = stop_signal()?;
    let lock = DataLock::take(&config.data_dir)?;
    lock.note_settings(config)?;
    if let Err(error) = Store::remove_unfinished_restore(&config.database()) {
        tracing::error!(%error, "a restore was stopped halfway, and its copy is still there");
    }
    let store = Store::open(&config.database())?;
    let app = wiring::app(config, store.clone())?;
    for what in config.simulated() {
        tracing::warn!("{what}: for tests only");
    }
    if let Some(text) = config.simulation.panic.clone() {
        let _ = tokio::spawn(async move { simulate_a_bug(text) }).await;
    }
    let interrupted = store.actions().recover(app.now()).await?;
    if !interrupted.is_empty() {
        tracing::warn!(count = interrupted.len(), "actions were cut off and may have happened");
    }

    let skipped = store.finish_restore(app.now()).await?;
    if skipped > 0 {
        tracing::warn!(skipped, "this is a restored backup: jobs that may have run were skipped");
    }

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|error| Error::internal("opening the listen address").caused_by(error))?;
    let (stop, stopping) = watch::channel(false);
    let mut stopped = stopping.clone();
    let routes = health::routes(store.clone(), stopping.clone())
        .merge(web::routes(config, Arc::clone(&app))?);
    let server = axum::serve(listener, routes).with_graceful_shutdown(async move {
        let _ = stopped.wait_for(|stop| *stop).await;
    });
    // Simulated time can jump, so look again soon.
    let pause = match config.simulation.clock_file {
        Some(_) => Duration::from_millis(20),
        None => Duration::from_secs(5),
    };
    let idle = config.idle_file().map(|file| Arc::new(IdleReport::new(file)));
    let everyday = JobRunner::new(Runner::Everyday, pause)?.reporting(idle.clone());
    let for_model = JobRunner::new(Runner::Model, pause)?.reporting(idle.clone());
    let reading = JobRunner::new(Runner::Reading, pause)?.reporting(idle);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Dobby is running");

    let sweeping = async {
        let mut stopping = stopping.clone();
        while !*stopping.borrow() {
            let pause = match store.sweep().await {
                Ok(()) => SWEEP_EVERY,
                Err(error) => {
                    tracing::error!(%error, "deleted words may still be in the search index");
                    SWEEP_AGAIN
                }
            };
            if let Ok(Err(_)) = tokio::time::timeout(pause, stopping.changed()).await {
                return;
            }
        }
    };

    let work = async {
        let (served, (), (), (), connected, (), (), (), ()) = tokio::join!(
            server,
            everyday.run(&app, stopping.clone()),
            for_model.run(&app, stopping.clone()),
            reading.run(&app, stopping.clone()),
            discord::run(config, &app, stopping.clone()),
            sweeping,
            disk::watch(|| disk::Space::in_folder(&config.data_dir), stopping.clone()),
            clock::look(config, stopping.clone()),
            status::tell(&app, env!("CARGO_PKG_VERSION"), stopping.clone())
        );
        // Answers and approved actions that are still under way.
        app.tasks.close();
        app.tasks.wait().await;
        connected?;
        served.map_err(|error| Error::internal("serving the site").caused_by(error))
    };
    tokio::pin!(work);
    tokio::select! {
        ended = &mut work => return ended,
        () = signal => tracing::info!("stopping"),
    }
    stop.send_replace(true);
    match tokio::time::timeout(LAST_WORK, work).await {
        Ok(ended) => ended,
        Err(_) => {
            tracing::warn!("stopped with work unfinished");
            Ok(())
        }
    }
}

/// Only with `simulation.panic`: a test checks that the panic hook hides the text.
#[expect(clippy::panic, reason = "it is there to panic")]
fn simulate_a_bug(text: String) {
    std::panic::panic_any(text)
}

#[cfg(unix)]
fn stop_signal() -> Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let listen = |kind| {
        signal(kind).map_err(|error| Error::internal("listening for signals").caused_by(error))
    };
    let (mut terminate, mut interrupt) =
        (listen(SignalKind::terminate())?, listen(SignalKind::interrupt())?);
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(not(unix))]
fn stop_signal() -> Result<impl Future<Output = ()>> {
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}
