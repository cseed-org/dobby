//! Speech to text in a process of its own, so its memory goes back when it ends and the speech
//! libraries stay out of Dobby's build. The protocol is in `dobby_core::transcription`.
//!
//! Not built yet: it reads the start line and says so.

use dobby_core::transcription::{Event, FailureReason, PROTOCOL_VERSION, Start};
use std::{
    io::{self, BufRead, Write},
    process::ExitCode,
};

const MAX_START_LINE: u64 = 1024;

fn main() -> ExitCode {
    // A panic's own text can quote what was said.
    std::panic::set_hook(Box::new(|_| {}));
    let reason = start(io::stdin().lock());
    let mut line = serde_json::to_vec(&Event::Failed { reason }).unwrap_or_default();
    line.push(b'\n');
    // If Dobby is gone, there is nobody left to tell.
    let _ = io::stdout().write_all(&line);
    ExitCode::FAILURE
}

fn start(input: impl BufRead) -> FailureReason {
    let mut line = String::new();
    let read = input.take(MAX_START_LINE).read_line(&mut line);
    match (read, serde_json::from_str::<Start>(&line)) {
        (Ok(_), Ok(start)) if start.version == PROTOCOL_VERSION => FailureReason::NotBuilt,
        _ => FailureReason::BadInput,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_checks_the_start_line() {
        let line = serde_json::to_string(&Start::default()).unwrap() + "\n";
        assert_eq!(start(line.as_bytes()), FailureReason::NotBuilt);
        assert_eq!(start(&b"{\"version\":99}\n"[..]), FailureReason::BadInput);
        assert_eq!(start(&b""[..]), FailureReason::BadInput);
        assert_eq!(start(&[b'x'; 5000][..]), FailureReason::BadInput);
    }
}
