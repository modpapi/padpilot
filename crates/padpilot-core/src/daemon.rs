//! `padpilot serve`: the agent API and unattended mode with no window at all. The picture is the
//! headless viewer's (ffmpeg), so it runs on a PC with no monitor, no GPU decoder and nobody
//! signed in to look at it — for agents.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::api::{self, ApiError, ApiState, AppCtl, PlayBodyPublic};
use crate::config::Config;
use crate::engine::{EnsureOutcome, Supervisor};
use crate::events::{now_ms, EventLog};
use crate::unattended::{Host, HostError, Stage, Unattended};

struct DaemonCtl {
    unattended: Arc<Mutex<Unattended>>,
}

impl AppCtl for DaemonCtl {
    fn status(&self) -> Value {
        json!({"app": "daemon", "headless_only": true, "unattended": *self.unattended.lock().unwrap(), "keep_awake": crate::platform::keep_awake_on()})
    }
    fn set_unattended(&self, on: bool) -> Result<Value, ApiError> {
        self.unattended.lock().unwrap().set_enabled(on);
        crate::platform::keep_awake(on);
        Ok(json!({"ok": true, "unattended": on}))
    }
    fn config_changed(&self, cfg: &Config) {
        let mut u = self.unattended.lock().unwrap();
        if u.enabled != cfg.unattended {
            u.set_enabled(cfg.unattended);
            crate::platform::keep_awake(cfg.unattended);
        }
    }
}

/// What unattended mode drives when there is no window: the headless viewer is the player.
pub struct HeadlessHost {
    pub api: ApiState,
}

/// The configured console is streaming (shared by the app and the daemon).
pub async fn session_playing(api: &ApiState) -> Result<bool, HostError> {
    let v = api.engine().session().await?;
    let want = api.cfg.read().unwrap().console.clone();
    match v.get("host").and_then(Value::as_str) {
        None => Ok(false),
        Some(h) if want.as_deref().map(|w| w == h).unwrap_or(true) => Ok(v.get("playing").and_then(Value::as_bool).unwrap_or(true)),
        Some(other) => Err(HostError { code: "busy_other".into(), message: format!("{other} is streaming"), retry_s: Some(30) }),
    }
}

/// Start the stream with the config's settings (headless or not as asked).
pub async fn start_session(api: &ApiState, headless: Option<bool>) -> Result<(), HostError> {
    let body = PlayBodyPublic { headless, ..Default::default() };
    api::play_with(api, body).await.map(|_| ()).map_err(|e| HostError {
        retry_s: e.extra.get("retry_s").or_else(|| e.extra.get("end").and_then(|x| x.get("retry_s"))).and_then(Value::as_u64),
        code: e.code,
        message: e.message,
    })
}

/// Start our own Remote Play engine in this process (when the config chooses it).
pub fn spawn_builtin_engine(cfg: &Config, events: &EventLog) {
    if !cfg.builtin() {
        return;
    }
    let engine = padpilot_rp::server::Engine::new(crate::config::data_dir().join("keys"));
    let port = cfg.builtin_port;
    events.push("builtin_engine", json!({"port": port}));
    tokio::spawn(async move {
        if let Err(e) = padpilot_rp::server::serve(engine, port).await {
            tracing::error!("built-in engine: {e:#}");
        }
    });
}

pub async fn start_engine(api: &ApiState) -> Result<(), HostError> {
    if api.cfg.read().unwrap().builtin() {
        // In this process: up as long as we are.
        return if api.engine().version().await.is_ok() { Ok(()) } else { Err(HostError::new("engine_down", "the built-in engine does not answer")) };
    }
    let exe = api.cfg.read().unwrap().engine_exe.clone();
    let out = Supervisor::ensure(&api.engine(), exe.as_deref()).await;
    api.events.push("engine_ensure", json!({"outcome": out}));
    match out {
        EnsureOutcome::AlreadyUp | EnsureOutcome::Started => Ok(()),
        EnsureOutcome::Missing => Err(HostError::new("engine_missing", "no PS5Upload engine to start (install PS5Upload or set engine_exe)")),
        EnsureOutcome::NoAnswer => Err(HostError::new("engine_no_answer", "the engine started but does not answer")),
    }
}

/// The headless viewer shows a recent picture.
pub fn headless_attached(api: &ApiState) -> bool {
    api::headless_of(api).map(|h| h.status().running && h.fresh(5000)).unwrap_or(false)
}

/// Start the headless viewer on the running session (waits a little before restarting a
/// viewer that started recently and has no picture yet).
pub async fn open_headless(api: &ApiState) -> Result<(), HostError> {
    if let Some(h) = api::headless_of(api) {
        let st = h.status();
        if st.running && st.frames == 0 && st.restarts < 3 {
            return Ok(());
        }
    }
    let v = api.engine().session().await?;
    let host = v.get("host").and_then(Value::as_str).ok_or_else(|| HostError::new("no_session", "nothing is streaming"))?;
    if let Some(h) = api::headless_of(api) {
        if !h.status().running || h.host().as_deref() != Some(host) {
            api::stop_headless(api);
        }
    }
    api::ensure_headless(api, host).map(|_| ()).map_err(|e| HostError::new(&e.code, e.message))
}

impl Host for HeadlessHost {
    async fn engine_up(&self) -> bool { self.api.engine().version().await.is_ok() }
    async fn start_engine(&self) -> Result<(), HostError> { start_engine(&self.api).await }
    async fn display_ok(&self) -> bool { true }
    async fn ensure_display(&self) -> Result<(), HostError> { Ok(()) }
    async fn session_playing(&self) -> Result<bool, HostError> { session_playing(&self.api).await }
    async fn start_session(&self) -> Result<(), HostError> { start_session(&self.api, Some(true)).await }
    async fn player_attached(&self) -> bool { headless_attached(&self.api) }
    async fn open_player(&self) -> Result<(), HostError> { open_headless(&self.api).await }
}

/// Step unattended mode every 2 s for ever, logging stage changes.
pub async fn unattended_loop<H: Host>(host: H, state: Arc<Mutex<Unattended>>, events: Arc<EventLog>) {
    let mut last = Stage::Off;
    loop {
        let mut u = state.lock().unwrap().clone();
        let stage = u.step(&host, now_ms()).await;
        {
            let mut g = state.lock().unwrap();
            if g.enabled == u.enabled {
                *g = u.clone();
            }
        }
        if stage != last {
            events.push("unattended_stage", json!({"stage": stage, "error": u.last_error, "warning": u.warning}));
            last = stage;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Run the API (and unattended mode when asked) until the process ends.
pub async fn run(cfg_path: PathBuf, events_path: PathBuf, unattended: bool) -> anyhow::Result<()> {
    let mut cfg = Config::load_or_default(&cfg_path)?;
    if unattended {
        cfg.unattended = true;
    }
    // Headless only, in this process (the saved setting is the app's).
    cfg.headless = true;
    let port = cfg.api_port;
    let events = Arc::new(EventLog::new(Some(events_path), 1000));
    let mut u = Unattended::default();
    u.set_enabled(cfg.unattended);
    if cfg.unattended {
        crate::platform::keep_awake(true);
    }
    let state = Arc::new(Mutex::new(u));
    let api_state = ApiState::with_shared(Arc::new(RwLock::new(cfg)), Some(cfg_path), events.clone(), Arc::new(DaemonCtl { unattended: state.clone() }));
    events.push("daemon_started", json!({"port": port, "unattended": unattended}));
    spawn_builtin_engine(&api_state.cfg.read().unwrap().clone(), &events);
    tokio::spawn(unattended_loop(HeadlessHost { api: api_state.clone() }, state, events.clone()));
    eprintln!("padpilot serve: agent API on http://127.0.0.1:{port} (headless; token in {})", crate::config::config_path().display());
    api::serve(api_state, port).await
}
