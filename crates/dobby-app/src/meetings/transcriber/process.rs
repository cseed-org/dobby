use super::{Audio, CONTEXT, Limits, SAMPLES_IN_MS, Settings, Text, lock};
use dobby_core::{
    Error, ErrorKind, Result,
    transcription::{Event, FailureReason, Passage, STILL_HERE, Start, frame_header},
};
use std::{process::Stdio, sync::Mutex, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout, timeout_at},
};
use zeroize::Zeroizing;

/// No piece of speech has more text than this.
const MAX_LINE: usize = 64 * 1024;

/// A process that waits for a broken disk ends only when the disk answers.
const LAST_MOMENT: Duration = Duration::from_secs(5);
/// For reading what a process still said when it takes no more audio.
const LAST_WORDS: Duration = Duration::from_secs(1);

pub enum Ended {
    Done,
    Broke,
    /// When all of the recording was taken from Dobby, so there is nothing for another process.
    BrokeAtTheEnd,
    /// The computer has no memory for it.
    Full,
}

/// One run of the program. Dropping it ends the program.
pub struct Process {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// Without its end yet.
    line: Vec<u8>,
    /// The first sample that this process gets.
    first: u64,
}

impl Process {
    pub async fn start(settings: &Settings) -> Result<Self> {
        let failed = |error| Error::new(ErrorKind::NotConfigured, CONTEXT).caused_by(error);
        let mut child = Command::new(&settings.program)
            // It needs none of Dobby's secrets.
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Error::new(ErrorKind::Internal, CONTEXT));
        };
        let output = BufReader::new(output);
        let mut process = Self { child, input, output, line: vec![], first: 0 };
        let start = Start::new(settings.model.to_string_lossy());
        let ready = timeout(settings.limits.start, process.ready(&start)).await;
        let has_landlock = ready.map_err(|_| Error::new(ErrorKind::Timeout, CONTEXT))??;
        if settings.has_landlock.set(has_landlock).is_ok() && !has_landlock {
            tracing::warn!(
                "this kernel has no Landlock: ./dobby doctor speech says what that means"
            );
        }
        Ok(process)
    }

    pub fn from(self, first: u64) -> Self {
        Self { first, ..self }
    }

    /// Returns whether the kernel has Landlock.
    async fn ready(&mut self, start: &Start) -> Result<bool> {
        let broke = || Error::new(ErrorKind::Unavailable, CONTEXT);
        let line = serde_json::to_string(start).map_err(|_| broke())? + "\n";
        // If it ended already, its last words say why.
        let _ = self.input.write_all(line.as_bytes()).await;
        loop {
            match events(&mut self.output, &mut self.line)
                .await
                .ok_or_else(broke)?
                .into_iter()
                .next()
            {
                None => {}
                Some(Event::Ready { has_landlock }) => return Ok(has_landlock),
                Some(Event::Failed { reason }) => {
                    tracing::warn!(?reason, "speech to text didn't start");
                    return Err(refusal(reason));
                }
                Some(_) => return Err(broke()),
            }
        }
    }

    /// Gives it the audio until the recording ends, and collects the text. `taken` counts the samples
    /// taken from the recording.
    pub async fn feed(
        &mut self,
        limits: &Limits,
        incoming: &mut mpsc::Receiver<Audio>,
        taken: &mut u64,
        text: &Mutex<Text>,
    ) -> Ended {
        let mut still_here = interval_at(Instant::now() + limits.still_here, limits.still_here);
        still_here.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // What is being written, and how much of it went out.
        let mut writing: Option<(Audio, usize)> = None;
        // Counted as the process does it, from its own start.
        let (mut looked_at_ms, mut is_over, mut last_sign) = (0, false, Instant::now());
        loop {
            let broke = if is_over { Ended::BrokeAtTheEnd } else { Ended::Broke };
            let has_work = is_over || looked_at_ms < (*taken - self.first) / SAMPLES_IN_MS;
            // Each of these can be dropped halfway without losing anything.
            tokio::select! {
                audio = incoming.recv(), if writing.is_none() && !is_over => {
                    if !has_work {
                        last_sign = Instant::now();
                    }
                    let audio = audio.unwrap_or_default();
                    is_over = audio.is_empty();
                    *taken += audio.len() as u64 / 2;
                    let Ok(header) = frame_header(&audio) else { return broke };
                    let mut frame = Zeroizing::new(Vec::with_capacity(header.len() + audio.len()));
                    frame.extend_from_slice(&header);
                    frame.extend_from_slice(&audio);
                    writing = Some((frame, 0));
                }
                written = write_some(&mut self.input, &mut writing), if writing.is_some() => {
                    if !written {
                        return self.last_words(*taken, is_over, text).await.unwrap_or(broke);
                    }
                }
                _ = still_here.tick(), if writing.is_none() && !is_over => {
                    writing = Some((Zeroizing::new(STILL_HERE.to_le_bytes().to_vec()), 0));
                }
                said = events(&mut self.output, &mut self.line) => {
                    last_sign = Instant::now();
                    let Some(events) = said else { return broke };
                    match self.note(events, *taken, is_over, text) {
                        Ok(ms) => looked_at_ms = ms.unwrap_or(looked_at_ms),
                        Err(ended) => return ended,
                    }
                }
                () = sleep_until(last_sign + limits.silent), if has_work => return broke,
            }
        }
    }

    /// Keeps what it said. Returns how far it looked at the audio, if it said so.
    fn note(
        &self,
        events: Vec<Event>,
        taken: u64,
        is_over: bool,
        text: &Mutex<Text>,
    ) -> Result<Option<u64>, Ended> {
        let broke = || if is_over { Ended::BrokeAtTheEnd } else { Ended::Broke };
        let first = self.first / SAMPLES_IN_MS;
        let mut text = lock(text);
        // It can't know anything about later, nor change its mind about earlier.
        let taken = taken / SAMPLES_IN_MS;
        let place = |ms: u64| first.saturating_add(ms).min(taken);
        let mut looked_at = None;
        for event in events {
            let done = text.done;
            let passage = match event {
                Event::Segment(mut segment) => {
                    segment.start_ms = place(segment.start_ms).max(done);
                    segment.end_ms = place(segment.end_ms).max(segment.start_ms);
                    Passage::Speech(segment)
                }
                Event::Lost { start_ms, end_ms } => {
                    tracing::warn!("a piece of speech could not become text");
                    let start_ms = place(start_ms).max(done);
                    Passage::Gap { start_ms, end_ms: place(end_ms).max(start_ms) }
                }
                Event::Progress { done_ms, heard_ms } => {
                    text.done = place(done_ms).max(done);
                    looked_at = Some(heard_ms);
                    continue;
                }
                Event::Done if is_over => {
                    text.done = taken;
                    return Err(Ended::Done);
                }
                Event::Failed { reason } => {
                    tracing::warn!(?reason, "speech to text gave up");
                    let is_full = reason == FailureReason::MemoryFull;
                    return Err(if is_full { Ended::Full } else { broke() });
                }
                Event::Done | Event::Ready { .. } => return Err(broke()),
            };
            if !text.add(passage) {
                return Err(broke());
            }
        }
        Ok(looked_at)
    }

    /// It takes no more audio, and may have said why, or finished some text before.
    async fn last_words(&mut self, taken: u64, is_over: bool, text: &Mutex<Text>) -> Option<Ended> {
        let until = Instant::now() + LAST_WORDS;
        while let Ok(Some(events)) =
            timeout_at(until, events(&mut self.output, &mut self.line)).await
        {
            if let Err(ended) = self.note(events, taken, is_over, text) {
                return Some(ended);
            }
        }
        None
    }

    /// Ends it at once, and waits a moment until its memory is free again.
    pub async fn end(&mut self) {
        match timeout(LAST_MOMENT, self.child.kill()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(kind = ?error.kind(), "speech to text could not be ended");
            }
            Err(_) => tracing::warn!("speech to text is told to end, and still there"),
        }
    }
}

/// What the program said, as soon as it says something. `None` when it ended or talks nonsense. Nothing is
/// lost if this is dropped before it returns. `line` keeps what has no end yet.
async fn events(output: &mut BufReader<ChildStdout>, line: &mut Vec<u8>) -> Option<Vec<Event>> {
    let new = output.fill_buf().await.ok().filter(|new| !new.is_empty())?;
    let length = new.len();
    line.extend_from_slice(new);
    output.consume(length);
    let mut events = vec![];
    if let Some(end) = line.iter().rposition(|byte| *byte == b'\n') {
        let rest = line.split_off(end + 1);
        for line in std::mem::replace(line, rest).split(|byte| *byte == b'\n') {
            if !line.is_empty() {
                events.push(serde_json::from_slice(line).ok()?);
            }
        }
    }
    (line.len() <= MAX_LINE).then_some(events)
}

/// Writes a part of it, and forgets it when all of it is out. False if the program takes no more.
async fn write_some(input: &mut ChildStdin, writing: &mut Option<(Audio, usize)>) -> bool {
    let Some((frame, out)) = writing else { return true };
    match input.write(&frame[*out..]).await {
        Ok(0) | Err(_) => return false,
        Ok(more) => *out += more,
    }
    if *out == frame.len() {
        *writing = None;
    }
    true
}

fn refusal(reason: FailureReason) -> Error {
    match reason {
        FailureReason::NotBuilt => Error::not_built(CONTEXT),
        FailureReason::ModelMissing => Error::new(ErrorKind::NotConfigured, CONTEXT).told(
            "Dobby can't record yet: its speech model isn't installed. Whoever looks after Dobby's \
             computer can add it: ./dobby setup speech, then ./dobby restart.",
        ),
        FailureReason::MemoryNotLocked => Error::new(ErrorKind::NotConfigured, CONTEXT).told(
            "Dobby can't record yet: this computer doesn't let it keep the audio off the disk. Whoever \
             looks after Dobby's computer can try ./dobby restart.",
        ),
        FailureReason::NotClosedOff => Error::new(ErrorKind::NotConfigured, CONTEXT).told(
            "Dobby can't record here: this computer doesn't let it close the speech program off from \
             everything else. Ask an admin.",
        ),
        FailureReason::MemoryFull => Error::new(ErrorKind::Unavailable, CONTEXT)
            .told("Dobby can't record now: this computer is short of memory. Try again later."),
        FailureReason::BadInput | FailureReason::Internal => {
            Error::new(ErrorKind::Internal, CONTEXT)
        }
    }
}
