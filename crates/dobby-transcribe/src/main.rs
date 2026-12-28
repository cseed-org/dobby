//! The program. See the library beside it.

use std::process::ExitCode;

#[cfg(all(target_os = "linux", feature = "speech"))]
fn main() -> ExitCode {
    use dobby_transcribe::{Memory, run, speech::Parakeet};
    run(Memory::Locked, Parakeet::load)
}

/// Without the speech libraries it only says that it can't.
#[cfg(not(all(target_os = "linux", feature = "speech")))]
fn main() -> ExitCode {
    use dobby_core::transcription::{Event, FailureReason};
    use std::io::Write;
    let event = Event::Failed { reason: FailureReason::NotBuilt };
    let line = serde_json::to_string(&event).unwrap_or_default() + "\n";
    let _ = std::io::stdout().write_all(line.as_bytes());
    ExitCode::FAILURE
}
