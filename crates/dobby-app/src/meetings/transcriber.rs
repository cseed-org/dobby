//! Starts `dobby-transcribe` for a recording, feeds it, and starts it again if it breaks off.

mod process;

use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ports::transcriber::{Transcriber, TranscriptionSession},
    transcription::{MAX_FRAME_BYTES, Passage, Progress, SAMPLE_RATE},
};
use process::{Ended, Process};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinHandle,
    time::{Instant, timeout},
};
use zeroize::Zeroizing;

const CONTEXT: &str = "turning speech into text";
const MOST_SAMPLES: usize = MAX_FRAME_BYTES / 2;
const SAMPLES_IN_MS: u64 = SAMPLE_RATE as u64 / 1000;
/// With one that breaks off again and again, a recording would be mostly gaps.
const MOST_RESTARTS: u32 = 5;
/// In bytes, for text that nobody has asked for yet. All the words of three hours are a twentieth of it.
const MOST_TEXT: usize = 4 * 1024 * 1024;
/// What a passage takes beside its words.
const PASSAGE: usize = 64;
/// The place of a recording is free a moment after it was dropped.
const MOMENT: Duration = Duration::from_secs(2);

/// 16-bit samples as bytes, overwritten when they are dropped.
type Audio = Zeroizing<Vec<u8>>;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// For reading the model from the disk. The recorder waits 80 seconds.
    pub start: Duration,
    /// For taking a piece of audio. A start in between has to fit in.
    pub push: Duration,
    /// Without a word from the process while it has work, it hangs. A piece of 30 seconds takes a
    /// Raspberry Pi a few seconds.
    pub silent: Duration,
    /// How often the process hears that Dobby is still here.
    pub still_here: Duration,
    /// After a process broke off for good, none starts for this long. Loading the model again and again would
    /// only take the memory and the disk from everything else on the computer.
    pub rest: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(35),
            push: Duration::from_mins(1),
            silent: Duration::from_mins(3),
            still_here: Duration::from_secs(30),
            rest: Duration::from_mins(1),
        }
    }
}

pub struct ProcessTranscriber {
    settings: Arc<Settings>,
    /// The computer has room for one recording at a time.
    free: Arc<Semaphore>,
    rests_until: Rest,
}

/// Until when no process starts.
type Rest = Arc<Mutex<Option<Instant>>>;

struct Settings {
    program: PathBuf,
    model: PathBuf,
    limits: Limits,
    /// As the first process said.
    has_landlock: OnceLock<bool>,
}

impl ProcessTranscriber {
    /// `model` is the folder with the model's files.
    pub fn new(program: PathBuf, model: PathBuf, limits: Limits) -> Self {
        let settings = Arc::new(Settings { program, model, limits, has_landlock: OnceLock::new() });
        Self { settings, free: Arc::new(Semaphore::new(1)), rests_until: Rest::default() }
    }

    /// Whether the kernel could keep the process to the files of the model while it loaded. `None` before the
    /// first one was ready.
    pub fn has_landlock(&self) -> Option<bool> {
        self.settings.has_landlock.get().copied()
    }
}

#[async_trait]
impl Transcriber for ProcessTranscriber {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        let place = timeout(MOMENT, Arc::clone(&self.free).acquire_owned()).await;
        let Ok(Ok(place)) = place else {
            return Err(Error::new(ErrorKind::Conflict, CONTEXT)
                .told("Dobby is recording another meeting. It can do one at a time."));
        };
        if lock(&self.rests_until).is_some_and(|until| Instant::now() < until) {
            return Err(Error::new(ErrorKind::Unavailable, CONTEXT)
                .told("Turning speech into text just broke off. Try again in a minute."));
        }
        let rest = self.settings.limits.rest;
        let process = Process::start(&self.settings).await.inspect_err(|error| {
            // Whatever else is wrong, it finds out at once.
            if matches!(error.kind(), ErrorKind::Unavailable | ErrorKind::Timeout) {
                *lock(&self.rests_until) = Some(Instant::now() + rest);
            }
        })?;
        let (audio, incoming) = mpsc::channel(1);
        let text = Arc::<Mutex<Text>>::default();
        let settings = Arc::clone(&self.settings);
        let work = work(settings, process, incoming, Arc::clone(&text));
        let rests_until = Arc::clone(&self.rests_until);
        let task = tokio::spawn(async move {
            if !work.await {
                *lock(&rests_until) = Some(Instant::now() + rest);
            }
            drop(place);
        });
        let limits = self.settings.limits;
        Ok(Box::new(Session { audio: Some(audio), text, heard: 0, task, limits }))
    }
}

/// What came back so far. Times are in milliseconds from the start of the recording.
#[derive(Default)]
struct Text {
    passages: Vec<Passage>,
    /// In bytes, about.
    size: usize,
    done: u64,
}

impl Text {
    fn take(&mut self) -> Vec<Passage> {
        self.size = 0;
        let mut found = std::mem::take(&mut self.passages);
        found.dedup_by(|next, last| match (next, last) {
            (Passage::Gap { start_ms, end_ms }, Passage::Gap { end_ms: last_end, .. })
                if *start_ms <= *last_end =>
            {
                *last_end = (*last_end).max(*end_ms);
                true
            }
            _ => false,
        });
        found
    }

    /// Keeps what the process said. False if that is more than anybody could have said.
    fn add(&mut self, passage: Passage) -> bool {
        let words = match &passage {
            Passage::Speech(segment) => segment.text.expose().len(),
            Passage::Gap { .. } => 0,
        };
        self.size += words + PASSAGE;
        self.done = passage.start_ms();
        self.passages.push(passage);
        self.size <= MOST_TEXT
    }

    /// The audio up to here is gone without its text.
    fn lose(&mut self, until: u64) {
        if self.done < until {
            self.passages.push(Passage::Gap { start_ms: self.done, end_ms: until });
            self.done = until;
        }
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Feeds one process after the other until the recording ends. False if no process works.
async fn work(
    settings: Arc<Settings>,
    mut process: Process,
    mut incoming: mpsc::Receiver<Audio>,
    text: Arc<Mutex<Text>>,
) -> bool {
    let mut taken = 0;
    for restarts in 0.. {
        let ended = process.feed(&settings.limits, &mut incoming, &mut taken, &text).await;
        process.end().await;
        if matches!(ended, Ended::Done) {
            return true;
        }
        lock(&text).lose(taken / SAMPLES_IN_MS);
        tracing::warn!(restarts, "speech to text broke off, and what it had not written is lost");
        match ended {
            Ended::BrokeAtTheEnd => return true,
            // The next one would find no memory either.
            Ended::Full => return false,
            _ if restarts == MOST_RESTARTS => return false,
            _ => {}
        }
        process = match Process::start(&settings).await {
            Ok(process) => process.from(taken),
            Err(error) => {
                tracing::error!(%error, "speech to text does not start again");
                return false;
            }
        };
    }
    false
}

struct Session {
    /// `None` once the recording is over.
    audio: Option<mpsc::Sender<Audio>>,
    text: Arc<Mutex<Text>>,
    /// In samples.
    heard: u64,
    task: JoinHandle<()>,
    limits: Limits,
}

impl Drop for Session {
    fn drop(&mut self) {
        // With the task goes the process, and with that the audio.
        self.task.abort();
    }
}

impl Session {
    async fn send(&mut self, audio: Audio) -> Result<()> {
        let samples = audio.len() as u64 / 2;
        let sending = self.audio.as_ref().ok_or_else(gone)?.send(audio);
        let Ok(sent) = timeout(self.limits.push, sending).await else {
            tracing::warn!("speech to text takes no more audio, and is ended");
            self.stop();
            return Err(Error::new(ErrorKind::Timeout, CONTEXT)
                .told("Turning speech into text got stuck, so Dobby stopped it."));
        };
        sent.map_err(|_| gone())?;
        self.heard += samples;
        Ok(())
    }

    /// With the task goes the process, whatever it is doing.
    fn stop(&mut self) {
        self.audio = None;
        self.task.abort();
        lock(&self.text).lose(self.heard / SAMPLES_IN_MS);
    }
}

fn gone() -> Error {
    Error::new(ErrorKind::Unavailable, CONTEXT)
}

#[async_trait]
impl TranscriptionSession for Session {
    async fn push(&mut self, samples: &[i16]) -> Result<()> {
        if samples.len() > MOST_SAMPLES {
            return Err(Error::new(ErrorKind::InvalidInput, CONTEXT));
        }
        if samples.is_empty() {
            return Ok(());
        }
        // At its full size at once: a buffer that grows leaves copies behind.
        let mut audio = Zeroizing::new(Vec::with_capacity(samples.len() * 2));
        audio.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        self.send(audio).await
    }

    async fn heard(&mut self) -> Result<Progress> {
        // Looked at first: it ends after it has put everything there.
        let is_over = self.audio.is_none() || self.task.is_finished();
        let mut text = lock(&self.text);
        let heard_ms = self.heard / SAMPLES_IN_MS;
        if is_over {
            text.lose(heard_ms);
        }
        let passages = text.take();
        if is_over && passages.is_empty() {
            return Err(gone());
        }
        Ok(Progress { passages, done_ms: text.done, heard_ms })
    }

    async fn finish(mut self: Box<Self>) -> Result<Vec<Passage>> {
        self.audio = None;
        // It works faster than people speak, so this is generous.
        let behind = self.heard / SAMPLES_IN_MS - lock(&self.text).done;
        let longest = self.limits.silent + Duration::from_millis(behind);
        match timeout(longest, &mut self.task).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => tracing::warn!("the task of speech to text broke off"),
            Err(_) => tracing::warn!("speech to text does not get done, and is ended"),
        }
        // Nothing is lost, unless no process worked at the end.
        self.stop();
        Ok(lock(&self.text).take())
    }
}

#[cfg(test)]
mod tests;
