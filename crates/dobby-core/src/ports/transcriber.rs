use crate::{
    Result,
    transcription::{Passage, Progress},
};
use async_trait::async_trait;

/// Speech to text, in a process of its own (see [`crate::transcription`]).
#[async_trait]
pub trait Transcriber: Send + Sync {
    /// Starts the process and waits until its model is loaded. `Conflict` while there is another
    /// recording, `NotConfigured` if this installation can't do it. What broke off for good is refused for a
    /// while, quickly, so callers may ask again and again.
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>>;
}

/// One recording. Times count the audio that it got, so the caller knows where something was left out. Dropping it ends the process and forgets the audio. Nothing here waits forever: a process
/// that is stuck is ended.
#[async_trait]
pub trait TranscriptionSession: Send {
    /// The next audio: 16 kHz mono signed 16-bit samples, at most 30 seconds. After an error it
    /// was not taken, no more will be, and `heard` has what was finished.
    async fn push(&mut self, samples: &[i16]) -> Result<()>;

    /// What is finished and new since the last time. Does not wait. If the process breaks off, what it
    /// had not turned into text yet becomes a gap, and a new process goes on. An error means that none
    /// does any more, and that everything finished was given before.
    async fn heard(&mut self) -> Result<Progress>;

    /// Ends the recording and returns what `heard` has not given yet. Takes as long as the text is
    /// behind, and has a gap for what could not become text.
    async fn finish(self: Box<Self>) -> Result<Vec<Passage>>;
}
