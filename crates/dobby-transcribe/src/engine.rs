/// The speech model, and what hears whether somebody speaks.
pub trait Engine {
    /// Takes the next [`WINDOW`] samples, from -1 to 1, and says whether somebody is speaking. It may
    /// notice a little late that somebody began, and has to wait a moment before it says that they
    /// stopped.
    fn is_speech(&mut self, window: &[f32]) -> bool;

    /// The words in at most 30 seconds. Empty if there are none, and `None` if nobody can tell.
    fn write(&mut self, samples: &[f32]) -> Option<String>;
}

/// What Silero looks at in one go: 32 ms.
pub const WINDOW: usize = 512;
