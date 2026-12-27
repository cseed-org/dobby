use crate::{Result, transcription::Segment};
use async_trait::async_trait;

/// Speech to text, in a process of its own (see [`crate::transcription`]).
#[async_trait]
pub trait Transcriber: Send + Sync {
    /// Starts the process and waits until its model is loaded.
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>>;
}

/// One recording. Dropping it ends the process and forgets the audio.
#[async_trait]
pub trait TranscriptionSession: Send {
    /// The next audio: 16 kHz mono signed 16-bit samples, at most 30 seconds.
    async fn push(&mut self, samples: &[i16]) -> Result<()>;

    /// Ends the recording and returns everything said, in order.
    async fn finish(self: Box<Self>) -> Result<Vec<Segment>>;
}
