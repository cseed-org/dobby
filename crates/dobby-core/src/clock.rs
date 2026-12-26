use jiff::Timestamp;

/// The time now. The real clock is in `dobby-app`; tests use `FakeClock`.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}
