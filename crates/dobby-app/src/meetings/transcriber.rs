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
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinHandle,
    time::timeout,
};
use zeroize::Zeroizing;

const CONTEXT: &str = "turning speech into text";
const MOST_SAMPLES: usize = MAX_FRAME_BYTES / 2;
const SAMPLES_IN_MS: u64 = SAMPLE_RATE as u64 / 1000;
/// With one that breaks off again and again, a recording would be mostly gaps.
const MOST_RESTARTS: u32 = 5;

/// 16-bit samples as bytes, overwritten when they are dropped.
type Audio = Zeroizing<Vec<u8>>;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// For reading the model from the disk. The recorder's page waits 40 seconds.
    pub start: Duration,
    /// For taking a piece of audio. A start in between has to fit in.
    pub push: Duration,
    /// Without a word from the process while it has work, it hangs. A piece of 30 seconds takes a
    /// Raspberry Pi a few seconds.
    pub silent: Duration,
    /// How often the process hears that Dobby is still here.
    pub still_here: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(35),
            push: Duration::from_mins(1),
            silent: Duration::from_mins(3),
            still_here: Duration::from_secs(30),
        }
    }
}

pub struct ProcessTranscriber {
    settings: Arc<Settings>,
    /// The computer has room for one recording at a time.
    free: Arc<Semaphore>,
}

struct Settings {
    program: PathBuf,
    model: PathBuf,
    limits: Limits,
}

impl ProcessTranscriber {
    /// `model` is the folder with the model's files.
    pub fn new(program: PathBuf, model: PathBuf, limits: Limits) -> Self {
        let settings = Arc::new(Settings { program, model, limits });
        Self { settings, free: Arc::new(Semaphore::new(1)) }
    }
}

#[async_trait]
impl Transcriber for ProcessTranscriber {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        let place = Arc::clone(&self.free).try_acquire_owned().map_err(|_| {
            Error::new(ErrorKind::Conflict, CONTEXT)
                .told("Dobby is recording another meeting. It can do one at a time.")
        })?;
        let process = Process::start(&self.settings).await?;
        let (audio, incoming) = mpsc::channel(1);
        let text = Arc::<Mutex<Text>>::default();
        let settings = Arc::clone(&self.settings);
        let work = work(settings, process, incoming, Arc::clone(&text));
        let task = tokio::spawn(async move {
            work.await;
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
    /// Not recorded. They wait until the text is that far, so that everything comes in order.
    gaps: VecDeque<(u64, u64)>,
    done: u64,
}

impl Text {
    fn take(&mut self) -> Vec<Passage> {
        while let Some((start_ms, end_ms)) =
            self.gaps.pop_front_if(|(start, _)| *start <= self.done)
        {
            self.passages.push(Passage::Gap { start_ms, end_ms });
        }
        let mut found = std::mem::take(&mut self.passages);
        found.sort_by_key(Passage::start_ms);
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

    /// The audio up to here is gone without its text.
    fn lose(&mut self, until: u64) {
        if self.done < until {
            self.passages.push(Passage::Gap { start_ms: self.done, end_ms: until });
            self.done = until;
        }
    }
}

fn lock(text: &Mutex<Text>) -> MutexGuard<'_, Text> {
    text.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Feeds one process after the other until the recording ends or no process works.
async fn work(
    settings: Arc<Settings>,
    mut process: Process,
    mut incoming: mpsc::Receiver<Audio>,
    text: Arc<Mutex<Text>>,
) {
    let mut taken = 0;
    for restarts in 0.. {
        let ended = process.feed(&settings.limits, &mut incoming, &mut taken, &text).await;
        process.end().await;
        if matches!(ended, Ended::Done) {
            return;
        }
        lock(&text).lose(taken / SAMPLES_IN_MS);
        tracing::warn!(restarts, "speech to text broke off, and what it had not written is lost");
        if matches!(ended, Ended::BrokeAtTheEnd) || restarts == MOST_RESTARTS {
            return;
        }
        process = match Process::start(&settings).await {
            Ok(process) => process.from(taken),
            Err(error) => {
                tracing::error!(%error, "speech to text does not start again");
                return;
            }
        };
    }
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

    async fn gap(&mut self, length_ms: u64) -> Result<()> {
        // Silence in its place keeps the times right.
        let mut left = length_ms.saturating_mul(SAMPLES_IN_MS);
        while left > 0 {
            let samples = left.min(MOST_SAMPLES as u64);
            let start = self.heard / SAMPLES_IN_MS;
            self.send(Zeroizing::new(vec![0; samples as usize * 2])).await?;
            lock(&self.text).gaps.push_back((start, self.heard / SAMPLES_IN_MS));
            left -= samples;
        }
        Ok(())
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
