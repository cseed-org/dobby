//! The program with a made-up model, for tests without the speech libraries. It is not in the image.
//! Everything that isn't silence is speech, half a second of silence ends it, and its text says how loud
//! it was. Some loudnesses make it misbehave.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    dobby_transcribe::run(dobby_transcribe::Memory::LockedIfAllowed, pretend::load)
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
#[allow(clippy::panic, clippy::print_stdout, clippy::print_stderr)]
mod pretend {
    use dobby_core::transcription::FailureReason;
    use dobby_transcribe::Engine;
    use rustix::process::{getppid, test_kill_process};
    use std::{
        fs::{self, File},
        io::{self, ErrorKind},
        net::UdpSocket,
        os::unix::net::UnixStream,
        process::Command,
        sync::mpsc::{Receiver, Sender, channel},
        thread::{sleep, spawn},
        time::Duration,
    };

    /// Windows of silence that end what was said.
    const PAUSE: usize = 16;

    /// Everyone may read it, and it has nothing to do with speech.
    const FILE: &str = "/etc/passwd";

    pub struct Pretend {
        /// Counts down after the last sound.
        speech: usize,
        /// Whether it could read [`FILE`] while it loaded.
        could_read: bool,
        could_write: bool,
        /// A thread from before the end of loading, as the library has some. It answers with [`attempts`].
        ask: Sender<()>,
        answer: Receiver<String>,
    }

    impl Pretend {
        fn new() -> Self {
            let (ask, asked) = channel();
            let (tell, answer) = channel();
            spawn(move || while asked.recv().is_ok() && tell.send(attempts()).is_ok() {});
            let could_read = File::open(FILE).is_ok();
            let could_write = File::options().write(true).open("/dev/null").is_ok();
            Self { speech: 0, could_read, could_write, ask, answer }
        }
    }

    /// What code that took over this process could try. Names what was not refused.
    fn attempts() -> String {
        let dobby =
            getppid().map_or(Ok(()), |dobby| test_kill_process(dobby).map_err(io::Error::from));
        let tried = [
            ("file", File::open(FILE).map(drop)),
            // There is nothing, but that is another error.
            ("delete", fs::remove_file("/nowhere/at-all")),
            ("network", UdpSocket::bind("127.0.0.1:0").map(drop)),
            ("socket", UnixStream::pair().map(drop)),
            ("program", Command::new("/bin/true").status().map(drop)),
            ("signal", dobby),
        ];
        let is_refused = |done: &io::Result<()>| {
            done.as_ref().is_err_and(|error| error.kind() == ErrorKind::PermissionDenied)
        };
        let names: Vec<_> =
            tried.iter().filter(|(_, done)| !is_refused(done)).map(|(name, _)| *name).collect();
        if names.is_empty() { "nothing".into() } else { names.join(" ") }
    }

    pub fn load(folder: &str) -> Result<Pretend, FailureReason> {
        match folder {
            "missing" => Err(FailureReason::ModelMissing),
            "unbuilt" => Err(FailureReason::NotBuilt),
            "unlocked" => Err(FailureReason::MemoryNotLocked),
            "full" => Err(FailureReason::MemoryFull),
            "broken" => Err(FailureReason::Internal),
            "hangs" => loop {
                sleep(Duration::from_secs(60));
            },
            _ => Ok(Pretend::new()),
        }
    }

    impl Engine for Pretend {
        fn is_speech(&mut self, window: &[f32]) -> bool {
            let is_loud = window.iter().any(|sample| *sample != 0.0);
            self.speech = if is_loud { PAUSE } else { self.speech.saturating_sub(1) };
            self.speech > 0
        }

        fn write(&mut self, samples: &[f32]) -> Option<String> {
            let loudest = samples.iter().copied().fold(0.0, f32::max);
            match (loudest * 32768.0) as i32 {
                666 => panic!("a secret word"),
                667 => std::process::abort(),
                668 => loop {
                    sleep(Duration::from_secs(60));
                },
                669 => Some(" . ".into()),
                670 => None,
                671 => {
                    let _ = self.ask.send(());
                    Some(format!("{}, {}", attempts(), self.answer.recv().unwrap_or_default()))
                }
                672 => Some(format!("read {}", self.could_read)),
                673 => Some(format!("wrote {}", self.could_write)),
                loudness => {
                    // What a library might do.
                    println!("a secret word");
                    eprintln!("a secret word");
                    Some(format!(" loud {loudness} "))
                }
            }
        }
    }

    /// Otherwise it would prove nothing that they fail.
    #[test]
    fn without_a_wall_all_of_it_works() {
        assert_eq!(attempts(), "file delete network socket program signal");
    }
}
