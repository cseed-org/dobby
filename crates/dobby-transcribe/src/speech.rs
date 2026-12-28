//! The real model: Silero finds the speech, Parakeet writes it down, both through sherpa-onnx.

use crate::engine::{Engine, WINDOW};
use dobby_core::transcription::{FailureReason, MODEL_FILES, SAMPLE_RATE};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig, SileroVadModelConfig,
    VadModelConfig, VoiceActivityDetector,
};
use std::{fs::File, path::Path};

const RATE: i32 = SAMPLE_RATE as i32;
/// Two cores of a Raspberry Pi stay free for everything else. A minute of speech takes 9 seconds there, and
/// a third thread saves only one of them.
const THREADS: i32 = 2;
/// Seconds that the detector holds. It is emptied before that, in [`MOST_WINDOWS`].
const ROOM: f32 = 60.0;
/// The detector keeps a copy of what people say until they pause, and some never do.
const MOST_WINDOWS: usize = 40 * SAMPLE_RATE as usize / WINDOW;
/// After it was emptied, it needs a moment to notice speech again.
const MOMENT: usize = SAMPLE_RATE as usize / WINDOW;

pub struct Parakeet {
    detector: VoiceActivityDetector,
    writer: OfflineRecognizer,
    /// For how many windows somebody has been speaking since it was emptied.
    windows: usize,
    /// For how many more windows it counts as speech, whatever the detector says.
    grace: usize,
}

impl Parakeet {
    pub fn load(folder: &str) -> Result<Self, FailureReason> {
        let folder = Path::new(folder);
        // The library ends the process without a word when it can't read a file. The archive of the model
        // gives one of them to its owner only.
        if !MODEL_FILES.iter().all(|file| File::open(folder.join(file)).is_ok()) {
            return Err(FailureReason::ModelMissing);
        }
        // Parakeet finds its weights itself, beside the encoder.
        let [encoder, decoder, joiner, tokens, _, silero] =
            MODEL_FILES.map(|file| folder.join(file).to_str().map(str::to_owned));

        let mut config = OfflineRecognizerConfig::default();
        config.model_config.transducer = OfflineTransducerModelConfig { encoder, decoder, joiner };
        config.model_config.tokens = tokens;
        config.model_config.model_type = Some("nemo_transducer".into());
        config.model_config.num_threads = THREADS;
        config.decoding_method = Some("greedy_search".into());
        let writer = OfflineRecognizer::create(&config).ok_or(FailureReason::ModelMissing)?;

        let silero_vad = SileroVadModelConfig {
            model: silero,
            threshold: 0.5,
            min_silence_duration: 0.5,
            min_speech_duration: 0.25,
            window_size: WINDOW as i32,
            // Has no effect while people talk on: `Pieces` cuts instead.
            max_speech_duration: 60.0,
        };
        let config =
            VadModelConfig { silero_vad, sample_rate: RATE, num_threads: 1, ..Default::default() };
        let detector =
            VoiceActivityDetector::create(&config, ROOM).ok_or(FailureReason::ModelMissing)?;
        Ok(Self { detector, writer, windows: 0, grace: 0 })
    }
}

impl Engine for Parakeet {
    fn is_speech(&mut self, window: &[f32]) -> bool {
        self.detector.accept_waveform(window);
        // Its own pieces are not needed.
        self.detector.clear();
        let is_speech = self.detector.detected();
        self.windows = if is_speech { self.windows + 1 } else { 0 };
        if self.windows == MOST_WINDOWS {
            self.detector.reset();
            (self.windows, self.grace) = (0, MOMENT);
        }
        self.grace = self.grace.saturating_sub(1);
        is_speech || self.grace > 0
    }

    fn write(&mut self, samples: &[f32]) -> Option<String> {
        let stream = self.writer.create_stream();
        stream.accept_waveform(RATE, samples);
        self.writer.decode(&stream);
        // There is none when the library's own answer can't be read.
        stream.get_result().map(|result| result.text)
    }
}
