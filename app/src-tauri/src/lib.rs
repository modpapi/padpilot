//! The desktop app: player window, controllers, virtual display, unattended loop, agent API.

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use padpilot_core::api::{self, ApiError, ApiState, AppCtl};
use padpilot_core::daemon;
use padpilot_core::config::{config_path, events_path, Config, DisplayPref};
use padpilot_core::engine::Engine;
use padpilot_core::events::{now_ms, EventLog};
use padpilot_core::pad::{PadInfo, PadState};
use padpilot_core::platform::{self, DisplayInfo, Vdd};
use padpilot_core::unattended::{Host, HostError, Stage, Unattended, VDD_NOT_INSTALLED};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

const PLAYER: &str = "player";
const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";

#[derive(Default, Clone)]
struct PlayerState {
    attached: bool,
    last_beat_ms: u64,
    stats: Value,
}

struct Shared {
    app: AppHandle,
    api: ApiState,
    unattended: Mutex<Unattended>,
    player: Mutex<PlayerState>,
    vdd: Mutex<Option<Vdd>>,
    pads: Mutex<Vec<PadInfo>>,
    /// The controllers' merged state now, and how many states went to the player.
    pad_now: Mutex<(PadState, u64)>,
}

impl Shared {
    fn cfg(&self) -> Config { self.api.cfg.read().unwrap().clone() }
    fn engine(&self) -> Engine { self.api.engine() }

    fn save_cfg(&self, f: impl FnOnce(&mut Config)) -> Result<Config, ApiError> {
        let mut c = self.cfg();
        f(&mut c);
        c.save(&config_path()).map_err(|e| ApiError::new(500, "save_failed", e.to_string()))?;
        *self.api.cfg.write().unwrap() = c.clone();
        Ok(c)
    }

    fn player_attached(&self) -> bool {
        let p = self.player.lock().unwrap();
        p.attached && now_ms().saturating_sub(p.last_beat_ms) < 5_000
    }

    /// The display the player goes on.
    fn target_display(&self) -> Option<DisplayInfo> {
        let ds = platform::list_displays();
        platform::pick_display(&ds, &self.cfg().display).cloned()
    }

    fn place_player(&self, w: &tauri::WebviewWindow) {
        let c = self.cfg();
        if let Some(d) = self.target_display() {
            let _ = w.set_fullscreen(false);
            let _ = w.set_position(PhysicalPosition::new(d.x + 40, d.y + 40));
            let _ = w.set_size(PhysicalSize::new((d.width - 80).max(640), (d.height - 80).max(360)));
        }
        let _ = w.set_fullscreen(c.fullscreen);
        let _ = w.show();
        let _ = w.set_focus();
    }

    fn open_player(&self) -> Result<(), ApiError> {
        if let Some(w) = self.app.get_webview_window(PLAYER) {
            self.place_player(&w);
            return Ok(());
        }
        let w = WebviewWindowBuilder::new(&self.app, PLAYER, WebviewUrl::App("player.html".into()))
            .title("Padpilot — Player")
            .inner_size(1280.0, 720.0)
            .additional_browser_args(BROWSER_ARGS)
            .visible(false)
            .build()
            .map_err(|e| ApiError::new(500, "player_failed", e.to_string()))?;
        self.place_player(&w);
        self.api.events.push("player_opened", json!({"display": self.target_display().map(|d| d.name)}));
        Ok(())
    }

    fn vdd_add(&self, width: u32, height: u32, hz: u32) -> Result<Value, ApiError> {
        let mut g = self.vdd.lock().unwrap();
        if g.is_none() {
            *g = Some(Vdd::open().map_err(|e| {
                let msg = e.to_string();
                if msg.contains(VDD_NOT_INSTALLED) {
                    ApiError::new(409, VDD_NOT_INSTALLED, "the Parsec Virtual Display driver is not installed (Doctor says how)")
                } else {
                    ApiError::new(500, "vdd_open_failed", msg)
                }
            })?);
        }
        let vdd = g.as_ref().unwrap();
        let before: Vec<String> = platform::list_displays().into_iter().filter(|d| d.virtual_vdd).map(|d| d.name).collect();
        let index = vdd.add().map_err(|e| ApiError::new(500, "vdd_add_failed", e.to_string()))?;
        // Windows attaches the new monitor shortly after.
        let mut new = None;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            new = platform::list_displays().into_iter().find(|d| d.virtual_vdd && !before.contains(&d.name));
            if new.is_some() {
                break;
            }
        }
        let mode = new.as_ref().map(|d| platform::set_mode(&d.name, width, height, hz).map_err(|e| e.to_string()));
        self.api.events.push("virtual_display_added", json!({"index": index, "display": new.as_ref().map(|d| &d.name), "mode": format!("{width}x{height}@{hz}")}));
        Ok(json!({"index": index, "display": new, "mode_set": matches!(mode, Some(Ok(()))), "mode_error": mode.and_then(|m| m.err())}))
    }
}

struct Ctl(Arc<Shared>);

impl AppCtl for Ctl {
    fn status(&self) -> Value {
        let s = &self.0;
        let p = s.player.lock().unwrap().clone();
        let pad_now = {
            let g = s.pad_now.lock().unwrap();
            json!({"state": g.0, "pressed": padpilot_core::pad::button_names(g.0.buttons), "sent_to_player": g.1})
        };
        json!({
            "app": true,
            "unattended": *s.unattended.lock().unwrap(),
            "player": {"open": s.app.get_webview_window(PLAYER).is_some(), "attached": s.player_attached(), "stats": p.stats},
            "pads": *s.pads.lock().unwrap(),
            "pad_now": pad_now,
            "keep_awake": platform::keep_awake_on(),
            "autostart": platform::autostart_get(),
            "vdd": {"status": platform::vdd_status(), "added": s.vdd.lock().unwrap().as_ref().map(|v| v.added()).unwrap_or_default()},
        })
    }

    fn open_player(&self) -> Result<(), ApiError> { self.0.open_player() }

    fn close_player(&self) {
        if let Some(w) = self.0.app.get_webview_window(PLAYER) {
            let _ = w.close();
        }
        self.0.player.lock().unwrap().attached = false;
    }

    fn set_unattended(&self, on: bool) -> Result<Value, ApiError> {
        self.0.save_cfg(|c| c.unattended = on)?;
        self.0.unattended.lock().unwrap().set_enabled(on);
        platform::keep_awake(on);
        Ok(json!({"ok": true, "unattended": on}))
    }

    fn player(&self, display: Option<String>, fullscreen: Option<bool>) -> Result<Value, ApiError> {
        let c = self.0.save_cfg(|c| {
            if let Some(d) = display {
                c.display = DisplayPref::Named { name: d };
            }
            if let Some(f) = fullscreen {
                c.fullscreen = f;
            }
        })?;
        if let Some(w) = self.0.app.get_webview_window(PLAYER) {
            self.0.place_player(&w);
        }
        Ok(json!({"ok": true, "display": c.display, "fullscreen": c.fullscreen, "on": self.0.target_display()}))
    }

    fn vdd_add(&self, width: u32, height: u32, hz: u32) -> Result<Value, ApiError> { self.0.vdd_add(width, height, hz) }

    fn vdd_remove(&self, index: u32) -> Result<Value, ApiError> {
        let g = self.0.vdd.lock().unwrap();
        let vdd = g.as_ref().filter(|v| v.added().contains(&index)).ok_or_else(|| ApiError::new(404, "no_such_display", "not a display this app added"))?;
        vdd.remove(index);
        self.0.api.events.push("virtual_display_removed", json!({"index": index}));
        Ok(json!({"ok": true}))
    }

    fn pads(&self) -> Value { serde_json::to_value(&*self.0.pads.lock().unwrap()).unwrap_or(json!([])) }

    fn config_changed(&self, cfg: &Config) {
        if cfg.autostart != platform::autostart_get() {
            if let Ok(exe) = std::env::current_exe() {
                let _ = platform::autostart_set(cfg.autostart, &exe);
            }
        }
        let mut u = self.0.unattended.lock().unwrap();
        if u.enabled != cfg.unattended {
            u.set_enabled(cfg.unattended);
            platform::keep_awake(cfg.unattended);
        }
    }
}

/// What unattended mode drives, for real.
struct AppHost(Arc<Shared>);

impl Host for AppHost {
    async fn engine_up(&self) -> bool { self.0.engine().version().await.is_ok() }

    async fn start_engine(&self) -> Result<(), HostError> { daemon::start_engine(&self.0.api).await }

    async fn display_ok(&self) -> bool {
        // Headless needs no display.
        if self.0.cfg().headless {
            return true;
        }
        let ds = platform::list_displays();
        match self.0.cfg().display {
            DisplayPref::Current => !ds.is_empty(),
            p => platform::pick_display(&ds, &p).is_some(),
        }
    }

    async fn ensure_display(&self) -> Result<(), HostError> {
        let (w, h, hz) = match self.0.cfg().display {
            DisplayPref::Virtual { width, height, hz } => (width, height, hz),
            DisplayPref::Named { name } => return Err(HostError::new("display_missing", format!("{name} is not attached"))),
            DisplayPref::Current => {
                let c = self.0.cfg();
                (c.width, c.height, 60)
            }
        };
        let sh = self.0.clone();
        let r = tokio::task::spawn_blocking(move || sh.vdd_add(w, h, hz)).await.map_err(|e| HostError::new("internal", e.to_string()))?;
        r.map(|_| ()).map_err(|e| HostError::new(&e.code, e.message))
    }

    async fn session_playing(&self) -> Result<bool, HostError> { daemon::session_playing(&self.0.api).await }

    async fn start_session(&self) -> Result<(), HostError> { daemon::start_session(&self.0.api, None).await }

    async fn player_attached(&self) -> bool {
        if self.0.cfg().headless { daemon::headless_attached(&self.0.api) } else { self.0.player_attached() }
    }

    async fn open_player(&self) -> Result<(), HostError> {
        if self.0.cfg().headless {
            return daemon::open_headless(&self.0.api).await;
        }
        // Give a just-opened player time to attach before opening it again.
        let since = now_ms().saturating_sub(self.0.player.lock().unwrap().last_beat_ms);
        if self.0.app.get_webview_window(PLAYER).is_some() && since < 10_000 {
            return Ok(());
        }
        self.0.open_player().map_err(|e| HostError::new(&e.code, e.message))
    }
}

async fn unattended_loop(sh: Arc<Shared>) {
    let host = AppHost(sh.clone());
    let mut last = Stage::Off;
    loop {
        let mut u = sh.unattended.lock().unwrap().clone();
        let stage = u.step(&host, now_ms()).await;
        {
            // Keep a toggle made while this step ran.
            let mut g = sh.unattended.lock().unwrap();
            if g.enabled == u.enabled {
                *g = u.clone();
            }
        }
        if stage != last {
            sh.api.events.push("unattended_stage", json!({"stage": stage, "error": u.last_error, "warning": u.warning}));
            let _ = sh.app.emit("unattended", &u);
            last = stage;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Controllers → the player page, 250 times a second while they change.
fn pad_thread(sh: Arc<Shared>, deadzone: f32) {
    std::thread::Builder::new()
        .name("pads".into())
        .spawn(move || {
            let mut poller = match padpilot_core::pad::PadPoller::new(deadzone) {
                Ok(p) => p,
                Err(e) => {
                    sh.api.events.push("pads_unavailable", json!({"error": e.to_string()}));
                    return;
                }
            };
            let mut last = PadState::IDLE;
            let mut last_sent = 0u64;
            let mut last_list = 0u64;
            loop {
                let p = poller.poll();
                {
                    let mut g = sh.pad_now.lock().unwrap();
                    g.0 = p;
                }
                let now = now_ms();
                if p != last || now - last_sent > 250 {
                    let _ = sh.app.emit_to(PLAYER, "pad", p);
                    sh.pad_now.lock().unwrap().1 += 1;
                    last = p;
                    last_sent = now;
                }
                if now - last_list > 1000 {
                    let list = poller.list();
                    let mut g = sh.pads.lock().unwrap();
                    if g.len() != list.len() {
                        sh.api.events.push("pads", json!({"pads": &list}));
                    }
                    *g = list;
                    last_list = now;
                    poller.set_deadzone(sh.cfg().deadzone);
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        })
        .expect("pad thread");
}

#[tauri::command]
fn api_info(app: AppHandle, sh: tauri::State<'_, Arc<Shared>>) -> Value {
    let c = sh.cfg();
    json!({"api": format!("http://127.0.0.1:{}", c.api_port), "token": c.token, "engine": c.rp_engine_url(), "config": config_path(), "version": env!("CARGO_PKG_VERSION"), "padpilot": padpilot_path(&app)})
}

/// The padpilot CLI next to the app (installed) or in the build folder (development).
fn padpilot_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    let mut places = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        places.push(dir.join(format!("padpilot{}", std::env::consts::EXE_SUFFIX)));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        places.push(dir.join(format!("padpilot{}", std::env::consts::EXE_SUFFIX)));
    }
    places.into_iter().find(|p| p.exists())
}

#[tauri::command]
fn player_state(sh: tauri::State<'_, Arc<Shared>>, attached: bool, stats: Value) {
    let mut p = sh.player.lock().unwrap();
    if p.attached != attached {
        sh.api.events.push("player_attached", json!({"attached": attached}));
    }
    *p = PlayerState { attached, last_beat_ms: now_ms(), stats };
}

#[tauri::command]
fn open_main(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn cors() -> tower_http::cors::CorsLayer {
    use axum::http::{HeaderValue, Method};
    tower_http::cors::CorsLayer::new()
        .allow_origin([
            HeaderValue::from_static("http://tauri.localhost"),
            HeaderValue::from_static("tauri://localhost"),
            HeaderValue::from_static("http://localhost:1420"),
        ])
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
        .allow_headers([axum::http::header::AUTHORIZATION, axum::http::header::CONTENT_TYPE])
        .expose_headers([axum::http::HeaderName::from_static("x-frame-id")])
}

pub fn run() {
    let _ = tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).try_init();
    let unattended_flag = std::env::args().any(|a| a == "--unattended");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if argv.iter().any(|a| a == "--unattended") {
                if let Some(sh) = app.try_state::<Arc<Shared>>() {
                    let _ = Ctl(sh.inner().clone()).set_unattended(true);
                }
            } else if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .invoke_handler(tauri::generate_handler![api_info, player_state, open_main])
        .setup(move |app| {
            let mut cfg = Config::load_or_default(&config_path())?;
            if unattended_flag && !cfg.unattended {
                cfg.unattended = true;
                cfg.save(&config_path())?;
            }
            let events = Arc::new(EventLog::new(Some(events_path()), 1000));
            events.push("app_started", json!({"version": env!("CARGO_PKG_VERSION"), "unattended": cfg.unattended}));
            let port = cfg.api_port;
            let deadzone = cfg.deadzone;
            let unattended_on = cfg.unattended;
            let shared_cfg = Arc::new(RwLock::new(cfg));
            // The API state needs the controller; the controller needs the shared state: tie them after.
            let ctl_slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::new(Mutex::new(None));
            struct Late(Arc<Mutex<Option<Arc<Shared>>>>);
            impl AppCtl for Late {
                fn status(&self) -> Value { self.with(|c| c.status()).unwrap_or(json!({})) }
                fn open_player(&self) -> Result<(), ApiError> { self.with(|c| c.open_player()).unwrap_or(Ok(())) }
                fn close_player(&self) { self.with(|c| c.close_player()); }
                fn set_unattended(&self, on: bool) -> Result<Value, ApiError> { self.with(|c| c.set_unattended(on)).unwrap_or(Ok(json!({}))) }
                fn player(&self, d: Option<String>, f: Option<bool>) -> Result<Value, ApiError> { self.with(|c| c.player(d, f)).unwrap_or(Ok(json!({}))) }
                fn vdd_add(&self, w: u32, h: u32, hz: u32) -> Result<Value, ApiError> { self.with(|c| c.vdd_add(w, h, hz)).unwrap_or(Ok(json!({}))) }
                fn vdd_remove(&self, i: u32) -> Result<Value, ApiError> { self.with(|c| c.vdd_remove(i)).unwrap_or(Ok(json!({}))) }
                fn pads(&self) -> Value { self.with(|c| c.pads()).unwrap_or(json!([])) }
                fn config_changed(&self, cfg: &Config) { self.with(|c| c.config_changed(cfg)); }
            }
            impl Late {
                fn with<T>(&self, f: impl FnOnce(&Ctl) -> T) -> Option<T> {
                    let sh = self.0.lock().unwrap().clone()?;
                    Some(f(&Ctl(sh)))
                }
            }
            let api_state = ApiState::with_shared(shared_cfg, Some(config_path()), events.clone(), Arc::new(Late(ctl_slot.clone())));
            let mut u = Unattended::default();
            u.set_enabled(unattended_on);
            let sh = Arc::new(Shared {
                app: app.handle().clone(),
                api: api_state.clone(),
                unattended: Mutex::new(u),
                player: Mutex::new(PlayerState::default()),
                vdd: Mutex::new(None),
                pads: Mutex::new(Vec::new()),
                pad_now: Mutex::new((PadState::IDLE, 0)),
            });
            *ctl_slot.lock().unwrap() = Some(sh.clone());
            app.manage(sh.clone());
            if unattended_on {
                platform::keep_awake(true);
            }

            let ev = events.clone();
            {
                let cfg_now = api_state.cfg.read().unwrap().clone();
                let evs = events.clone();
                tauri::async_runtime::spawn(async move { daemon::spawn_builtin_engine(&cfg_now, &evs) });
            }
            tauri::async_runtime::spawn(async move {
                let router = api::router(api_state).layer(cors());
                match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                    Ok(l) => {
                        ev.push("api_listening", json!({"url": format!("http://127.0.0.1:{port}")}));
                        let _ = axum::serve(l, router).await;
                    }
                    Err(e) => {
                        ev.push("api_failed", json!({"port": port, "error": e.to_string()}));
                    }
                }
            });
            tauri::async_runtime::spawn(unattended_loop(sh.clone()));
            pad_thread(sh, deadzone);
            Ok(())
        })
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::Destroyed = e {
                if w.label() == PLAYER {
                    if let Some(sh) = w.app_handle().try_state::<Arc<Shared>>() {
                        sh.player.lock().unwrap().attached = false;
                    }
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Padpilot");
}
