//! Takes the audio from Dobby as it comes, also while the model works, and holds what waits.

use dobby_core::transcription::{MAX_QUIET, STILL_HERE, frame_length};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    collections::VecDeque,
    io::Read,
    os::fd::AsFd,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use zeroize::Zeroizing;

/// More than the longest recording, which has three hours. With more waiting, the pipe fills up.
const MOST_BYTES: usize = 190 * 60 * 32_000;
const LOOK_AGAIN: Duration = Duration::from_secs(1);

pub enum Next {
    Audio(Zeroizing<Vec<u8>>),
    End,
    /// A frame that breaks the protocol.
    Broken,
}

/// Dobby is gone, or said nothing for too long.
#[derive(Debug, PartialEq, Eq)]
pub struct Abandoned;

#[derive(Default)]
struct Waiting {
    frames: VecDeque<Next>,
    bytes: usize,
}

pub struct Queue {
    waiting: Mutex<Waiting>,
    changed: Condvar,
    most_bytes: usize,
    max_quiet: Duration,
}

impl Default for Queue {
    fn default() -> Self {
        Self::new(MOST_BYTES, MAX_QUIET)
    }
}

impl Queue {
    fn new(most_bytes: usize, max_quiet: Duration) -> Self {
        Self { waiting: Mutex::default(), changed: Condvar::new(), most_bytes, max_quiet }
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next frame. Waits for it.
    pub fn next(&self) -> Next {
        let mut waiting = self.waiting();
        loop {
            if let Some(next) = waiting.frames.pop_front() {
                if let Next::Audio(audio) = &next {
                    waiting.bytes -= audio.len();
                }
                self.changed.notify_all();
                return next;
            }
            waiting = self.changed.wait(waiting).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits for room. `is_gone` says whether Dobby ended meanwhile.
    fn add(&self, next: Next, is_gone: impl Fn() -> bool) -> Result<(), Abandoned> {
        let mut waiting = self.waiting();
        if let Next::Audio(audio) = &next {
            while waiting.bytes + audio.len() > self.most_bytes && waiting.bytes > 0 {
                let changed = self.changed.wait_timeout(waiting, LOOK_AGAIN);
                waiting = changed.unwrap_or_else(PoisonError::into_inner).0;
                if is_gone() {
                    return Err(Abandoned);
                }
            }
            waiting.bytes += audio.len();
        }
        waiting.frames.push_back(next);
        self.changed.notify_all();
        Ok(())
    }

    /// Reads until the recording ends or breaks the protocol.
    pub fn fill(&self, mut input: impl Read + AsFd) -> Result<(), Abandoned> {
        loop {
            let mut header = [0; 4];
            self.read(&mut input, &mut header)?;
            if u32::from_le_bytes(header) == STILL_HERE {
                continue;
            }
            let next = match frame_length(header) {
                Ok(0) => Next::End,
                Ok(length) => {
                    let mut audio = Zeroizing::new(vec![0; length]);
                    self.read(&mut input, &mut audio)?;
                    Next::Audio(audio)
                }
                Err(_) => Next::Broken,
            };
            let is_last = !matches!(next, Next::Audio(_));
            self.add(next, || is_closed(&input))?;
            if is_last {
                return Ok(());
            }
        }
    }

    fn read(&self, input: &mut (impl Read + AsFd), mut into: &mut [u8]) -> Result<(), Abandoned> {
        let quiet = Timespec::try_from(self.max_quiet).map_err(|_| Abandoned)?;
        while !into.is_empty() {
            let is_ready = {
                let mut wait = [PollFd::new(&*input, PollFlags::IN)];
                match poll(&mut wait, Some(&quiet)) {
                    Err(rustix::io::Errno::INTR) => continue,
                    ready => ready.map_err(|_| Abandoned)?,
                }
            };
            if is_ready == 0 {
                return Err(Abandoned);
            }
            match input.read(into) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(0) | Err(_) => return Err(Abandoned),
                Ok(read) => into = &mut std::mem::take(&mut into)[read..],
            }
        }
        Ok(())
    }
}

/// Whether nobody can write to this pipe any more.
fn is_closed(input: &impl AsFd) -> bool {
    let mut look = [PollFd::new(input, PollFlags::empty())];
    let now = Timespec { tv_sec: 0, tv_nsec: 0 };
    poll(&mut look, Some(&now)).is_ok() && look[0].revents().contains(PollFlags::HUP)
}

#[cfg(test)]
mod tests;
