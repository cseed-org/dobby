//! Watches the memory. Docker's limit does nothing on a Raspberry Pi whose kernel leaves it out, and
//! without one a process that grows takes everything else on the computer with it.

use std::{
    fs::File,
    io::{self, Read, Seek},
    thread::sleep,
    time::Duration,
};

/// In kilobytes. The model needs 1.3 GB, and three hours of audio that waits 0.35 GB.
const MOST_USED: u64 = 2 * 1024 * 1024;
/// What has to be left for everything else on the computer.
const LEAST_FREE: u64 = 256 * 1024;

/// Both stay open, because the process can't open them again later.
pub struct Watch {
    process: File,
    computer: File,
}

impl Watch {
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            process: File::open("/proc/self/status")?,
            computer: File::open("/proc/meminfo")?,
        })
    }

    /// Returns when the process has to end.
    pub fn wait_until_full(mut self) {
        while !is_full(&now(&mut self.process), &now(&mut self.computer)) {
            sleep(Duration::from_secs(1));
        }
    }
}

/// More than either file has.
const MOST_BYTES: u64 = 64 * 1024;

/// The system writes such a file anew each time it is read from its start. With a limit, reading doesn't ask for
/// the length first, which the process may not do later.
fn now(file: &mut File) -> String {
    let mut text = String::new();
    let read =
        file.rewind().and_then(|()| file.by_ref().take(MOST_BYTES).read_to_string(&mut text));
    read.map(|_| text).unwrap_or_default()
}

fn is_full(process: &str, computer: &str) -> bool {
    // Nobody could tell when it is too much.
    let Some(used) = kilobytes(process, "VmRSS:") else { return true };
    used > MOST_USED || kilobytes(computer, "MemAvailable:").is_some_and(|free| free < LEAST_FREE)
}

fn kilobytes(text: &str, name: &str) -> Option<u64> {
    let value = text.lines().find_map(|line| line.strip_prefix(name))?;
    value.trim().strip_suffix("kB")?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_full_when_it_grew_too_much_or_nothing_is_left() {
        let full = |used: u64, free: u64| {
            is_full(
                &format!("Name:\tpretend\nVmRSS:\t {used} kB\nVmSwap:\t 0 kB\n"),
                &format!("MemFree:  1 kB\nMemAvailable:  {free} kB\n"),
            )
        };
        assert!(!full(1_300_000, 8_000_000));
        assert!(!full(MOST_USED, LEAST_FREE));
        assert!(full(MOST_USED + 1, 8_000_000));
        assert!(full(1_300_000, LEAST_FREE - 1));
        assert!(is_full("", ""));
    }

    #[test]
    fn it_understands_this_computer() {
        let Watch { mut process, mut computer } = Watch::open().unwrap();
        let mut used = || kilobytes(&now(&mut process), "VmRSS:").unwrap();
        assert!((100..MOST_USED).contains(&used()));
        assert!(kilobytes(&now(&mut computer), "MemAvailable:").unwrap() > 0);
        // It isn't what the file said when it was opened.
        let before = used();
        let much = vec![1_u8; 50 * 1024 * 1024];
        assert!(used() > before + 40 * 1024, "{}", much.len());
    }
}
