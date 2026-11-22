use std::time::{Duration, Instant};

/// Period for HAL's repeated warnings (in seconds)
pub const WARN_EVERY: Duration = Duration::from_secs(10);

/// True at most once per period
pub struct Every {
    period: Duration,
    last: Option<Instant>,
}

impl Every {
    /// Due at once, then once per `period`
    pub const fn new(period: Duration) -> Self {
        Self { period, last: None }
    }

    /// Has the period passed since it was last due? If yes, starts the next one
    pub fn due(&mut self) -> bool {
        if self.last.is_some_and(|at| at.elapsed() < self.period) {
            return false;
        }
        self.last = Some(Instant::now());
        true
    }
}
