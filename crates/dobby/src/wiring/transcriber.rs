use crate::{
    config::Config,
    doctor::swap::{self, Swap},
    speech,
};
use async_trait::async_trait;
use dobby_app::meetings::transcriber::{Limits, ProcessTranscriber};
use dobby_core::{
    Error, ErrorKind, Result,
    ports::transcriber::{Transcriber, TranscriptionSession},
};
use std::{path::Path, sync::Arc};

pub fn connect(config: &Config) -> Result<Arc<dyn Transcriber>> {
    let look = || swap::look(Path::new("/proc"), Path::new("/sys"));
    Ok(Arc::new(OffTheDisk { transcriber: process(config)?, look }))
}

/// The program is in the image beside Dobby. Without the model's files it says so.
pub fn process(config: &Config) -> Result<ProcessTranscriber> {
    let dobby = std::env::current_exe().map_err(|error| {
        Error::new(ErrorKind::Internal, "finding dobby-transcribe").caused_by(error)
    })?;
    let program = dobby.with_file_name("dobby-transcribe");
    let model = speech::folder(&config.data_dir);
    Ok(ProcessTranscriber::new(program, model, Limits::default()))
}

/// The process keeps its own memory off the disk. Dobby's holds the sound for a moment too, and isn't locked,
/// so nothing is recorded on a machine that moves memory to a disk.
struct OffTheDisk<T> {
    transcriber: T,
    look: fn() -> Swap,
}

#[async_trait]
impl<T: Transcriber> Transcriber for OffTheDisk<T> {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        // First, so that whoever has no speech model hears about that. It has no sound yet.
        let session = self.transcriber.start().await?;
        if (self.look)().problem().is_none() {
            return Ok(session);
        }
        Err(Error::new(ErrorKind::NotConfigured, "keeping a recording off the disk").told(
            "Dobby can't record yet: this computer may move memory to its disk, where a part of a \
             recording could stay. Whoever looks after Dobby's computer finds the fix with \
             ./dobby doctor swap.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_testkit::fakes::FakeTranscriber;

    #[tokio::test]
    async fn nothing_is_recorded_when_memory_can_end_up_on_a_disk() {
        let start = async |look: fn() -> Swap| {
            let transcriber = FakeTranscriber::default();
            OffTheDisk { transcriber, look }.start().await.map(|_| ())
        };
        start(|| Swap::Off).await.unwrap();
        start(|| Swap::InMemory).await.unwrap();
        for look in [|| Swap::OnDisk, || Swap::Unknown] {
            let error = start(look).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::NotConfigured);
            assert!(error.user_text().contains("./dobby doctor swap"), "{}", error.user_text());
        }
    }

    #[tokio::test]
    async fn a_missing_model_is_named_first() {
        let transcriber = FakeTranscriber::default();
        transcriber.fail_next(ErrorKind::Conflict);
        let started = OffTheDisk { transcriber, look: || Swap::OnDisk }.start().await;
        assert_eq!(started.err().map(|error| error.kind()), Some(ErrorKind::Conflict));
    }
}
