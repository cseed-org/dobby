//! What the simulated services share: a server on this machine, in a thread of its own.

use axum::{
    Router,
    body::{Body, Bytes, HttpBody},
    http::{HeaderValue, Response, header},
};
use serde_json::Value;
use std::{
    io::{Error, ErrorKind},
    net::TcpListener,
    pin::Pin,
    sync::mpsc,
    task::{Context, Poll},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

pub const PATIENCE: Duration = Duration::from_secs(20);

/// Stops when it is dropped.
pub struct Server(Option<oneshot::Sender<()>>);

impl Server {
    /// `routes` gets the address, such as `http://127.0.0.1:1234`, before the first request.
    pub fn start(routes: impl FnOnce(String) -> Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let routes = routes(format!("http://{}", listener.local_addr().unwrap()));
        let (stop, stopped) = oneshot::channel::<()>();
        let (ready, is_ready) = mpsc::channel();
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.unwrap().block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                ready.send(()).unwrap();
                tokio::select! {
                    ended = async { axum::serve(listener, routes).await } => ended.unwrap(),
                    _ = stopped => {}
                }
            });
        });
        is_ready.recv().unwrap();
        Self(Some(stop))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            let _ = stop.send(());
        }
    }
}

/// An answer whose connection ends in the middle.
pub fn lost() -> Response<Body> {
    let mut response = Response::new(Body::new(Broken));
    response.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_static("2"));
    response
}

struct Broken;

impl HttpBody for Broken {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Error>>> {
        Poll::Ready(Some(Err(ErrorKind::ConnectionReset.into())))
    }
}

/// An answer that never comes, on a connection that stays open.
pub fn hanging() -> Response<Body> {
    let mut response = Response::new(Body::new(Hanging));
    response.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_static("2"));
    response
}

struct Hanging;

impl HttpBody for Hanging {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Error>>> {
        Poll::Pending
    }
}

/// Whether the text is in the JSON, as it was written: quotes and line breaks are escaped in the
/// JSON itself.
pub fn contains(json: &Value, text: &str) -> bool {
    match json {
        Value::String(known) => known.contains(text),
        Value::Array(parts) => parts.iter().any(|part| contains(part, text)),
        Value::Object(fields) => {
            fields.iter().any(|(name, part)| name.contains(text) || contains(part, text))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => json.to_string().contains(text),
    }
}

/// Looks until there is something, and returns `None` after too long.
pub fn wait_for<T>(look: impl Fn() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    loop {
        let found = look();
        if found.is_some() || started.elapsed() > PATIENCE {
            return found;
        }
        thread::sleep(Duration::from_millis(5));
    }
}
