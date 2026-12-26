use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(20);

/// The real program in a folder of its own, with simulated time. Point it at simulated services
/// with `settings`, which is added to its `dobby.toml`.
pub struct DobbyProcess {
    program: PathBuf,
    folder: tempfile::TempDir,
    environment: Vec<(&'static str, PathBuf)>,
    running: Option<Child>,
}

impl DobbyProcess {
    /// `program` is `env!("CARGO_BIN_EXE_dobby")`, which only the `dobby` crate's tests have.
    pub fn new(program: &str, settings: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        // Free a moment ago. The program can't pick its own port: its health check needs to know it.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let path = |name: &str| folder.path().join(name).display().to_string();
        let text = format!(
            "data_dir = '{}'\nlisten = '{free}'\n{settings}\n[simulation]\nclock_file = '{}'\n",
            folder.path().display(),
            path("clock"),
        );
        fs::write(folder.path().join("dobby.toml"), text).unwrap();
        let process =
            Self { program: program.into(), folder, environment: Vec::new(), running: None };
        process.set_time("2026-12-26T12:00:00Z");
        process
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

    /// Moves the program's clock.
    pub fn set_time(&self, time: &str) {
        let (new, file) = (self.folder.path().join("clock.new"), self.folder.path().join("clock"));
        fs::write(&new, time).unwrap();
        fs::rename(new, file).unwrap();
    }

    /// Runs one command to its end.
    pub fn command(&self, arguments: &[&str]) -> Output {
        self.prepare(arguments).output().unwrap()
    }

    /// Starts `dobby run` and waits until it is ready.
    pub fn start(&mut self) {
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
