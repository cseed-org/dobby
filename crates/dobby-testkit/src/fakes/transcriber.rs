use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Result,
    ports::transcriber::{Transcriber, TranscriptionSession},
    transcription::{Passage, Progress, SAMPLE_RATE, Segment},
};
use std::sync::Arc;
use tokio::sync::Barrier;

#[derive(Clone, Default)]
pub struct FakeTranscriber(Arc<Shared<TranscriberState>>);
fake!(FakeTranscriber, TranscriberState);

#[derive(Default)]
pub struct TranscriberState {
    /// What the next finished recording says.
    pub segments: Vec<Segment>,
    pub samples_heard: usize,
    /// What is finished already while the recording goes on.
    pub finished: Vec<Segment>,
    /// The audio from here to there broke off, and the next answer says so.
    pub lost: Option<(u64, u64)>,
    /// How much of what was heard is no text yet.
    pub late_ms: u64,
    pub starts: usize,
    /// The next finish waits here twice: once it has begun, and before it answers.
    pub hold_next_finish: Option<Arc<Barrier>>,
    /// The same for the next start.
    pub hold_next_start: Option<Arc<Barrier>>,
    /// The same for the next audio.
    pub hold_next_push: Option<Arc<Barrier>>,
    /// Sessions that nobody finished or dropped: they still hold their audio.
    pub open: usize,
    /// The call that never answers: `start`, `push`, `heard` or `finish`.
    pub hangs: Option<&'static str>,
}

impl TranscriberState {
    fn passages(&mut self, said: Vec<Segment>) -> Vec<Passage> {
        let lost = self.lost.take().map(|(start_ms, end_ms)| Passage::Gap { start_ms, end_ms });
        let mut passages: Vec<_> = said.into_iter().map(Passage::Speech).chain(lost).collect();
        passages.sort_by_key(Passage::start_ms);
        passages
    }
}

impl FakeTranscriber {
    async fn may_hang(&self, call: &str) {
        if self.edit(|state| state.hangs == Some(call)) {
            std::future::pending::<()>().await;
        }
    }
}

#[async_trait]
impl Transcriber for FakeTranscriber {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        self.may_hang("start").await;
        let hold = self.edit(|state| state.hold_next_start.take());
        if let Some(hold) = hold {
            hold.wait().await;
            hold.wait().await;
        }
        self.0.call(|state| {
            state.starts += 1;
            state.open += 1;
            Ok(())
        })?;
        Ok(Box::new(FakeSession { fake: self.clone(), samples: 0 }))
    }
}

struct FakeSession {
    fake: FakeTranscriber,
    samples: u64,
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        self.fake.edit(|state| state.open -= 1);
    }
}

#[async_trait]
impl TranscriptionSession for FakeSession {
    async fn push(&mut self, samples: &[i16]) -> Result<()> {
        self.fake.may_hang("push").await;
        let hold = self.fake.edit(|state| state.hold_next_push.take());
        if let Some(hold) = hold {
            hold.wait().await;
            hold.wait().await;
        }
        self.fake.0.call(|state| {
            state.samples_heard += samples.len();
            Ok(())
        })?;
        self.samples += samples.len() as u64;
        Ok(())
    }

    async fn heard(&mut self) -> Result<Progress> {
        self.fake.may_hang("heard").await;
        let heard_ms = self.samples * 1000 / u64::from(SAMPLE_RATE);
        Ok(self.fake.edit(|state| {
            let said = std::mem::take(&mut state.finished);
            let done_ms = heard_ms.saturating_sub(state.late_ms);
            Progress { passages: state.passages(said), done_ms, heard_ms }
        }))
    }

    async fn finish(self: Box<Self>) -> Result<Vec<Passage>> {
        self.fake.may_hang("finish").await;
        let hold = self.fake.edit(|state| state.hold_next_finish.take());
        if let Some(hold) = hold {
            hold.wait().await;
            hold.wait().await;
        }
        self.fake.0.call(|state| {
            let said = std::mem::take(&mut state.segments);
            Ok(state.passages(said))
        })
    }
}
