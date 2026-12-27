use std::panic::PanicHookInfo;
use tracing::Metadata;
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

/// Logs to stderr. `DOBBY_LOG` sets the level, for example `debug` or `info,dobby_app=debug`.
pub fn start() {
    let filter = EnvFilter::try_from_env("DOBBY_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let output = tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_ansi(false);
    tracing_subscriber::registry().with(filter).with(filter_fn(may_log)).with(output).init();
    std::panic::set_hook(Box::new(log_panic));
}

/// These libraries log addresses and headers, which hold Discord's tokens, so no setting turns them on.
fn may_log(what: &Metadata<'_>) -> bool {
    !["twilight_http", "h2", "hyper"].iter().any(|name| what.target().starts_with(name))
}

/// Says where, and never the panic's own text: it can quote what the code was working on.
fn log_panic(panic: &PanicHookInfo<'_>) {
    let (file, line) = panic.location().map_or(("unknown", 0), |at| (at.file(), at.line()));
    tracing::error!(file, line, "a bug: the program panicked");
}

#[cfg(test)]
#[allow(clippy::panic)]
pub(crate) mod tests {
    use super::*;
    use std::{
        io::Write,
        sync::{Arc, Mutex},
    };

    #[derive(Clone, Default)]
    pub(crate) struct Log(Arc<Mutex<Vec<u8>>>);

    impl Log {
        pub(crate) fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn libraries_that_log_tokens_stay_silent() {
        let log = Log::default();
        let writer = log.clone();
        let output = tracing_subscriber::fmt::layer().with_writer(move || writer.clone());
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::new("trace"))
            .with(filter_fn(may_log))
            .with(output);
        tracing::subscriber::with_default(subscriber, || {
            tracing::trace!(target: "twilight_http::client", "synthetic-token");
            tracing::warn!(target: "hyper_util::client", "synthetic-token");
            tracing::trace!("kept");
        });
        let logged = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(logged.contains("kept") && !logged.contains("synthetic-token"), "{logged}");
    }

    #[test]
    fn a_panic_does_not_log_what_people_wrote() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt().with_writer(move || writer.clone()).finish();
        let earlier = std::panic::take_hook();
        std::panic::set_hook(Box::new(log_panic));
        tracing::subscriber::with_default(subscriber, || {
            // As a library does that quotes what it was given.
            let panicking = || panic!("can't read \"private words\"");
            assert!(std::panic::catch_unwind(panicking).is_err());
        });
        std::panic::set_hook(earlier);
        let logged = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(logged.contains("logging.rs") && !logged.contains("private"), "{logged}");
    }
}
