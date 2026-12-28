//! How Dobby and the separate `dobby-transcribe` process talk.
//!
//! On stdin: one line of JSON, a [`Start`], then audio frames. A frame is its length in bytes
//! (`u32`, little-endian) and that many bytes of 16 kHz mono signed 16-bit little-endian samples. A
//! frame of length 0 ends the recording, and [`STILL_HERE`] in place of a length only says that Dobby
//! lives: without a frame for [`MAX_QUIET`] the process ends. On stdout: one [`Event`] per line, ending
//! with `done` or `failed`. Text goes nowhere else, and stderr is closed.

use crate::{Error, ErrorKind, Result, Sensitive};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const PROTOCOL_VERSION: u32 = 3;
pub const SAMPLE_RATE: u32 = 16_000;
/// 30 seconds, the longest piece the speech model takes.
pub const MAX_FRAME_BYTES: usize = 30 * SAMPLE_RATE as usize * 2;
pub const STILL_HERE: u32 = u32::MAX;
pub const MAX_QUIET: Duration = Duration::from_mins(5);
/// The process has to be allowed to keep this many bytes off the disk. It never uses as many.
pub const MOST_MEMORY: u64 = 3 * 1024 * 1024 * 1024;
/// The files in the folder of the model. All but the last are Parakeet's.
pub const MODEL_FILES: [&str; 6] = [
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
    "encoder.int8.weights",
    "silero_vad.onnx",
];
/// The text is late when it lacks more than this much of what was heard. At worst it lacks 65 seconds while all is
/// well: 30 of a piece of speech, 30 that a Raspberry Pi writes it down, and 5 that arrive together.
const LATE_MS: u64 = 70 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub version: u32,
    /// The folder with [`MODEL_FILES`].
    pub model: String,
}

impl Start {
    pub fn new(model: impl Into<String>) -> Self {
        Self { version: PROTOCOL_VERSION, model: model.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The model is loaded; audio may follow.
    Ready {
        /// Whether this kernel could keep the process to the files of the model while it loaded.
        #[serde(default)]
        has_landlock: bool,
    },
    Segment(Segment),
    /// Something was said, and could not become text.
    Lost {
        start_ms: u64,
        end_ms: u64,
    },
    /// Comes at least once for each frame of audio. All that was said before `done_ms` has been sent,
    /// and all audio before `heard_ms` has been looked at.
    Progress {
        done_ms: u64,
        heard_ms: u64,
    },
    Done,
    Failed {
        reason: FailureReason,
    },
}

/// Something said, with its place in the recording.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(with = "exposed")]
    pub text: Sensitive,
}

/// A part of the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Passage {
    Speech(Segment),
    /// Nobody knows what was said here: it was not recorded, or its audio was lost.
    Gap {
        start_ms: u64,
        end_ms: u64,
    },
}

impl Passage {
    pub fn start_ms(&self) -> u64 {
        match self {
            Self::Speech(segment) => segment.start_ms,
            Self::Gap { start_ms, .. } => *start_ms,
        }
    }
}

/// How far the text of a recording is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// What is new since the last time, in order.
    pub passages: Vec<Passage>,
    /// Everything before this moment is text.
    pub done_ms: u64,
    pub heard_ms: u64,
}

impl Progress {
    /// Whether the text is later than it is when all is well: the process hangs, or can't keep up. Nothing is lost
    /// yet.
    pub fn is_behind(&self) -> bool {
        self.heard_ms.saturating_sub(self.done_ms) > LATE_MS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    NotBuilt,
    BadInput,
    ModelMissing,
    /// The system doesn't let the process keep its memory off the disk.
    MemoryNotLocked,
    /// The system doesn't let the process give up files, the network and other processes.
    NotClosedOff,
    /// The process used more memory than it may, or the computer has none left.
    MemoryFull,
    Internal,
}

/// The four length bytes to write before `audio`.
pub fn frame_header(audio: &[u8]) -> Result<[u8; 4]> {
    let length = u32::try_from(audio.len()).map_err(|_| bad_frame())?;
    let header = length.to_le_bytes();
    frame_length(header).map(|_| header)
}

/// The length a header announces: a whole number of samples, within the limit.
pub fn frame_length(header: [u8; 4]) -> Result<usize> {
    let length = u32::from_le_bytes(header) as usize;
    if length > MAX_FRAME_BYTES || !length.is_multiple_of(2) {
        Err(bad_frame())
    } else {
        Ok(length)
    }
}

fn bad_frame() -> Error {
    Error::new(ErrorKind::InvalidInput, "reading an audio frame")
}

/// The pipe is the one place where the text is written out.
mod exposed {
    use crate::Sensitive;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(text: &Sensitive, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(text.expose())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Sensitive, D::Error> {
        String::deserialize(deserializer).map(Sensitive::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_one_line_each_and_debug_hides_the_text() {
        let event = Event::Segment(Segment { start_ms: 0, end_ms: 900, text: "two\nlines".into() });
        let line = serde_json::to_string(&event).unwrap();
        assert_eq!(line, r#"{"event":"segment","start_ms":0,"end_ms":900,"text":"two\nlines"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
        assert!(!format!("{event:?}").contains("lines"));
        let progress = serde_json::to_string(&Event::Progress { done_ms: 5, heard_ms: 6 }).unwrap();
        assert_eq!(progress, r#"{"event":"progress","done_ms":5,"heard_ms":6}"#);
        let failed = Event::Failed { reason: FailureReason::NotBuilt };
        assert_eq!(
            serde_json::to_string(&failed).unwrap(),
            r#"{"event":"failed","reason":"not_built"}"#
        );
    }

    #[test]
    fn frames_have_a_limit_and_whole_samples() {
        assert_eq!(frame_length(frame_header(&[0; 4]).unwrap()).unwrap(), 4);
        assert_eq!(frame_length([0; 4]).unwrap(), 0);
        assert!(frame_header(&[0; 3]).is_err());
        assert!(frame_length(STILL_HERE.to_le_bytes()).is_err());
    }

    #[test]
    fn the_text_is_behind_when_it_lacks_more_than_a_minute() {
        let at = |done_ms, heard_ms| Progress { done_ms, heard_ms, ..Progress::default() };
        assert!(!at(0, 65_000).is_behind(), "a long piece on a slow computer");
        assert!(!at(0, LATE_MS).is_behind());
        assert!(at(0, LATE_MS + 1).is_behind());
        assert!(!at(5, 0).is_behind());
    }
}
