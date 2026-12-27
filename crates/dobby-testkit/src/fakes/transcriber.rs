use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Result,
    ports::transcriber::{Transcriber, TranscriptionSession},
    transcription::{Passage, Progress, SAMPLE_RATE},
};
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct FakeTranscriber(Arc<Shared<TranscriberState>>);
fake!(FakeTranscriber, TranscriberState);

#[derive(Default)]
pub struct TranscriberState {
    /// What `heard` or the end of the recording says next.
    pub passages: Vec<Passage>,
    pub samples_heard: usize,
    /// How much of what was heard is not text yet.
    pub late_ms: u64,
}

#[async_trait]
impl Transcriber for FakeTranscriber {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        let session = FakeSession { fake: self.clone(), heard_ms: 0 };
        self.0.call(|_| Ok(Box::new(session) as Box<dyn TranscriptionSession>))
    }
}

struct FakeSession {
    fake: FakeTranscriber,
    heard_ms: u64,
}

#[async_trait]
impl TranscriptionSession for FakeSession {
    async fn push(&mut self, samples: &[i16]) -> Result<()> {
        self.fake.0.call(|state| {
            state.samples_heard += samples.len();
            Ok(())
        })?;
        self.heard_ms += samples.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        Ok(())
    }

    async fn gap(&mut self, length_ms: u64) -> Result<()> {
        let start_ms = self.heard_ms;
        self.heard_ms += length_ms;
        let gap = Passage::Gap { start_ms, end_ms: self.heard_ms };
        self.fake.0.call(|state| {
            state.passages.push(gap);
            Ok(())
        })
    }

    async fn heard(&mut self) -> Result<Progress> {
        let heard_ms = self.heard_ms;
        self.fake.0.call(|state| {
            Ok(Progress {
                passages: std::mem::take(&mut state.passages),
                done_ms: heard_ms.saturating_sub(state.late_ms),
                heard_ms,
            })
        })
    }

    async fn finish(self: Box<Self>) -> Result<Vec<Passage>> {
        self.fake.0.call(|state| Ok(std::mem::take(&mut state.passages)))
    }
}
