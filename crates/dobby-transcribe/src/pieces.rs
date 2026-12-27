//! Cuts what is heard into pieces of speech that the model can take.

use crate::engine::WINDOW;
use dobby_core::transcription::SAMPLE_RATE;
use zeroize::{Zeroize, Zeroizing};

const RATE: usize = SAMPLE_RATE as usize;
/// The longest piece the speech model takes.
const LONGEST: usize = 30 * RATE;
/// When people talk without a pause, the cut is where it is quietest, within this much of the end.
const LOOKED_AT: usize = 5 * RATE;
/// A quiet moment between two words.
const FRAME: usize = RATE / 50;
/// The start of a word is heard before anybody can tell that it is speech.
const BEFORE: usize = RATE / 2;

/// Speech, overwritten when it is dropped.
pub struct Piece {
    /// Its first sample, counted from the start of the recording.
    pub start: u64,
    pub samples: Zeroizing<Vec<f32>>,
}

/// Holds the audio of the piece that is being spoken, or of the last moment.
pub struct Pieces {
    /// Never grows past its first size, which would leave copies behind.
    held: Zeroizing<Vec<f32>>,
    is_speech: bool,
    heard: u64,
}

impl Default for Pieces {
    fn default() -> Self {
        let held = Zeroizing::new(Vec::with_capacity(LONGEST + WINDOW));
        Self { held, is_speech: false, heard: 0 }
    }
}

impl Pieces {
    /// Everything before this sample was in a piece already, or was no speech.
    pub fn done(&self) -> u64 {
        self.heard - self.held.len() as u64
    }

    /// Takes the next samples, at most a window, and returns the piece that ends with them.
    pub fn add(&mut self, samples: &[f32], is_speech: bool) -> Option<Piece> {
        self.held.extend_from_slice(samples);
        self.heard += samples.len() as u64;
        let was_speech = std::mem::replace(&mut self.is_speech, is_speech);
        if was_speech && !is_speech {
            return self.take(self.held.len());
        }
        if !is_speech {
            self.forget(self.held.len().saturating_sub(BEFORE));
            None
        } else if self.held.len() >= LONGEST {
            self.take(self.quietest())
        } else {
            None
        }
    }

    /// The recording is over: what is still being said is the last piece.
    pub fn finish(&mut self) -> Option<Piece> {
        if std::mem::take(&mut self.is_speech) { self.take(self.held.len()) } else { None }
    }

    fn quietest(&self) -> usize {
        let from = LONGEST - LOOKED_AT;
        let loudness = |frame: &[f32]| frame.iter().map(|sample| sample * sample).sum::<f32>();
        let frames = self.held[from..LONGEST].chunks(FRAME).enumerate();
        let quietest = frames.min_by(|(_, a), (_, b)| loudness(a).total_cmp(&loudness(b)));
        // In the middle of that moment.
        from + quietest.map_or(0, |(index, _)| index * FRAME) + FRAME / 2
    }

    fn take(&mut self, length: usize) -> Option<Piece> {
        let start = self.done();
        let samples = Zeroizing::new(self.held[..length].to_vec());
        self.forget(length);
        Some(Piece { start, samples })
    }

    fn forget(&mut self, length: usize) {
        let left = self.held.len() - length;
        self.held.copy_within(length.., 0);
        self.held[left..].zeroize();
        self.held.truncate(left);
    }
}

#[cfg(test)]
mod tests;
