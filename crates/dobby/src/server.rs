//! Answers connections to the page and the health checks. `axum::serve` would do, but has no limit for a
//! connection that never finishes its headers, and enough of those would fill Dobby's memory.

use axum::{Router, serve::Listener};
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use std::{pin::pin, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
};
use tokio_util::task::TaskTracker;

/// How long a connection may take for the headers of a request. Waiting for the next request counts too.
/// `cloudflared` closes a connection after 90 seconds without one. If Dobby were first, the tunnel could
/// just be sending a request then, and lose it.
pub const PATIENCE: Duration = Duration::from_secs(100);

/// What Dobby keeps in memory for one connection. Real headers are far shorter.
const MOST_HEADERS: usize = 64 * 1024;

/// Until `stopping`, and then until the requests under way have their answer.
pub async fn serve(
    mut listener: TcpListener,
    routes: Router,
    patience: Duration,
    stopping: watch::Receiver<bool>,
) {
    let open = TaskTracker::new();
    loop {
        tokio::select! {
            (stream, _) = Listener::accept(&mut listener) => {
                open.spawn(answer(stream, routes.clone(), patience, stopping.clone()));
            }
            () = stopped(stopping.clone()) => break,
        }
    }
    drop(listener);
    open.close();
    open.wait().await;
}

async fn stopped(mut stopping: watch::Receiver<bool>) {
    let _ = stopping.wait_for(|stop| *stop).await;
}

async fn answer(
    stream: TcpStream,
    routes: Router,
    patience: Duration,
    stopping: watch::Receiver<bool>,
) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(patience).max_buf_size(MOST_HEADERS);
    let routes = TowerToHyperService::new(routes);
    let mut connection = pin!(http.serve_connection(TokioIo::new(stream), routes));
    // An error is the other side's: it went away, or sent something that isn't HTTP.
    tokio::select! {
        _ = connection.as_mut() => return,
        () = stopped(stopping) => connection.as_mut().graceful_shutdown(),
    }
    let _ = connection.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::net::SocketAddr;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        task::JoinHandle,
        time::timeout,
    };

    const LONG: Duration = Duration::from_secs(20);

    async fn start(
        routes: Router,
        patience: Duration,
    ) -> (SocketAddr, watch::Sender<bool>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopping) = watch::channel(false);
        (address, stop, tokio::spawn(serve(listener, routes, patience, stopping)))
    }

    fn hello() -> Router {
        Router::new().route("/", get(async || "hello"))
    }

    /// Everything until Dobby closes the connection.
    async fn rest(stream: &mut TcpStream) -> String {
        let mut said = Vec::new();
        // Closed with something of ours unread, it ends with an error instead.
        let _ = timeout(LONG, stream.read_to_end(&mut said)).await.expect("it stays open");
        String::from_utf8(said).unwrap()
    }

    #[tokio::test]
    async fn headers_that_never_end_are_cut_off() {
        let (address, _stop, _server) = start(hello(), Duration::from_millis(50)).await;
        for sent in ["", "GET / HTTP/1.1\r\nhost: a.example\r\nx-slow: "] {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream.write_all(sent.as_bytes()).await.unwrap();
            let said = rest(&mut stream).await;
            assert!(!said.contains("hello"), "{said}");
        }
        // The next one gets its answer.
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\nhost: a.example\r\n\r\n").await.unwrap();
        assert!(rest(&mut stream).await.ends_with("hello"));
    }

    #[tokio::test]
    async fn headers_that_are_too_long_are_refused() {
        let (address, _stop, _server) = start(hello(), LONG * 2).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\nhost: a.example\r\nx-long: ").await.unwrap();
        let _ = stream.write_all(&vec![b'a'; MOST_HEADERS * 2]).await;
        let said = rest(&mut stream).await;
        assert!(!said.contains("hello"), "{said}");
    }

    #[tokio::test]
    async fn stopping_waits_for_an_answer_and_not_for_an_idle_connection() {
        let (asked, mut was_asked) = watch::channel(false);
        let (go_on, going_on) = watch::channel(false);
        let slow = async move || {
            asked.send_replace(true);
            stopped(going_on).await;
            "done"
        };
        let (address, stop, server) = start(Router::new().route("/", get(slow)), LONG * 2).await;
        let mut idle = TcpStream::connect(address).await.unwrap();
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\nhost: a.example\r\n\r\n").await.unwrap();
        was_asked.wait_for(|asked| *asked).await.unwrap();

        stop.send_replace(true);
        assert_eq!(rest(&mut idle).await, "");
        assert!(!server.is_finished(), "it left someone without an answer");
        go_on.send_replace(true);
        assert!(rest(&mut stream).await.ends_with("done"));
        timeout(LONG, server).await.expect("it goes on").unwrap();
    }
}
