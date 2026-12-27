//! How Dobby and the separate `dobby-transcribe` process talk.
//!
//! On stdin: one line of JSON, a [`Start`], then audio frames. A frame is its length in bytes
//! (`u32`, little-endian) and that many bytes of 16 kHz mono signed 16-bit little-endian samples. A
//! frame of length 0 ends the recording. On stdout: one [`Event`] per line, ending with `done` or
//! `failed`. Transcript text goes nowhere else: stderr holds only fixed messages.

use crate::{Error, ErrorKind, Result, Sensitive};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const SAMPLE_RATE: u32 = 16_000;
/// 30 seconds, the longest piece the speech model takes.
pub const MAX_FRAME_BYTES: usize = 30 * SAMPLE_RATE as usize * 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub version: u32,
}

impl Default for Start {
    fn default() -> Self {
        Self { version: PROTOCOL_VERSION }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The model is loaded; audio may follow.
    Ready,
    Segment(Segment),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    NotBuilt,
    BadInput,
    ModelMissing,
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
        assert!(frame_length(u32::MAX.to_le_bytes()).is_err());
    }
}
