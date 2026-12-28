use dobby_core::ids::MessageId;
use jiff::Timestamp;
use std::{
    fs::{self, File},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::atomic::{AtomicU16, Ordering},
    thread,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(20);

/// An address nobody else uses, without asking for a free port and losing it again: Linux has all of
/// 127.0.0.0/8, so the IP comes from this process's ID and the port from a counter.
fn own_address() -> SocketAddr {
    static NEXT: AtomicU16 = AtomicU16::new(20_000);
    let [_, a, b, c] = (std::process::id() << 2).to_be_bytes();
    let port = NEXT.fetch_add(1, Ordering::Relaxed);
    let ip = if cfg!(target_os = "linux") { [127, a, b, c | 1] } else { [127, 0, 0, 1] };
    SocketAddr::from((ip, port))
}

/// What the program reports when nothing is due and no answer to a message is under way.
struct Idle {
    /// How many times it did so.
    reports: u64,
    /// The time it last did so for.
    time: Timestamp,
    /// The last message it had heard by then, or 0.
    heard: u64,
}

/// The real program in a folder of its own, with simulated time. Point it at simulated services
/// with `settings`, which is added to its `dobby.toml`.
pub struct DobbyProcess {
    program: PathBuf,
    address: SocketAddr,
    folder: tempfile::TempDir,
    environment: Vec<(&'static str, PathBuf)>,
    running: Option<Child>,
}

impl DobbyProcess {
    /// `program` is `env!("CARGO_BIN_EXE_dobby")`, which only the `dobby` crate's tests have.
    pub fn new(program: &str, settings: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let address = own_address();
        let path = |name: &str| folder.path().join(name).display().to_string();
        let text = format!(
            "data_dir = '{}'\nlisten = '{address}'\n{settings}\n[simulation]\nclock_file = '{}'\n",
            folder.path().display(),
            path("clock"),
        );
        fs::write(folder.path().join("dobby.toml"), text).unwrap();
        let mut process = Self {
            program: program.into(),
            address,
            folder,
            environment: Vec::new(),
            running: None,
        };
        process.set_time("2026-12-26T12:00:00Z");
        process
    }

    /// Where its page and health checks listen.
    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn folder(&self) -> &Path {
        self.folder.path()
    }

    /// Writes a secret's file and names it in the variable.
    pub fn secret(&mut self, variable: &'static str, value: &str) {
        let file = self.folder.path().join(variable);
        fs::write(&file, value).unwrap();
        self.environment.push((variable, file));
    }

    /// Moves the program's clock. While it runs, this first waits until it has seen everything that
    /// was stored before the call, such as a new schedule, and afterwards until all scheduled work
    /// that is due at the new time has ended. So a test can also see what did not happen.
    pub fn set_time(&mut self, time: &str) {
        if self.running.is_some() {
            // The next report may rest on a look from before this call; the one after it does not.
            let seen = self.idle_report().map_or(0, |idle| idle.reports);
            self.wait_until_idle(seen + 2, 0);
        }
        self.move_clock(time);
        if self.running.is_some() {
            self.wait_until_idle(1, 0);
        }
    }

    /// Moves the clock and waits for nothing, for a test that stops the program in the middle of what
    /// is due then.
    pub fn move_clock(&self, time: &str) {
        let (new, file) = (self.folder.path().join("clock.new"), self.folder.path().join("clock"));
        fs::write(&new, time).unwrap();
        fs::rename(new, file).unwrap();
    }

    /// Waits until the program has heard this message or a later one since it started, and has
    /// answered every message it heard. Afterwards, an answer that isn't there doesn't come at this
    /// time. Work that failed can still be tried again after [`set_time`](Self::set_time).
    /// It waits for answers to commands, buttons and forms too, but only for those that Dobby has heard.
    pub fn wait_until_heard(&mut self, message: MessageId) {
        self.wait_until_idle(1, message.get());
    }

    fn idle_report(&self) -> Option<Idle> {
        let text = fs::read_to_string(self.folder.path().join("clock.idle")).ok()?;
        let mut parts = text.split(' ');
        let (reports, time, heard) = (parts.next()?, parts.next()?, parts.next()?);
        Some(Idle {
            reports: reports.parse().ok()?,
            time: time.parse().ok()?,
            heard: heard.parse().ok()?,
        })
    }

    /// Until the program has made this many reports, and the last is for the time it is now and for
    /// this message or a later one.
    fn wait_until_idle(&mut self, reports: u64, heard: u64) {
        let clock = fs::read_to_string(self.folder.path().join("clock")).unwrap();
        let now: Timestamp = clock.trim().parse().unwrap();
        let started = Instant::now();
        let fits = |idle: Idle| idle.reports >= reports && idle.time == now && idle.heard >= heard;
        while !self.idle_report().is_some_and(fits) {
            let ended = self.running.as_mut().and_then(|child| child.try_wait().unwrap());
            assert!(ended.is_none(), "it ended while the test waited for it:\n{}", self.log());
            let what = "it is still working, or never heard of the message";
            assert!(started.elapsed() < PATIENCE, "{what}:\n{}", self.log());
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs one command to its end.
    pub fn command(&self, arguments: &[&str]) -> Output {
        self.prepare(arguments).output().unwrap()
    }

    /// Starts `dobby run`, and waits until it is ready and did what is due.
    pub fn start(&mut self) {
        let _ = fs::remove_file(self.folder.path().join("clock.idle"));
        let log = File::options().create(true).append(true).open(self.log_file()).unwrap();
        let mut command = self.prepare(&["run"]);
        command.stdin(Stdio::null()).stdout(log.try_clone().unwrap()).stderr(log);
        self.running = Some(command.spawn().unwrap());
        let started = Instant::now();
        while !self.command(&["health", "ready"]).status.success() {
            let ended = self.running.as_mut().unwrap().try_wait().unwrap();
            assert!(ended.is_none(), "it ended while starting:\n{}", self.log());
            assert!(started.elapsed() < PATIENCE, "it did not get ready:\n{}", self.log());
            thread::sleep(Duration::from_millis(20));
        }
        self.wait_until_idle(1, 0);
    }

    /// Of the running program.
    pub fn id(&self) -> u32 {
        self.running.as_ref().expect("it is not running").id()
    }

    pub fn database(&self) -> PathBuf {
        self.folder.path().join("dobby.sqlite3")
    }

    /// Asks it to stop, as Docker does, and waits.
    pub fn stop(&mut self) -> ExitStatus {
        let mut child = self.running.take().expect("it is not running");
        let asked = Command::new("sh").args(["-c", &format!("kill -TERM {}", child.id())]).status();
        assert!(asked.unwrap().success());
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if started.elapsed() > PATIENCE {
                let _ = child.kill();
                panic!("it did not stop:\n{}", self.log());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Ends it at once, as a crash or a power cut does.
    pub fn kill(&mut self) {
        let mut child = self.running.take().expect("it is not running");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Everything it logged, over all its runs.
    pub fn log(&self) -> String {
        fs::read_to_string(self.log_file()).unwrap_or_default()
    }

    fn log_file(&self) -> PathBuf {
        self.folder.path().join("log")
    }

    fn prepare(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            // Where a coverage build writes what it measured.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|file| ("LLVM_PROFILE_FILE", file)))
            .env("DOBBY_LOG", "trace")
            .envs(self.environment.iter().map(|(name, file)| (*name, file)))
            .arg("--config")
            .arg(self.folder.path().join("dobby.toml"))
            .args(arguments);
        command
    }
}

impl Drop for DobbyProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.running.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "it ended while the test waited for it")]
    fn a_program_that_ends_is_not_called_busy() {
        let program = std::env::current_exe().unwrap();
        let mut process = DobbyProcess::new(program.to_str().unwrap(), "");
        // Lists these tests and ends, without a report.
        let short = Command::new(program).arg("--list").stdout(Stdio::null()).spawn();
        process.running = Some(short.unwrap());
        process.wait_until_idle(1, 0);
    }
}
