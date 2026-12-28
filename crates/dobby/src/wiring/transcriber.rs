use crate::{config::Config, speech};
use dobby_app::meetings::transcriber::{Limits, ProcessTranscriber};
use dobby_core::{Error, ErrorKind, Result, ports::transcriber::Transcriber};
use std::sync::Arc;

/// Starts nothing yet: without the model, starting a recording says so.
pub fn connect(config: &Config) -> Result<Arc<dyn Transcriber>> {
    let dobby = std::env::current_exe().map_err(|error| {
        Error::new(ErrorKind::Internal, "finding dobby-transcribe").caused_by(error)
    })?;
    let program = dobby.with_file_name("dobby-transcribe");
    let model = speech::folder(&config.data_dir);
    Ok(Arc::new(ProcessTranscriber::new(program, model, Limits::default())))
}
