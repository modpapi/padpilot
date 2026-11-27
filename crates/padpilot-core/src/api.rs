//! The agent API: `127.0.0.1:<api_port>/v1/*`, bearer token, stable JSON error codes.
//!
//! Everything a person does in the app, an agent can do here. `GET /v1` (no token) lists it all.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::{
    extract::{Path as UrlPath, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::Config;
use crate::engine::{Engine, EngineError, InputReq, StartReq};
use crate::events::EventLog;
use crate::pad::{parse_button, BUTTON_NAMES};
use crate::platform;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub extra: Value,
}

impl ApiError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> ApiError {
        ApiError { status, code: code.into(), message: message.into(), extra: Value::Null }
    }
    fn bad(code: &str, message: impl Into<String>) -> ApiError { ApiError::new(400, code, message) }
}

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> ApiError {
        let message = e.message();
        ApiError { status: e.status, code: e.code, message, extra: e.body }
    }
}

impl From<crate::unattended::HostError> for ApiError {
    fn from(e: crate::unattended::HostError) -> ApiError {
        ApiError::new(502, &e.code, e.message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({"error": self.code, "message": self.message});
        if !self.extra.is_null() {
            body["detail"] = self.extra;
        }
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(body)).into_response()
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

/// `Json<T>` whose refusals answer in the API's error shape (`bad_request`).
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequest<S> for Body<T> {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Body(v)),
            Err(e) => Err(ApiError::bad("bad_request", e.body_text())),
        }
    }
}

fn not_here(what: &str) -> ApiError {
    ApiError::new(501, "not_available", format!("{what} needs the desktop app running"))
}

/// What only the app (its windows, its driver handle) can do. Defaults answer "not here".
pub trait AppCtl: Send + Sync {
    /// The app's own state for /v1/status (unattended, player, pads).
    fn status(&self) -> Value { json!({"app": false}) }
    /// Show the player for the running session (idempotent).
    fn open_player(&self) -> Result<(), ApiError> { Ok(()) }
    fn close_player(&self) {}
    fn set_unattended(&self, _on: bool) -> Result<Value, ApiError> { Err(not_here("unattended mode")) }
    fn player(&self, _display: Option<String>, _fullscreen: Option<bool>) -> Result<Value, ApiError> { Err(not_here("moving the player")) }
    fn vdd_add(&self, _width: u32, _height: u32, _hz: u32) -> Result<Value, ApiError> { Err(not_here("a virtual display")) }
    fn vdd_remove(&self, _index: u32) -> Result<Value, ApiError> { Err(not_here("a virtual display")) }
    fn pads(&self) -> Value { json!([]) }
    /// The config changed through the API (already saved).
    fn config_changed(&self, _cfg: &Config) {}
}

#[derive(Clone)]
pub struct ApiState {
    pub cfg: Arc<RwLock<Config>>,
    pub cfg_path: Option<PathBuf>,
    pub events: Arc<EventLog>,
    pub ctl: Arc<dyn AppCtl>,
    /// The headless viewer, while one runs.
    pub headless: Arc<std::sync::Mutex<Option<crate::headless::Headless>>>,
}

impl ApiState {
    pub fn new(cfg: Config, events: Arc<EventLog>, ctl: Arc<dyn AppCtl>) -> ApiState {
        ApiState { cfg: Arc::new(RwLock::new(cfg)), cfg_path: None, events, ctl, headless: Default::default() }
    }
    pub fn with_shared(cfg: Arc<RwLock<Config>>, cfg_path: Option<PathBuf>, events: Arc<EventLog>, ctl: Arc<dyn AppCtl>) -> ApiState {
        ApiState { cfg, cfg_path, events, ctl, headless: Default::default() }
    }
    pub fn engine(&self) -> Engine { Engine::new(&self.cfg.read().unwrap().rp_engine_url()) }
    /// PS5Upload's engine: payloads and cheats need its helper on the console.
    pub fn mods_engine(&self) -> Engine { Engine::new(&self.cfg.read().unwrap().engine_url) }
    fn cfg(&self) -> Config { self.cfg.read().unwrap().clone() }
}

/// The running headless viewer, if any.
pub fn headless_of(s: &ApiState) -> Option<crate::headless::Headless> {
    s.headless.lock().unwrap().clone()
}

/// Start the headless viewer for `host` (a no-op when one already watches it).
pub fn ensure_headless(s: &ApiState, host: &str) -> Result<Value, ApiError> {
    let c = s.cfg();
    let mut g = s.headless.lock().unwrap();
    if let Some(h) = g.as_ref() {
        if h.host().as_deref() == Some(host) && h.status().running {
            return Ok(json!({"ok": true, "started": false}));
        }
        h.stop();
    }
    let ff = crate::headless::find_ffmpeg(c.ffmpeg.as_deref()).ok_or_else(|| {
        ApiError::new(409, "no_ffmpeg", "headless needs ffmpeg: POST /v1/headless/ffmpeg installs PS5Upload's (about 86 MB), or set the ffmpeg setting")
    })?;
    let input = if c.builtin() {
        crate::headless::Input { url: format!("{}/api/ps5/rp/live.es", c.rp_engine_url()), format: if c.codec == "h264" { "h264" } else { "hevc" } }
    } else {
        crate::headless::Input { url: format!("{}/api/ps5/rp/live.ts?addr={}", c.engine_url, crate::engine::enc(host)), format: "mpegts" }
    };
    *g = Some(crate::headless::Headless::start(ff.clone(), input, host.to_string(), c.headless_fps.clamp(1, 30), c.headless_width.clamp(160, 3840)));
    s.events.push("headless_started", json!({"host": host, "ffmpeg": ff}));
    Ok(json!({"ok": true, "started": true}))
}

pub fn stop_headless(s: &ApiState) {
    if let Some(h) = s.headless.lock().unwrap().take() {
        h.stop();
        s.events.push("headless_stopped", json!({}));
    }
}

/// The routes, for `GET /v1` and the docs.
pub const ROUTES: &[(&str, &str, &str)] = &[
    ("GET", "/v1", "This list (no token needed)."),
    ("GET", "/v1/status", "Engine, session, unattended, player, pads."),
    ("GET", "/v1/doctor", "Checks with fix hints."),
    ("GET", "/v1/consoles", "Consoles the engine knows (paired users, can_stream)."),
    ("POST", "/v1/pair", "{console?, pin?, account_id?}: pair a console. Without a PIN, a jailbroken PS5 pairs with nothing typed (helper payload)."),
    ("POST", "/v1/play", "{console?, width?, height?, fps?, codec?, bitrate_kbps?, wait_s?, headless?}: start (or join) the stream; show the player, or with headless decode it for agents only."),
    ("POST", "/v1/stop", "End the stream."),
    ("GET", "/v1/frame", "?format=png|jpeg&max_width=&json=1: the picture now."),
    ("POST", "/v1/input", "{buttons?, left?, right?, l2?, r2?, duration_ms?}: hold a controller state."),
    ("POST", "/v1/press", "{button, times?=1, hold_ms?=120, gap_ms?=150}: tap a button."),
    ("POST", "/v1/sequence", "{steps:[{press, hold_ms?}|{input:{…}}|{wait_ms}]}: a macro, at most 120 s."),
    ("POST", "/v1/release", "Let go of everything the API holds."),
    ("POST", "/v1/passcode", "{digits}: answer the console's sign-in passcode."),
    ("POST", "/v1/unattended", "{on}: unattended mode on or off."),
    ("GET", "/v1/events", "?since=<seq>: what happened (structured)."),
    ("GET", "/v1/displays", "Monitors and the virtual display driver."),
    ("POST", "/v1/displays/virtual", "{width, height, hz?}: add a Parsec virtual display."),
    ("DELETE", "/v1/displays/virtual/{index}", "Remove a virtual display this app added."),
    ("POST", "/v1/player", "{display?, fullscreen?}: put the player on a display."),
    ("GET", "/v1/pads", "Controllers this host sees (Parsec's virtual pads included)."),
    ("GET", "/v1/headless", "The headless viewer: running, frames, size, age, error."),
    ("POST", "/v1/headless", "{on}: decode the running stream for agents without any window (ffmpeg)."),
    ("POST", "/v1/headless/ffmpeg", "Install PS5Upload's pinned, hash-checked ffmpeg (needed once for headless)."),
    ("GET", "/v1/config", "Settings (token hidden)."),
    ("PATCH", "/v1/config", "Change settings (JSON merge)."),
    ("GET", "/v1/mods/payloads", "Payloads: the library and the console's Payload Manager."),
    ("POST", "/v1/mods/payloads/send", "{payload_id | path}: send a payload to the console's loader."),
    ("GET", "/v1/mods/cheats", "Cheats on the console."),
    ("GET", "/v1/mods/cheats/{title_id}", "One game's cheats."),
    ("POST", "/v1/mods/cheats/toggle", "{title_id, index, on}: toggle a cheat."),
];

async fn index() -> Json<Value> {
    let routes: Vec<Value> = ROUTES.iter().map(|(m, p, d)| json!({"method": m, "path": p, "about": d})).collect();
    Json(json!({
        "name": "padpilot",
        "version": env!("CARGO_PKG_VERSION"),
        "auth": "Authorization: Bearer <token>",
        "token_from": crate::config::config_path(),
        "buttons": BUTTON_NAMES.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        "routes": routes,
        "errors": "{\"error\": \"<code>\", \"message\": \"...\"}; decide by HTTP status, then code",
    }))
}

async fn auth(State(s): State<ApiState>, headers: HeaderMap, req: Request, next: Next) -> Response {
    let want = s.cfg.read().unwrap().token.clone();
    let got = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if want.is_empty() || !constant_eq(got.as_bytes(), want.as_bytes()) {
        return ApiError::new(401, "unauthorized", "send Authorization: Bearer <token> (Agents screen, or the config file)").into_response();
    }
    next.run(req).await
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The running session: (host, session id).
async fn current(s: &ApiState) -> Result<(String, u64), ApiError> {
    let v = s.engine().session().await?;
    match (v.get("host").and_then(Value::as_str), v.get("session").and_then(Value::as_u64)) {
        (Some(h), Some(id)) => Ok((h.to_string(), id)),
        _ => Err(ApiError { status: 404, code: "no_session".into(), message: "nothing is streaming: POST /v1/play first".into(), extra: v.get("last_end").cloned().unwrap_or(Value::Null) }),
    }
}

fn console_of(s: &ApiState, asked: Option<String>) -> Result<String, ApiError> {
    asked.or_else(|| s.cfg().console).ok_or_else(|| ApiError::bad("no_console", "no console set: pass console, or PATCH /v1/config {console}"))
}

async fn status(State(s): State<ApiState>) -> Json<Value> {
    let e = s.engine();
    let (engine, session) = match e.version().await {
        Ok(v) => (json!({"up": true, "version": v, "url": e.base()}), e.session().await.unwrap_or(Value::Null)),
        Err(err) => (json!({"up": false, "url": e.base(), "error": err.code}), Value::Null),
    };
    let c = s.cfg();
    Json(json!({
        "engine": engine,
        "session": session,
        "console": c.console,
        "stream": {"width": c.width, "height": c.height, "fps": c.fps, "codec": c.codec},
        "app": s.ctl.status(),
        "headless": headless_json(&s),
        "last_event": s.events.last_seq(),
    }))
}

async fn consoles(State(s): State<ApiState>) -> ApiResult { Ok(Json(s.engine().consoles().await?)) }

#[derive(Deserialize, Default)]
struct PairBody {
    console: Option<String>,
    pin: Option<String>,
    account_id: Option<String>,
}

async fn pair(State(s): State<ApiState>, Body(b): Body<PairBody>) -> ApiResult {
    let host = console_of(&s, b.console)?;
    s.events.push("pairing", json!({"console": host, "with": if b.pin.is_some() { "pin" } else { "helper" }}));
    let v = s.engine().post("/api/ps5/power/pair", &json!({"host": host, "pin": b.pin, "account_id": b.account_id})).await?;
    s.events.push("paired", json!({"console": host, "user": v.get("user")}));
    Ok(Json(v))
}

/// Start (or join) a stream for `console` with the config's settings, then show the player.
pub async fn play_with(s: &ApiState, b: PlayBodyPublic) -> Result<Value, ApiError> {
    let c = s.cfg();
    let host = console_of(s, b.console)?;
    let req = StartReq {
        host: host.clone(),
        width: Some(b.width.unwrap_or(c.width)),
        height: Some(b.height.unwrap_or(c.height)),
        fps: Some(b.fps.unwrap_or(c.fps)),
        codec: Some(b.codec.unwrap_or(c.codec)),
        bitrate_kbps: b.bitrate_kbps.or(c.bitrate_kbps),
        keep_alive_s: Some(600),
        wait_s: Some(b.wait_s.unwrap_or(25).min(60)),
        user: None,
    };
    s.events.push("play", json!({"console": host}));
    let r = s.engine().start(&req).await;
    match &r {
        Ok(v) => { s.events.push("session_started", v.clone()); }
        Err(e) => { s.events.push("play_failed", json!({"code": e.code, "body": e.body})); }
    }
    let mut v = r?;
    if b.headless.unwrap_or(c.headless) {
        let h = v.get("host").and_then(Value::as_str).unwrap_or(&host).to_string();
        v["headless"] = ensure_headless(s, &h)?;
    } else {
        s.ctl.open_player()?;
    }
    Ok(v)
}

/// `POST /v1/play`'s body (also used by the app's own Play button).
#[derive(Deserialize, Default, Clone, Debug)]
pub struct PlayBodyPublic {
    pub console: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub wait_s: Option<u32>,
    /// No window: decode for agents only (default: the headless setting).
    pub headless: Option<bool>,
}

async fn play(State(s): State<ApiState>, body: axum::body::Bytes) -> ApiResult {
    // An empty body is fine: everything comes from the config.
    let b: PlayBodyPublic = if body.iter().all(u8::is_ascii_whitespace) {
        PlayBodyPublic::default()
    } else {
        Json::<PlayBodyPublic>::from_bytes(&body).map_err(|e| ApiError::bad("bad_request", e.body_text()))?.0
    };
    Ok(Json(play_with(&s, b).await?))
}

async fn stop(State(s): State<ApiState>) -> ApiResult {
    stop_headless(&s);
    let (host, id) = current(&s).await?;
    s.ctl.close_player();
    let v = s.engine().stop(&host, Some(id)).await?;
    s.events.push("stopped", json!({"host": host, "session": id}));
    Ok(Json(v))
}

#[derive(Deserialize)]
struct FrameQ {
    format: Option<String>,
    max_width: Option<u32>,
    json: Option<String>,
    /// A frame id from an earlier answer: wait (up to 1.5 s) for a newer picture.
    after: Option<String>,
}

/// A headless JPEG as asked: re-encoded to PNG and/or scaled down when needed.
fn convert(jpeg: &[u8], fmt: &str, max_width: Option<u32>) -> Result<(Vec<u8>, &'static str, u32, u32), ApiError> {
    let (w, h) = crate::headless::jpeg_size(jpeg).unwrap_or((0, 0));
    let scale = max_width.filter(|m| *m >= 16 && *m < w);
    if fmt != "png" && scale.is_none() {
        return Ok((jpeg.to_vec(), "image/jpeg", w, h));
    }
    let bad = |e: image::ImageError| ApiError::new(502, "decode_failed", e.to_string());
    let mut img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).map_err(bad)?;
    if let Some(m) = scale {
        let nh = ((h as u64 * m as u64) / w.max(1) as u64).max(1) as u32;
        img = img.resize_exact(m, nh, image::imageops::FilterType::Triangle);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    let (f, ct) = if fmt == "png" { (image::ImageFormat::Png, "image/png") } else { (image::ImageFormat::Jpeg, "image/jpeg") };
    img.write_to(&mut out, f).map_err(bad)?;
    Ok((out.into_inner(), ct, img.width(), img.height()))
}

/// The picture from the headless viewer, when it has a fresh one.
async fn headless_frame(h: crate::headless::Headless, q: &FrameQ) -> Result<Option<Response>, ApiError> {
    let after = q.after.as_deref().and_then(|a| a.strip_prefix("h.")).and_then(|n| n.parse::<u64>().ok());
    let got = match after {
        Some(seq) => tokio::task::spawn_blocking(move || h.newer_than(seq, Duration::from_millis(1500))).await.ok().flatten(),
        None if h.fresh(3000) => h.latest(),
        None => None,
    };
    let Some((seq, jpeg)) = got else {
        return if after.is_some() { Err(ApiError::new(504, "no_newer_frame", "no newer picture within 1.5 s")) } else { Ok(None) };
    };
    let fmt = q.format.clone().unwrap_or_else(|| "png".into());
    let (bytes, ct, w, h) = convert(&jpeg, &fmt, q.max_width)?;
    let id = format!("h.{seq}");
    if matches!(q.json.as_deref(), Some("1") | Some("true")) {
        return Ok(Some(Json(json!({
            "source": "headless", "format": if ct == "image/png" { "png" } else { "jpeg" }, "width": w, "height": h,
            "frame_id": id, "image_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
        })).into_response()));
    }
    let mut resp = (StatusCode::OK, [(header::CONTENT_TYPE, ct)], bytes).into_response();
    resp.headers_mut().insert("x-frame-id", id.parse().unwrap());
    Ok(Some(resp))
}

async fn frame(State(s): State<ApiState>, Query(q): Query<FrameQ>) -> Result<Response, ApiError> {
    // Headless first: no window needed, no keyframe asked of the console.
    if let Some(h) = headless_of(&s) {
        if let Some(r) = headless_frame(h, &q).await? {
            return Ok(r);
        }
    }
    let (host, id) = current(&s).await?;
    let fmt = q.format.unwrap_or_else(|| "png".into());
    let f = s.engine().frame(&host, id, &fmt, q.max_width).await?;
    if matches!(q.json.as_deref(), Some("1") | Some("true")) {
        return Ok(Json(json!({
            "host": host, "session": id, "format": fmt, "width": f.width, "height": f.height,
            "frame_id": f.frame_id, "image_base64": base64::engine::general_purpose::STANDARD.encode(&f.bytes),
        })).into_response());
    }
    let mut resp = (StatusCode::OK, [(header::CONTENT_TYPE, f.content_type.clone())], f.bytes).into_response();
    if let Some(id) = f.frame_id.and_then(|v| v.parse().ok()) {
        resp.headers_mut().insert("x-frame-id", id);
    }
    Ok(resp)
}

#[derive(Deserialize, Default, Clone)]
struct InputBody {
    #[serde(default)]
    buttons: Vec<String>,
    left: Option<[f32; 2]>,
    right: Option<[f32; 2]>,
    l2: Option<f32>,
    r2: Option<f32>,
    duration_ms: Option<u32>,
}

fn canonical_buttons(names: &[String]) -> Result<Vec<String>, ApiError> {
    names
        .iter()
        .map(|n| {
            parse_button(n)
                .and_then(|bit| BUTTON_NAMES.iter().find(|(_, b)| *b == bit).map(|(k, _)| k.to_string()))
                .ok_or_else(|| ApiError { extra: json!({"button": n, "known": BUTTON_NAMES.iter().map(|(k, _)| *k).collect::<Vec<_>>()}), ..ApiError::bad("bad_button", format!("unknown button {n:?}")) })
        })
        .collect()
}

fn input_req(host: &str, id: u64, b: &InputBody) -> Result<InputReq, ApiError> {
    let clamp2 = |v: Option<[f32; 2]>| v.map(|[x, y]| [x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0)]);
    Ok(InputReq {
        host: host.into(),
        session: id,
        buttons: canonical_buttons(&b.buttons)?,
        left: clamp2(b.left),
        right: clamp2(b.right),
        l2: b.l2.map(|v| v.clamp(0.0, 1.0)),
        r2: b.r2.map(|v| v.clamp(0.0, 1.0)),
        duration_ms: Some(b.duration_ms.unwrap_or(100).clamp(1, 5000)),
    })
}

async fn input(State(s): State<ApiState>, Body(b): Body<InputBody>) -> ApiResult {
    // Check the body before asking the engine anything.
    canonical_buttons(&b.buttons)?;
    let (host, id) = current(&s).await?;
    Ok(Json(s.engine().input(&input_req(&host, id, &b)?).await?))
}

#[derive(Deserialize)]
struct PressBody {
    button: String,
    times: Option<u32>,
    hold_ms: Option<u32>,
    gap_ms: Option<u32>,
}

async fn press_once(s: &ApiState, host: &str, id: u64, button: &str, hold_ms: u32) -> Result<(), ApiError> {
    let b = InputBody { buttons: vec![button.to_string()], duration_ms: Some(hold_ms), ..Default::default() };
    s.engine().input(&input_req(host, id, &b)?).await?;
    tokio::time::sleep(Duration::from_millis(hold_ms as u64)).await;
    Ok(())
}

async fn press(State(s): State<ApiState>, Body(b): Body<PressBody>) -> ApiResult {
    canonical_buttons(std::slice::from_ref(&b.button))?;
    let (host, id) = current(&s).await?;
    let times = b.times.unwrap_or(1).clamp(1, 50);
    let hold = b.hold_ms.unwrap_or(120).clamp(1, 5000);
    let gap = b.gap_ms.unwrap_or(150).min(5000);
    for i in 0..times {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(gap as u64)).await;
        }
        press_once(&s, &host, id, &b.button, hold).await?;
    }
    Ok(Json(json!({"ok": true, "button": b.button, "times": times})))
}

#[derive(Deserialize)]
struct SeqBody {
    steps: Vec<Value>,
}

async fn sequence(State(s): State<ApiState>, Body(b): Body<SeqBody>) -> ApiResult {
    // Check every step first: a bad step means nothing is sent.
    enum Step { Press(String, u32), Input(InputBody), Wait(u32) }
    let mut steps = Vec::new();
    let mut total_ms: u64 = 0;
    for (i, st) in b.steps.iter().enumerate() {
        let step = if let Some(btn) = st.get("press").and_then(Value::as_str) {
            canonical_buttons(&[btn.to_string()])?;
            let hold = st.get("hold_ms").and_then(Value::as_u64).unwrap_or(120).clamp(1, 5000) as u32;
            total_ms += hold as u64 + 80;
            Step::Press(btn.into(), hold)
        } else if let Some(inp) = st.get("input") {
            let ib: InputBody = serde_json::from_value(inp.clone()).map_err(|e| ApiError::bad("bad_step", format!("step {i}: {e}")))?;
            canonical_buttons(&ib.buttons)?;
            total_ms += ib.duration_ms.unwrap_or(100) as u64;
            Step::Input(ib)
        } else if let Some(w) = st.get("wait_ms").and_then(Value::as_u64) {
            total_ms += w;
            Step::Wait(w.min(60_000) as u32)
        } else {
            return Err(ApiError::bad("bad_step", format!("step {i}: needs press, input or wait_ms")));
        };
        steps.push(step);
    }
    if total_ms > 120_000 {
        return Err(ApiError::bad("too_long", "a sequence runs at most 120 s"));
    }
    let (host, id) = current(&s).await?;
    for st in &steps {
        match st {
            Step::Press(btn, hold) => {
                press_once(&s, &host, id, btn, *hold).await?;
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            Step::Input(ib) => {
                s.engine().input(&input_req(&host, id, ib)?).await?;
                tokio::time::sleep(Duration::from_millis(ib.duration_ms.unwrap_or(100) as u64)).await;
            }
            Step::Wait(ms) => tokio::time::sleep(Duration::from_millis(*ms as u64)).await,
        }
    }
    Ok(Json(json!({"ok": true, "steps_run": steps.len()})))
}

async fn release(State(s): State<ApiState>) -> ApiResult {
    let (host, id) = current(&s).await?;
    Ok(Json(s.engine().release(&host, id).await?))
}

#[derive(Deserialize)]
struct PasscodeBody { digits: String }

async fn passcode(State(s): State<ApiState>, Body(b): Body<PasscodeBody>) -> ApiResult {
    if b.digits.len() != 4 || !b.digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(ApiError::bad("bad_passcode", "four digits"));
    }
    let (host, id) = current(&s).await?;
    Ok(Json(s.engine().passcode(&host, id, &b.digits).await?))
}

#[derive(Deserialize)]
struct OnBody { on: bool }

async fn unattended(State(s): State<ApiState>, Body(b): Body<OnBody>) -> ApiResult {
    let v = s.ctl.set_unattended(b.on)?;
    // Saved whoever runs the API (app or daemon), so the next start agrees.
    let new = {
        let mut c = s.cfg.write().unwrap();
        c.unattended = b.on;
        c.clone()
    };
    if let Some(p) = &s.cfg_path {
        new.save(p).map_err(|e| ApiError::new(500, "save_failed", e.to_string()))?;
    }
    s.events.push("unattended", json!({"on": b.on, "by": "api"}));
    Ok(Json(v))
}

#[derive(Deserialize)]
struct SinceQ { since: Option<u64> }

async fn events(State(s): State<ApiState>, Query(q): Query<SinceQ>) -> Json<Value> {
    let evs = s.events.since(q.since.unwrap_or(0));
    Json(json!({"last": s.events.last_seq(), "events": evs}))
}

async fn displays(State(_s): State<ApiState>) -> Json<Value> {
    Json(json!({"vdd": platform::vdd_status(), "displays": platform::list_displays()}))
}

#[derive(Deserialize)]
struct VddBody { width: u32, height: u32, hz: Option<u32> }

async fn vdd_add(State(s): State<ApiState>, Body(b): Body<VddBody>) -> ApiResult {
    if !(320..=7680).contains(&b.width) || !(240..=4320).contains(&b.height) {
        return Err(ApiError::bad("bad_mode", "width 320–7680, height 240–4320"));
    }
    Ok(Json(s.ctl.vdd_add(b.width, b.height, b.hz.unwrap_or(60))?))
}

async fn vdd_remove(State(s): State<ApiState>, UrlPath(index): UrlPath<u32>) -> ApiResult {
    Ok(Json(s.ctl.vdd_remove(index)?))
}

#[derive(Deserialize)]
struct PlayerBody { display: Option<String>, fullscreen: Option<bool> }

async fn player(State(s): State<ApiState>, Body(b): Body<PlayerBody>) -> ApiResult {
    Ok(Json(s.ctl.player(b.display, b.fullscreen)?))
}

async fn pads(State(s): State<ApiState>) -> Json<Value> { Json(json!({"pads": s.ctl.pads()})) }

fn headless_json(s: &ApiState) -> Value {
    let c = s.cfg();
    let ff = crate::headless::find_ffmpeg(c.ffmpeg.as_deref());
    let mut v = match headless_of(s) {
        Some(h) => serde_json::to_value(h.status()).unwrap(),
        None => json!({"running": false}),
    };
    v["setting"] = json!(c.headless);
    v["ffmpeg_found"] = json!(ff);
    v
}

async fn headless_get(State(s): State<ApiState>) -> Json<Value> { Json(headless_json(&s)) }

async fn headless_set(State(s): State<ApiState>, Body(b): Body<OnBody>) -> ApiResult {
    if b.on {
        let (host, _) = current(&s).await?;
        ensure_headless(&s, &host)?;
    } else {
        stop_headless(&s);
    }
    Ok(Json(headless_json(&s)))
}

/// PS5Upload's own ffmpeg installer (pinned build, hash-checked); answers with its progress.
async fn headless_ffmpeg(State(s): State<ApiState>) -> ApiResult {
    if crate::headless::find_ffmpeg(s.cfg().ffmpeg.as_deref()).is_some() {
        return Ok(Json(json!({"ok": true, "installed": true})));
    }
    let e = s.engine();
    let started = e.post("/api/stream/tools/ffmpeg/install", &json!({})).await?;
    s.events.push("ffmpeg_install", json!({}));
    Ok(Json(json!({"ok": true, "installed": false, "engine": started, "check": "GET /v1/headless (ffmpeg_found) until it is set"})))
}

fn masked(c: &Config) -> Value {
    let mut v = serde_json::to_value(c).unwrap();
    v["token"] = json!("***");
    v
}

async fn config_get(State(s): State<ApiState>) -> Json<Value> { Json(masked(&s.cfg())) }

async fn config_patch(State(s): State<ApiState>, Body(patch): Body<Value>) -> ApiResult {
    let obj = patch.as_object().ok_or_else(|| ApiError::bad("bad_config", "a JSON object"))?;
    if obj.contains_key("token") {
        return Err(ApiError::bad("token_readonly", "the token is changed in the app, not through the API"));
    }
    let mut v = serde_json::to_value(s.cfg()).unwrap();
    for (k, val) in obj {
        if v.get(k).is_none() {
            return Err(ApiError::bad("unknown_setting", format!("no setting {k:?}")));
        }
        v[k] = val.clone();
    }
    let new: Config = serde_json::from_value(v).map_err(|e| ApiError::bad("bad_config", e.to_string()))?;
    if let Some(p) = &s.cfg_path {
        new.save(p).map_err(|e| ApiError::new(500, "save_failed", e.to_string()))?;
    }
    *s.cfg.write().unwrap() = new.clone();
    s.ctl.config_changed(&new);
    s.events.push("config", json!({"changed": obj.keys().collect::<Vec<_>>()}));
    Ok(Json(masked(&new)))
}

async fn mods_payloads(State(s): State<ApiState>) -> ApiResult {
    if s.cfg().builtin() {
        // Our own catalog (no PS5Upload needed); PS5Upload's Payload Manager view if it is there.
        let on_console = match s.cfg().console { Some(h) => s.mods_engine().payloads(&h).await.unwrap_or(Value::Null), None => Value::Null };
        return Ok(Json(json!({"library": crate::mods::library_json(), "console": on_console})));
    }
    let e = s.mods_engine();
    let library = e.payload_library().await?;
    let on_console = match s.cfg().console {
        Some(h) => e.payloads(&h).await.unwrap_or_else(|err| json!({"error": err.code})),
        None => Value::Null,
    };
    Ok(Json(json!({"library": library, "console": on_console})))
}

#[derive(Deserialize)]
struct SendBody { payload_id: Option<String>, path: Option<String>, console: Option<String> }

async fn mods_send(State(s): State<ApiState>, Body(b): Body<SendBody>) -> ApiResult {
    if b.payload_id.is_none() && b.path.is_none() {
        return Err(ApiError::bad("bad_request", "payload_id or path"));
    }
    let host = console_of(&s, b.console)?;
    // Built-in: a library payload is downloaded (our catalog) and, like a file, goes straight to the
    // console's ELF loader through our engine.
    let v = if s.cfg().builtin() {
        let path = match (&b.payload_id, &b.path) {
            (Some(id), _) => crate::mods::fetch(id, false).await.map_err(|e| ApiError::new(502, "download_failed", format!("{e:#}")))?.to_string_lossy().to_string(),
            (None, Some(p)) => p.clone(),
            _ => unreachable!(),
        };
        s.engine().payload_send(&host, None, Some(&path)).await?
    } else {
        s.mods_engine().payload_send(&host, b.payload_id.as_deref(), b.path.as_deref()).await?
    };
    s.events.push("payload_sent", json!({"console": host, "payload_id": b.payload_id, "path": b.path}));
    Ok(Json(v))
}

async fn mods_cheats(State(s): State<ApiState>) -> ApiResult {
    let host = console_of(&s, None)?;
    if s.cfg().builtin() {
        // CheatRunner on the console serves the cheat list and switches itself.
        return match crate::mods::cheat_dashboard(&host, crate::mods::CHEATRUNNER_PORT).await {
            Some(url) => Ok(Json(json!({"source": "cheatrunner", "url": url}))),
            None => Err(ApiError::new(409, "cheatrunner_not_running", "CheatRunner is not running on the console: send it from Payloads (payload_id cheatrunner), then cheats show here")),
        };
    }
    Ok(Json(s.mods_engine().cheats(&host).await?))
}

async fn mods_cheats_get(State(s): State<ApiState>, UrlPath(title): UrlPath<String>) -> ApiResult {
    let host = console_of(&s, None)?;
    Ok(Json(s.mods_engine().cheats_get(&host, &title).await?))
}

#[derive(Deserialize)]
struct ToggleBody { title_id: String, index: i32, on: Option<bool> }

async fn mods_toggle(State(s): State<ApiState>, Body(b): Body<ToggleBody>) -> ApiResult {
    let host = console_of(&s, None)?;
    let on = b.on.unwrap_or(true);
    let v = s.mods_engine().cheat_toggle(&host, &b.title_id, b.index, on).await?;
    s.events.push("cheat", json!({"title_id": b.title_id, "index": b.index, "on": on}));
    Ok(Json(v))
}

/// One doctor check.
fn check(id: &str, level: &str, message: impl Into<String>, fix: Option<&str>) -> Value {
    // Sentence case: the first letter up.
    let m: String = message.into();
    let mut c = m.chars();
    let message = c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default();
    json!({"id": id, "level": level, "ok": level == "ok", "message": message, "fix": fix})
}

/// The console check, from the engine's `GET /api/consoles` (`host`, `name`, `has_rp_credentials`, `rp_users[].name`).
pub fn console_check(list: &Value, h: &str) -> Value {
    let found = list["consoles"].as_array().and_then(|a| a.iter().find(|x| x["host"] == h || x["id"] == h || x["name"] == h).cloned());
    match found {
        Some(x) if x["has_rp_credentials"] == true => {
            let users: Vec<&str> = x["rp_users"].as_array().map(|u| u.iter().filter_map(|u| u["name"].as_str()).collect()).unwrap_or_default();
            check("console", "ok", format!("{h} is paired for Remote Play ({})", if users.is_empty() { "?".into() } else { users.join(", ") }), None)
        }
        Some(_) => check("console", "error", format!("{h} is not paired for Remote Play"), Some("Pair it once in PS5Upload › Accounts (Remote Play).")),
        None => check("console", "warn", format!("{h} is not on the engine's list"), Some("Add it in PS5Upload, or check the address.")),
    }
}

pub async fn doctor_checks(s: &ApiState) -> Vec<Value> {
    let mut out = Vec::new();
    let c = s.cfg();
    let e = s.engine();
    match e.version().await {
        Ok(v) => out.push(check("engine", "ok", if c.builtin() { format!("Built-in Remote Play engine ({v})") } else { format!("PS5Upload engine {v} at {}", e.base()) }, None)),
        Err(_) => out.push(check("engine", "error", format!("no PS5Upload engine at {}", e.base()),
            Some("Install PS5Upload (it carries the engine) or set engine_exe; the app starts it by itself."))),
    }
    match (&c.console, e.consoles().await) {
        (None, _) => out.push(check("console", "error", "no console chosen", Some("Pick your PS5 on Home or Setup."))),
        (Some(h), Ok(list)) => out.push(console_check(&list, h)),
        (Some(_), Err(_)) => {}
    }
    match platform::vdd_status() {
        platform::VddStatus::Ok => out.push(check("vdd", "ok", "Parsec Virtual Display driver present", None)),
        _ => out.push(check("vdd", "warn", "no Parsec Virtual Display driver: a headless host has no screen to show the player on",
            Some("Install Parsec (host) with its Virtual Display, or the standalone parsec-vdd driver; or plug in a dummy HDMI plug."))),
    }
    let ds = platform::list_displays();
    out.push(if ds.is_empty() {
        check("displays", "error", "no monitor attached to the desktop", Some("Add a virtual display (Setup) or attach a monitor."))
    } else {
        check("displays", "ok", format!("{} display(s): {}", ds.len(), ds.iter().map(|d| format!("{} {}x{}", d.name, d.width, d.height)).collect::<Vec<_>>().join(", ")), None)
    });
    let pads = s.ctl.pads();
    let n = pads.as_array().map(|a| a.len()).unwrap_or(0);
    out.push(if n == 0 {
        check("pads", "warn", "no controller seen on this host", Some("Connect one, or connect through Parsec with a controller: Parsec adds a virtual pad here."))
    } else {
        check("pads", "ok", format!("{n} controller(s) seen"), None)
    });
    if c.unattended && !platform::autostart_get() {
        out.push(check("autostart", "warn", "unattended is on but the app does not start at logon", Some("Turn on 'Start with Windows' in Setup, and Windows auto sign-in for a host with nobody at it.")));
    }
    out
}

async fn doctor(State(s): State<ApiState>) -> Json<Value> {
    let checks = doctor_checks(&s).await;
    let worst = if checks.iter().any(|c| c["level"] == "error") { "error" } else if checks.iter().any(|c| c["level"] == "warn") { "warn" } else { "ok" };
    Json(json!({"overall": worst, "checks": checks}))
}

pub fn router(state: ApiState) -> Router {
    let protected = Router::new()
        .route("/v1/status", get(status))
        .route("/v1/doctor", get(doctor))
        .route("/v1/consoles", get(consoles))
        .route("/v1/pair", post(pair))
        .route("/v1/play", post(play))
        .route("/v1/stop", post(stop))
        .route("/v1/frame", get(frame))
        .route("/v1/input", post(input))
        .route("/v1/press", post(press))
        .route("/v1/sequence", post(sequence))
        .route("/v1/release", post(release))
        .route("/v1/passcode", post(passcode))
        .route("/v1/unattended", post(unattended))
        .route("/v1/events", get(events))
        .route("/v1/displays", get(displays))
        .route("/v1/displays/virtual", post(vdd_add))
        .route("/v1/displays/virtual/{index}", delete(vdd_remove))
        .route("/v1/player", post(player))
        .route("/v1/pads", get(pads))
        .route("/v1/headless", get(headless_get).post(headless_set))
        .route("/v1/headless/ffmpeg", post(headless_ffmpeg))
        .route("/v1/config", get(config_get).patch(config_patch))
        .route("/v1/mods/payloads", get(mods_payloads))
        .route("/v1/mods/payloads/send", post(mods_send))
        .route("/v1/mods/cheats", get(mods_cheats))
        .route("/v1/mods/cheats/{title_id}", get(mods_cheats_get))
        .route("/v1/mods/cheats/toggle", post(mods_toggle))
        .route_layer(middleware::from_fn_with_state(state.clone(), auth));
    Router::new()
        .route("/v1", get(index))
        .merge(protected)
        .fallback(|| async { ApiError::new(404, "no_route", "GET /v1 lists the routes") })
        .with_state(state)
}

/// Serve the API on `127.0.0.1:port` until the process ends.
pub async fn serve(state: ApiState, port: u16) -> anyhow::Result<()> {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(l, router(state)).await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::{get, post}, Json};
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    struct NoCtl;
    impl AppCtl for NoCtl {}

    async fn mock_engine(rec: Arc<StdMutex<Vec<Value>>>) -> String {
        let r2 = rec.clone();
        let app = Router::new()
            .route("/api/version", get(|| async { Json(json!({"version": "12.6.38"})) }))
            .route("/api/ps5/rp/session", get(|| async { Json(json!({"host": "10.0.0.5", "session": 7, "playing": true})) }))
            .route("/api/ps5/rp/input", post(move |Body(b): Body<Value>| { let r = r2.clone(); async move { r.lock().unwrap().push(b); Json(json!({"ok": true})) } }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn serve(engine_url: &str) -> String {
        let mut cfg = Config::default();
        cfg.token = "t0k".into();
        cfg.engine_url = engine_url.into();
        cfg.engine = "ps5upload".into();
        let state = ApiState::new(cfg, Arc::new(EventLog::new(None, 100)), Arc::new(NoCtl));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, router(state)).await.unwrap() });
        format!("http://{addr}")
    }

    fn client() -> reqwest::Client { reqwest::Client::builder().no_proxy().build().unwrap() }

    #[tokio::test]
    async fn bad_body_is_json_bad_request() {
        let api = serve("http://127.0.0.1:1").await;
        let r = client().post(format!("{api}/v1/play")).bearer_auth("t0k").json(&json!({"fps": 30.5})).send().await.unwrap();
        assert_eq!(r.status(), 400);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"], "bad_request");
        assert!(v["message"].as_str().unwrap().contains("fps"));
    }

    fn test_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    async fn serve_state(state: ApiState) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, router(state)).await.unwrap() });
        format!("http://{addr}")
    }

    fn headless_state() -> ApiState {
        let mut cfg = Config::default();
        cfg.token = "t0k".into();
        cfg.engine_url = "http://127.0.0.1:1".into();
        cfg.engine = "ps5upload".into();
        ApiState::new(cfg, Arc::new(EventLog::new(None, 100)), Arc::new(NoCtl))
    }

    #[tokio::test]
    async fn frame_comes_from_headless_without_the_engine() {
        let state = headless_state();
        let h = crate::headless::Headless::idle();
        h.store(test_jpeg(320, 180));
        *state.headless.lock().unwrap() = Some(h);
        let api = serve_state(state).await;
        let r = client().get(format!("{api}/v1/frame?format=jpeg")).bearer_auth("t0k").send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()["content-type"], "image/jpeg");
        assert_eq!(r.headers()["x-frame-id"], "h.1");
        // PNG, scaled down.
        let r = client().get(format!("{api}/v1/frame?format=png&max_width=160")).bearer_auth("t0k").send().await.unwrap();
        assert_eq!(r.headers()["content-type"], "image/png");
        let img = image::load_from_memory(&r.bytes().await.unwrap()).unwrap();
        assert_eq!((img.width(), img.height()), (160, 90));
        // JSON form.
        let v: Value = client().get(format!("{api}/v1/frame?format=jpeg&json=1")).bearer_auth("t0k").send().await.unwrap().json().await.unwrap();
        assert_eq!(v["source"], "headless");
        assert_eq!(v["width"], 320);
    }

    struct OkCtl;
    impl AppCtl for OkCtl {
        fn set_unattended(&self, on: bool) -> Result<Value, ApiError> { Ok(json!({"ok": true, "unattended": on})) }
    }

    #[tokio::test]
    async fn unattended_toggle_is_saved_in_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = Config::default();
        cfg.token = "t0k".into();
        let state = ApiState::with_shared(Arc::new(RwLock::new(cfg)), Some(path.clone()), Arc::new(EventLog::new(None, 10)), Arc::new(OkCtl));
        let api = serve_state(state).await;
        let r = client().post(format!("{api}/v1/unattended")).bearer_auth("t0k").json(&json!({"on": true})).send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert!(Config::load_or_default(&path).unwrap().unattended);
        let v: Value = client().get(format!("{api}/v1/config")).bearer_auth("t0k").send().await.unwrap().json().await.unwrap();
        assert_eq!(v["unattended"], true);
    }

    #[tokio::test]
    async fn headless_status_reports_off() {
        let api = serve_state(headless_state()).await;
        let v: Value = client().get(format!("{api}/v1/headless")).bearer_auth("t0k").send().await.unwrap().json().await.unwrap();
        assert_eq!(v["running"], false);
    }

    #[test]
    fn console_check_reads_engine_shape() {
        let list = json!({"consoles": [{"host": "192.0.2.10", "name": "PS5 (192.0.2.10)", "has_rp_credentials": true, "rp_users": [{"chosen": true, "name": "Player1"}]},
                                       {"host": "10.0.0.2", "name": "Den", "has_rp_credentials": false, "rp_users": []}]});
        let c = console_check(&list, "192.0.2.10");
        assert_eq!(c["level"], "ok");
        assert!(c["message"].as_str().unwrap().contains("Player1"));
        assert_eq!(console_check(&list, "Den")["level"], "error");
        assert_eq!(console_check(&list, "10.9.9.9")["level"], "warn");
    }

    #[tokio::test]
    async fn index_lists_routes_without_token() {        let api = serve("http://127.0.0.1:1").await;
        let v: Value = client().get(format!("{api}/v1")).send().await.unwrap().json().await.unwrap();
        let routes = v["routes"].as_array().unwrap();
        assert!(routes.iter().any(|r| r["path"] == "/v1/press"));
        assert!(routes.iter().any(|r| r["path"] == "/v1/frame"));
        assert_eq!(v["auth"], "Authorization: Bearer <token>");
    }

    #[tokio::test]
    async fn rejects_bad_token() {
        let api = serve("http://127.0.0.1:1").await;
        let r = client().get(format!("{api}/v1/status")).send().await.unwrap();
        assert_eq!(r.status(), 401);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"], "unauthorized");
        let r = client().get(format!("{api}/v1/status")).bearer_auth("wrong").send().await.unwrap();
        assert_eq!(r.status(), 401);
    }

    #[tokio::test]
    async fn engine_down_is_503() {
        let api = serve("http://127.0.0.1:1").await;
        let r = client().post(format!("{api}/v1/press")).bearer_auth("t0k").json(&json!({"button": "cross"})).send().await.unwrap();
        assert_eq!(r.status(), 503);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"], "engine_down");
        // Status still answers, saying the engine is down.
        let v: Value = client().get(format!("{api}/v1/status")).bearer_auth("t0k").send().await.unwrap().json().await.unwrap();
        assert_eq!(v["engine"]["up"], false);
    }

    #[tokio::test]
    async fn press_calls_engine_input() {
        let rec = Arc::new(StdMutex::new(Vec::new()));
        let api = serve(&mock_engine(rec.clone()).await).await;
        let r = client().post(format!("{api}/v1/press")).bearer_auth("t0k").json(&json!({"button": "x", "times": 2, "hold_ms": 50, "gap_ms": 10})).send().await.unwrap();
        assert_eq!(r.status(), 200);
        let sent = rec.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], json!({"host": "10.0.0.5", "session": 7, "buttons": ["cross"], "duration_ms": 50}));
    }

    #[tokio::test]
    async fn unknown_button_is_400() {
        let rec = Arc::new(StdMutex::new(Vec::new()));
        let api = serve(&mock_engine(rec.clone()).await).await;
        let r = client().post(format!("{api}/v1/press")).bearer_auth("t0k").json(&json!({"button": "banana"})).send().await.unwrap();
        assert_eq!(r.status(), 400);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"], "bad_button");
        assert!(rec.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sequence_runs_steps_in_order() {
        let rec = Arc::new(StdMutex::new(Vec::new()));
        let api = serve(&mock_engine(rec.clone()).await).await;
        let body = json!({"steps": [{"press": "down", "hold_ms": 30}, {"wait_ms": 20}, {"input": {"left": [0.0, -1.0], "duration_ms": 40}}, {"press": "cross"}]});
        let v: Value = client().post(format!("{api}/v1/sequence")).bearer_auth("t0k").json(&body).send().await.unwrap().json().await.unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["steps_run"], 4);
        let sent = rec.lock().unwrap().clone();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0]["buttons"], json!(["down"]));
        assert_eq!(sent[1]["left"], json!([0.0, -1.0]));
        assert_eq!(sent[2]["buttons"], json!(["cross"]));
    }

    #[tokio::test]
    async fn config_get_masks_token_and_patch_merges() {
        let api = serve("http://127.0.0.1:1").await;
        let v: Value = client().get(format!("{api}/v1/config")).bearer_auth("t0k").send().await.unwrap().json().await.unwrap();
        assert_eq!(v["token"], "***");
        let v: Value = client().patch(format!("{api}/v1/config")).bearer_auth("t0k").json(&json!({"fps": 30, "console": "10.0.0.9"})).send().await.unwrap().json().await.unwrap();
        assert_eq!(v["fps"], 30);
        assert_eq!(v["console"], "10.0.0.9");
        assert_eq!(v["width"], 1920);
        // The token cannot be changed through the API.
        let r = client().patch(format!("{api}/v1/config")).bearer_auth("t0k").json(&json!({"token": "mine"})).send().await.unwrap();
        assert_eq!(r.status(), 400);
    }
}

