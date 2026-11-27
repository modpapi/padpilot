//! Unattended mode: bring the engine, the display, the stream and the player up, and keep them up.
//!
//! The logic is pure stepping over a [`Host`] so it can be tested without a console: each
//! [`Unattended::step`] checks every invariant in order and fixes the first broken one.

use serde::Serialize;

/// The display could not be made because no virtual display driver is installed: a warning,
/// not a failure (the player uses a real monitor instead).
pub const VDD_NOT_INSTALLED: &str = "vdd_not_installed";

/// Seconds to wait after the 1st, 2nd, … failure in a row.
pub const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostError {
    pub code: String,
    pub message: String,
    /// The other side said when to try again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_s: Option<u64>,
}

impl HostError {
    pub fn new(code: &str, message: impl Into<String>) -> HostError {
        HostError { code: code.into(), message: message.into(), retry_s: None }
    }
}

impl From<crate::engine::EngineError> for HostError {
    fn from(e: crate::engine::EngineError) -> HostError {
        HostError { retry_s: e.retry_s(), message: e.message(), code: e.code }
    }
}

/// What unattended mode drives. The app implements it; tests fake it.
#[allow(async_fn_in_trait)]
pub trait Host {
    async fn engine_up(&self) -> bool;
    async fn start_engine(&self) -> Result<(), HostError>;
    async fn display_ok(&self) -> bool;
    async fn ensure_display(&self) -> Result<(), HostError>;
    /// The configured console is streaming.
    async fn session_playing(&self) -> Result<bool, HostError>;
    async fn start_session(&self) -> Result<(), HostError>;
    /// The player window shows the stream.
    async fn player_attached(&self) -> bool;
    async fn open_player(&self) -> Result<(), HostError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Off,
    EnsureEngine,
    EnsureDisplay,
    Starting,
    EnsurePlayer,
    Streaming,
    Backoff,
}

#[derive(Debug, Clone, Serialize)]
pub struct Unattended {
    pub enabled: bool,
    pub stage: Stage,
    /// Failures in a row.
    pub failures: u32,
    /// In backoff: when the next try is due (ms, the caller's clock).
    pub retry_at_ms: u64,
    /// Where it failed last.
    pub failed_at: Option<Stage>,
    pub last_error: Option<HostError>,
    /// Something degraded but not failing (no virtual display driver).
    pub warning: Option<String>,
}

impl Default for Unattended {
    fn default() -> Self {
        Unattended { enabled: false, stage: Stage::Off, failures: 0, retry_at_ms: 0, failed_at: None, last_error: None, warning: None }
    }
}

impl Unattended {
    pub fn set_enabled(&mut self, on: bool) {
        *self = Unattended { enabled: on, ..Default::default() };
    }

    fn fail(&mut self, at: Stage, e: HostError, now_ms: u64) -> Stage {
        let ladder = BACKOFF_S[(self.failures as usize).min(BACKOFF_S.len() - 1)];
        let wait_s = e.retry_s.unwrap_or(ladder).clamp(1, 120);
        self.failures += 1;
        self.retry_at_ms = now_ms + wait_s * 1000;
        self.failed_at = Some(at);
        self.last_error = Some(e);
        self.stage = Stage::Backoff;
        Stage::Backoff
    }

    /// One check-and-fix pass. Call it every couple of seconds.
    pub async fn step<H: Host>(&mut self, host: &H, now_ms: u64) -> Stage {
        if !self.enabled {
            self.stage = Stage::Off;
            return Stage::Off;
        }
        if self.stage == Stage::Backoff && now_ms < self.retry_at_ms {
            return Stage::Backoff;
        }

        self.stage = Stage::EnsureEngine;
        if !host.engine_up().await {
            if let Err(e) = host.start_engine().await {
                return self.fail(Stage::EnsureEngine, e, now_ms);
            }
        }

        self.stage = Stage::EnsureDisplay;
        let vdd_known_missing = self.warning.as_deref() == Some(VDD_NOT_INSTALLED);
        if !vdd_known_missing && !host.display_ok().await {
            match host.ensure_display().await {
                Ok(()) => {}
                Err(e) if e.code == VDD_NOT_INSTALLED => self.warning = Some(VDD_NOT_INSTALLED.into()),
                Err(e) => return self.fail(Stage::EnsureDisplay, e, now_ms),
            }
        }

        self.stage = Stage::Starting;
        match host.session_playing().await {
            Ok(true) => {}
            Ok(false) => {
                if let Err(e) = host.start_session().await {
                    return self.fail(Stage::Starting, e, now_ms);
                }
            }
            Err(e) => return self.fail(Stage::Starting, e, now_ms),
        }

        self.stage = Stage::EnsurePlayer;
        if !host.player_attached().await {
            if let Err(e) = host.open_player().await {
                return self.fail(Stage::EnsurePlayer, e, now_ms);
            }
        }

        self.stage = Stage::Streaming;
        self.failures = 0;
        self.last_error = None;
        self.failed_at = None;
        Stage::Streaming
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        engine: RefCell<bool>,
        engine_starts_ok: bool,
        display: RefCell<bool>,
        vdd_missing: bool,
        playing: RefCell<bool>,
        start_err: RefCell<Option<HostError>>,
        attached: RefCell<bool>,
        calls: RefCell<Vec<&'static str>>,
    }

    impl Host for Fake {
        async fn engine_up(&self) -> bool { *self.engine.borrow() }
        async fn start_engine(&self) -> Result<(), HostError> {
            self.calls.borrow_mut().push("start_engine");
            if self.engine_starts_ok { *self.engine.borrow_mut() = true; Ok(()) } else { Err(HostError::new("engine_missing", "no exe")) }
        }
        async fn display_ok(&self) -> bool { *self.display.borrow() }
        async fn ensure_display(&self) -> Result<(), HostError> {
            self.calls.borrow_mut().push("ensure_display");
            if self.vdd_missing { Err(HostError::new(VDD_NOT_INSTALLED, "no vdd")) } else { *self.display.borrow_mut() = true; Ok(()) }
        }
        async fn session_playing(&self) -> Result<bool, HostError> { Ok(*self.playing.borrow()) }
        async fn start_session(&self) -> Result<(), HostError> {
            self.calls.borrow_mut().push("start_session");
            if let Some(e) = self.start_err.borrow_mut().take() { return Err(e); }
            *self.playing.borrow_mut() = true;
            Ok(())
        }
        async fn player_attached(&self) -> bool { *self.attached.borrow() }
        async fn open_player(&self) -> Result<(), HostError> {
            self.calls.borrow_mut().push("open_player");
            *self.attached.borrow_mut() = true;
            Ok(())
        }
    }

    fn healthy() -> Fake { Fake { engine_starts_ok: true, ..Default::default() } }

    #[tokio::test]
    async fn off_does_nothing() {
        let f = healthy();
        let mut u = Unattended::default();
        assert_eq!(u.step(&f, 0).await, Stage::Off);
        assert!(f.calls.borrow().is_empty());
    }

    #[tokio::test]
    async fn walks_to_streaming() {
        let f = healthy();
        let mut u = Unattended::default();
        u.enabled = true;
        assert_eq!(u.step(&f, 0).await, Stage::Streaming);
        assert_eq!(*f.calls.borrow(), vec!["start_engine", "ensure_display", "start_session", "open_player"]);
        // Steady state: nothing more is called.
        assert_eq!(u.step(&f, 2000).await, Stage::Streaming);
        assert_eq!(f.calls.borrow().len(), 4);
    }

    #[tokio::test]
    async fn drops_back_on_session_end() {
        let f = healthy();
        let mut u = Unattended { enabled: true, ..Default::default() };
        u.step(&f, 0).await;
        *f.playing.borrow_mut() = false;
        assert_eq!(u.step(&f, 2000).await, Stage::Streaming);
        assert_eq!(f.calls.borrow().iter().filter(|c| **c == "start_session").count(), 2);
    }

    #[tokio::test]
    async fn backoff_grows_and_resets() {
        let f = Fake { engine_starts_ok: false, ..Default::default() };
        let mut u = Unattended { enabled: true, ..Default::default() };
        assert_eq!(u.step(&f, 0).await, Stage::Backoff);
        assert_eq!(u.retry_at_ms, 1_000);
        assert_eq!(u.last_error.as_ref().unwrap().code, "engine_missing");
        // Still waiting: no new attempt.
        assert_eq!(u.step(&f, 500).await, Stage::Backoff);
        assert_eq!(f.calls.borrow().len(), 1);
        u.step(&f, 1_000).await;
        assert_eq!(u.retry_at_ms, 1_000 + 2_000);
        u.step(&f, 3_000).await;
        assert_eq!(u.retry_at_ms, 3_000 + 5_000);
        // It works now: the ladder starts over.
        *f.engine.borrow_mut() = true;
        assert_eq!(u.step(&f, 8_000).await, Stage::Streaming);
        assert_eq!(u.failures, 0);
        assert!(u.last_error.is_none());
    }

    #[tokio::test]
    async fn backoff_caps_at_60s() {
        let f = Fake { engine_starts_ok: false, ..Default::default() };
        let mut u = Unattended { enabled: true, ..Default::default() };
        let mut now = 0;
        for _ in 0..10 { u.step(&f, now).await; now = u.retry_at_ms; }
        let before = u.retry_at_ms;
        u.step(&f, now).await;
        assert_eq!(u.retry_at_ms - before, 60_000);
    }

    #[tokio::test]
    async fn busy_uses_retry_s() {
        let f = healthy();
        *f.start_err.borrow_mut() = Some(HostError { code: "busy".into(), message: "slot held".into(), retry_s: Some(17) });
        let mut u = Unattended { enabled: true, ..Default::default() };
        assert_eq!(u.step(&f, 0).await, Stage::Backoff);
        assert_eq!(u.retry_at_ms, 17_000);
        assert_eq!(u.step(&f, 17_000).await, Stage::Streaming);
    }

    #[tokio::test]
    async fn missing_vdd_is_not_fatal() {
        let f = Fake { engine_starts_ok: true, vdd_missing: true, ..Default::default() };
        let mut u = Unattended { enabled: true, ..Default::default() };
        assert_eq!(u.step(&f, 0).await, Stage::Streaming);
        assert_eq!(u.warning.as_deref(), Some(VDD_NOT_INSTALLED));
        // It does not keep trying to make the display every tick.
        u.step(&f, 2_000).await;
        assert_eq!(f.calls.borrow().iter().filter(|c| **c == "ensure_display").count(), 1);
    }

    #[tokio::test]
    async fn disabling_resets() {
        let f = Fake { engine_starts_ok: false, ..Default::default() };
        let mut u = Unattended { enabled: true, ..Default::default() };
        u.step(&f, 0).await;
        u.set_enabled(false);
        assert_eq!(u.step(&f, 10).await, Stage::Off);
        assert_eq!(u.failures, 0);
    }
}

