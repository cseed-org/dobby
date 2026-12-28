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
    use std::{thread::sleep, time::Duration};

    /// Windows of silence that end what was said.
    const PAUSE: usize = 16;

    #[derive(Default)]
    pub struct Pretend {
        /// Counts down after the last sound.
        speech: usize,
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
            _ => Ok(Pretend::default()),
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
                loudness => {
                    // What a library might do.
                    println!("a secret word");
                    eprintln!("a secret word");
                    Some(format!(" loud {loudness} "))
                }
            }
        }
    }
}
