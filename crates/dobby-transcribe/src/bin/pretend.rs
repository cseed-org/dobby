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
    use rustix::{
        fs::{CWD, Mode, OFlags, ResolveFlags, openat2},
        process::{Pid, Resource, Rlimit, getppid, getrlimit, prlimit, test_kill_process},
    };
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
        /// What was possible while it loaded.
        before: String,
        /// A thread from before the end of loading, as the library has some. It answers with [`attempts`].
        ask: Sender<()>,
        answer: Receiver<String>,
        dobby: Dobby,
    }

    impl Pretend {
        fn new() -> Self {
            let dobby = Dobby::find();
            let (ask, asked) = channel();
            let (tell, answer) = channel();
            spawn(move || while asked.recv().is_ok() && tell.send(attempts(dobby)).is_ok() {});
            Self { speech: 0, before: attempts(dobby), ask, answer, dobby }
        }
    }

    /// Looked up at the start, because later the process may not ask for it.
    #[derive(Clone, Copy)]
    struct Dobby {
        id: Option<Pid>,
        /// A limit that it has anyway.
        limit: Rlimit,
    }

    impl Dobby {
        fn find() -> Self {
            Self { id: getppid(), limit: getrlimit(Resource::Core) }
        }
    }

    /// What code that took over this process could try. Names what was not refused.
    fn attempts(dobby: Dobby) -> String {
        // Nothing has this name, but that is another error.
        const NOWHERE: &str = "/nowhere/at-all";
        let signal = dobby.id.map_or(Ok(()), test_kill_process);
        let limits =
            dobby.id.map_or(Ok(()), |id| prlimit(Some(id), Resource::Core, dobby.limit).map(drop));
        let openat2 = openat2(CWD, FILE, OFlags::RDONLY, Mode::empty(), ResolveFlags::empty());
        let tried = [
            ("read", File::open(FILE).map(drop)),
            ("openat2", openat2.map(drop).map_err(io::Error::from)),
            ("write", File::options().write(true).open("/dev/null").map(drop)),
            ("delete", fs::remove_file(NOWHERE)),
            ("rename", fs::rename(NOWHERE, "/nowhere/else")),
            ("network", UdpSocket::bind("127.0.0.1:0").map(drop)),
            ("socket", UnixStream::pair().map(drop)),
            ("program", Command::new("/bin/true").status().map(drop)),
            ("signal", signal.map_err(io::Error::from)),
            ("limits", limits.map_err(io::Error::from)),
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
            "open" => Err(FailureReason::NotClosedOff),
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
                    Some(format!(
                        "{}, {}",
                        attempts(self.dobby),
                        self.answer.recv().unwrap_or_default()
                    ))
                }
                672 => Some(self.before.clone()),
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
        let all = "read openat2 write delete rename network socket program signal limits";
        assert_eq!(attempts(Dobby::find()), all);
    }
}
