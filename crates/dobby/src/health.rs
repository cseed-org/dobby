//! Two questions with different answers. Live: the process responds; restart it if not. Ready: it
//! can do its work; false while it stops or when the database fails.

use axum::{Router, extract::State, http::StatusCode, routing::get};
use dobby_core::{Error, ErrorKind, Result};
use dobby_store::Store;
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    time::Duration,
};
use tokio::sync::watch;

/// So that `doctor` can tell Dobby from another site at its address.
pub const ALIVE: &str = r#"{"service":"dobby"}"#;
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Probe {
    Live,
    Ready,
}

impl Probe {
    const fn path(self) -> &'static str {
        match self {
            Self::Live => "/health/live",
            Self::Ready => "/health/ready",
        }
    }
}

#[derive(Clone)]
struct Health {
    store: Store,
    stopping: watch::Receiver<bool>,
}

pub fn routes(store: Store, stopping: watch::Receiver<bool>) -> Router {
    Router::new()
        .route(Probe::Live.path(), get(async || ALIVE))
        .route(Probe::Ready.path(), get(ready))
        .with_state(Health { store, stopping })
}

async fn ready(State(health): State<Health>) -> StatusCode {
    if *health.stopping.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match tokio::time::timeout(PATIENCE, health.store.ping()).await {
        Ok(Ok(())) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Asks the Dobby that listens on `address`, from the same container.
pub fn ask(address: SocketAddr, probe: Probe) -> Result<()> {
    let failed = |kind| Error::new(kind, "asking Dobby for its health");
    let unreachable = |error: std::io::Error| failed(ErrorKind::Unavailable).caused_by(error);
    let mut address = address;
    if address.ip().is_unspecified() {
        address.set_ip(match address.ip() {
            IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    let mut stream = TcpStream::connect_timeout(&address, PATIENCE).map_err(unreachable)?;
    // Longer than the server's own limit, so its answer arrives.
    stream.set_read_timeout(Some(PATIENCE * 2)).map_err(unreachable)?;
    let request =
        format!("GET {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n", probe.path());
    stream.write_all(request.as_bytes()).map_err(unreachable)?;
    let mut start = [0; 12];
    stream.read_exact(&mut start).map_err(unreachable)?;
    if start == *b"HTTP/1.1 200" { Ok(()) } else { Err(failed(ErrorKind::Unavailable)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_is_live_but_not_ready() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        let (stop, stopping) = watch::channel(false);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, routes(store, stopping)).into_future());
        let ask = |probe| tokio::task::spawn_blocking(move || ask(address, probe).is_ok());

        assert!(ask(Probe::Live).await.unwrap() && ask(Probe::Ready).await.unwrap());
        stop.send(true).unwrap();
        assert!(ask(Probe::Live).await.unwrap() && !ask(Probe::Ready).await.unwrap());
    }
}
