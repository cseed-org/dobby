use tracing_subscriber::EnvFilter;

/// Logs to stderr. `DOBBY_LOG` sets the level, for example `debug` or `info,dobby_app=debug`.
pub fn start() {
    let filter = EnvFilter::try_from_env("DOBBY_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
}
