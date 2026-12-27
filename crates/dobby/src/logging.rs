use std::panic::PanicHookInfo;
use tracing_subscriber::EnvFilter;

/// Logs to stderr. `DOBBY_LOG` sets the level, for example `debug` or `info,dobby_app=debug`.
pub fn start() {
    let filter = EnvFilter::try_from_env("DOBBY_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    std::panic::set_hook(Box::new(log_panic));
}

/// Says where, and never the panic's own text: it can quote what the code was working on.
fn log_panic(panic: &PanicHookInfo<'_>) {
    let (file, line) = panic.location().map_or(("unknown", 0), |at| (at.file(), at.line()));
    tracing::error!(file, line, "a bug: the program panicked");
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        sync::{Arc, Mutex},
    };

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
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
