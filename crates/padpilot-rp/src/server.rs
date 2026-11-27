// SPDX-License-Identifier: AGPL-3.0-or-later
//! The built-in engine: the same HTTP/WebSocket surface the app spoke to PS5Upload's engine with,
//! over our own Remote Play implementation. One stream at a time.
//!
//! WebSocket `/api/ps5/rp/ws`: first message `{host, width, height, fps, codec, attach_only}`;
//! binary records out `[kind][payload]` (0 video header, 1 access unit, 3 audio header,
//! 4 `[u16 BE index][opus]`), JSON lines out (`{"stage": …}`), `{pad}`, `{keyframe}` and
//! snapshot replies (binary kind 9) in.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    body::Body,
    extract::{ws::{Message as WsMsg, WebSocket, WebSocketUpgrade}, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, oneshot};

use crate::feedback::PadState;
use crate::frames::{AudioAssembler, VideoAssembler, VideoOut};
use crate::keys::KeyStore;
use crate::stream::{Stream, StreamConfig};

pub const VERSION: &str = concat!("padpilot-rp ", env!("CARGO_PKG_VERSION"));

fn err(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(json!({"error": code, "message": message.into()}))).into_response()
}

/// Merge pads: buttons held on either, the stronger stick and trigger.
pub fn merge(a: PadState, b: PadState) -> PadState {
    let big = |x: i16, y: i16| if (y as i32).abs() > (x as i32).abs() { y } else { x };
    PadState { buttons: a.buttons | b.buttons, l2: a.l2.max(b.l2), r2: a.r2.max(b.r2), lx: big(a.lx, b.lx), ly: big(a.ly, b.ly), rx: big(a.rx, b.rx), ry: big(a.ry, b.ry) }
}

/// The API's button names to bits.
pub fn button_bit(name: &str) -> Option<u32> {
    use crate::feedback::button::*;
    Some(match name {
        "cross" => CROSS, "circle" => CIRCLE, "square" => SQUARE, "triangle" => TRIANGLE,
        "left" => LEFT, "right" => RIGHT, "up" => UP, "down" => DOWN,
        "l1" => L1, "r1" => R1, "l3" => L3, "r3" => R3,
        "options" => OPTIONS, "create" => SHARE, "touchpad" => TOUCHPAD, "ps" => PS,
        _ => return None,
    })
}

/// A running (or starting) session.
struct Live {
    host: String,
    id: u64,
    stage: Mutex<String>,
    playing: AtomicBool,
    stop: AtomicBool,
    keyframe: AtomicBool,
    started: Instant,
    cfg: StreamConfig,
    out: broadcast::Sender<Arc<WsOut>>,
    /// Records a new viewer needs first: video header, audio header.
    headers: Mutex<(Option<Vec<u8>>, Option<Vec<u8>>)>,
    page_pad: Mutex<PadState>,
    api_pad: Mutex<(PadState, Option<Instant>)>,
    frames: AtomicU64,
    audio_frames: AtomicU64,
    viewers: AtomicU64,
    error: Mutex<Option<String>>,
    snapshots: Mutex<HashMap<u64, oneshot::Sender<Vec<u8>>>>,
}

enum WsOut {
    Bin(Vec<u8>),
    Text(String),
}

#[derive(Clone)]
pub struct Engine {
    keys_dir: PathBuf,
    live: Arc<Mutex<Option<Arc<Live>>>>,
    next_id: Arc<AtomicU64>,
    last_end: Arc<Mutex<Option<Value>>>,
}

impl Engine {
    pub fn new(keys_dir: PathBuf) -> Engine {
        Engine { keys_dir, live: Default::default(), next_id: Arc::new(AtomicU64::new(1)), last_end: Default::default() }
    }

    fn keys(&self) -> anyhow::Result<KeyStore> {
        let mut s = KeyStore::open(&self.keys_dir)?;
        // First use: bring over PS5Upload's pairings.
        if s.hosts().is_empty() && s.import_from_ps5upload().unwrap_or(0) > 0 {
            s.save()?;
        }
        Ok(s)
    }

    fn current(&self) -> Option<Arc<Live>> {
        self.live.lock().unwrap().clone().filter(|l| !l.stop.load(Ordering::Relaxed) || l.playing.load(Ordering::Relaxed))
    }

    /// Start a session for `host` (or join the one running for it).
    fn start(&self, host: &str, cfg: StreamConfig) -> Result<(Arc<Live>, bool), Response> {
        if let Some(l) = self.current() {
            if l.host == host && !l.stop.load(Ordering::Relaxed) {
                return Ok((l, false));
            }
            return Err(err(StatusCode::CONFLICT, "busy_other", format!("{} is streaming", l.host)));
        }
        let store = self.keys().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, "keys", e.to_string()))?;
        let Some(k) = store.get(host).cloned() else {
            return Err(err(StatusCode::CONFLICT, "no_credentials", format!("no pairing keys for {host}: pair it in PS5Upload once (its keys are imported)")));
        };
        let (rk, pk) = match (crate::session::hex16(&k.regist_key), crate::session::hex16(&k.rp_key)) {
            (Ok(a), Ok(b)) => (a, b),
            _ => return Err(err(StatusCode::CONFLICT, "no_credentials", "stored keys are not valid")),
        };
        let (tx, _) = broadcast::channel(512);
        let live = Arc::new(Live {
            host: host.to_string(),
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            stage: Mutex::new("starting".into()),
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(false),
            started: Instant::now(),
            cfg: cfg.clone(),
            out: tx,
            headers: Mutex::new((None, None)),
            page_pad: Mutex::new(PadState::default()),
            api_pad: Mutex::new((PadState::default(), None)),
            frames: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            viewers: AtomicU64::new(0),
            error: Mutex::new(None),
            snapshots: Mutex::new(HashMap::new()),
        });
        *self.live.lock().unwrap() = Some(live.clone());
        let l = live.clone();
        let me = self.clone();
        let host = host.to_string();
        std::thread::Builder::new().name("rp-stream".into()).spawn(move || {
            // Wake first: a resting console needs it, an awake one ignores it.
            if let Ok(c) = crate::ddp::credential(&k.regist_key) {
                if crate::ddp::probe(&host, Duration::from_millis(800)).map(|s| s.code == 620).unwrap_or(false) {
                    let _ = crate::ddp::wake(&host, c);
                    stage(&l, "waking");
                    let end = Instant::now() + Duration::from_secs(40);
                    while Instant::now() < end && !crate::ddp::probe(&host, Duration::from_secs(1)).map(|s| s.code == 200).unwrap_or(false) {}
                }
            }
            let r = run(&l, &host, &rk, &pk);
            l.playing.store(false, Ordering::Relaxed);
            let reason = match &r {
                Ok(()) => "stopped".to_string(),
                Err(e) => format!("{e:#}"),
            };
            if r.is_err() {
                *l.error.lock().unwrap() = Some(reason.clone());
                let _ = l.out.send(Arc::new(WsOut::Text(json!({"stage": "error", "code": "stream", "error": reason}).to_string())));
            } else {
                let _ = l.out.send(Arc::new(WsOut::Text(json!({"stage": "ended", "reason": reason}).to_string())));
            }
            *me.last_end.lock().unwrap() = Some(json!({"stage": "ended", "reason": reason, "frames": l.frames.load(Ordering::Relaxed), "audio_frames": l.audio_frames.load(Ordering::Relaxed)}));
            l.stop.store(true, Ordering::Relaxed);
            let mut g = me.live.lock().unwrap();
            if g.as_ref().map(|x| x.id) == Some(l.id) {
                *g = None;
            }
        }).expect("stream thread");
        Ok((live, true))
    }
}

fn stage(l: &Live, s: &str) {
    *l.stage.lock().unwrap() = s.to_string();
    let _ = l.out.send(Arc::new(WsOut::Text(json!({"stage": s}).to_string())));
}

fn record(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(1 + payload.len());
    v.push(kind);
    v.extend_from_slice(payload);
    v
}

/// The stream thread: open, then frames out and pad in until stopped.
fn run(l: &Live, host: &str, rk: &[u8; 16], pk: &[u8; 16]) -> anyhow::Result<()> {
    stage(l, "session");
    let mut s = Stream::open(host, rk, pk, &l.cfg)?;
    stage(l, "streaminfo");
    let header = s.started.resolutions.first().map(|r| r.2.clone()).unwrap_or_default();
    let vh = record(0, &header);
    let ah = record(3, &s.started.audio_header);
    *l.headers.lock().unwrap() = (Some(vh.clone()), Some(ah.clone()));
    let _ = l.out.send(Arc::new(WsOut::Bin(vh)));
    let _ = l.out.send(Arc::new(WsOut::Bin(ah)));
    let (mut va, mut aa) = (VideoAssembler::default(), AudioAssembler::default());
    let mut last_pad = PadState::default();
    let mut last_stats = Instant::now();
    let mut last_kf: Option<Instant> = None;
    let mut first = true;
    // Longest time between two turns of this loop (polls wait at most 5 ms): a large one means
    // this thread was held up, not the network.
    let (mut last_turn, mut loop_gap_max) = (Instant::now(), Duration::ZERO);
    loop {
        let now = Instant::now();
        loop_gap_max = loop_gap_max.max(now - last_turn);
        last_turn = now;
        if l.stop.load(Ordering::Relaxed) {
            s.takion.close();
            return Ok(());
        }
        if let Some(r) = s.ended.clone() {
            anyhow::bail!("the console ended the stream: {r}");
        }
        if s.takion.last_rx.elapsed() > Duration::from_secs(10) {
            anyhow::bail!("the console stopped sending");
        }
        // Pad: the page's merged with the API's (released when its hold ends).
        let api = {
            let mut g = l.api_pad.lock().unwrap();
            if g.1.map(|t| Instant::now() >= t).unwrap_or(false) {
                *g = (PadState::default(), None);
            }
            g.0
        };
        let pad = merge(*l.page_pad.lock().unwrap(), api);
        if pad != last_pad {
            s.set_pad(pad);
            last_pad = pad;
        }
        if l.keyframe.swap(false, Ordering::Relaxed) && last_kf.map(|t| t.elapsed() > Duration::from_millis(500)).unwrap_or(true) {
            s.request_keyframe()?;
            last_kf = Some(Instant::now());
        }
        let Some(p) = s.poll(Duration::from_millis(5))? else { continue };
        if p.is_video {
            for o in va.push(&p) {
                match o {
                    VideoOut::Frame { au, .. } => {
                        if first {
                            first = false;
                            l.playing.store(true, Ordering::Relaxed);
                            stage(l, "first_frame");
                        }
                        l.frames.fetch_add(1, Ordering::Relaxed);
                        let _ = l.out.send(Arc::new(WsOut::Bin(record(1, &au))));
                    }
                    VideoOut::Lost { from, to } => {
                        s.note_lost(to.wrapping_sub(from).wrapping_add(1));
                        l.keyframe.store(true, Ordering::Relaxed);
                    }
                }
            }
        } else if !p.is_haptics {
            for (idx, opus) in aa.push(&p) {
                l.audio_frames.fetch_add(1, Ordering::Relaxed);
                let mut b = Vec::with_capacity(3 + opus.len());
                b.push(4);
                b.extend_from_slice(&idx.to_be_bytes());
                b.extend_from_slice(&opus);
                let _ = l.out.send(Arc::new(WsOut::Bin(b)));
            }
        }
        if last_stats.elapsed() >= Duration::from_secs(1) {
            last_stats = Instant::now();
            let _ = l.out.send(Arc::new(WsOut::Text(json!({"stage": "stats", "stats": {"frames": va.stats.frames, "frames_lost": va.stats.dropped, "frames_rebuilt": va.stats.recovered, "audio_frames_total": aa.frames, "units": s.takion.av_received, "units_lost": 0, "rx_gap_max_ms": s.takion.rx_gap_max.as_millis() as u64, "loop_gap_max_ms": loop_gap_max.as_millis() as u64}}).to_string())));
            s.takion.rx_gap_max = Duration::ZERO;
            loop_gap_max = Duration::ZERO;
        }
    }
}

// ---- HTTP ----

pub fn router(e: Engine) -> Router {
    Router::new()
        .route("/api/version", get(|| async { Json(json!({"version": VERSION, "engine": "builtin"})) }))
        .route("/api/consoles", get(consoles))
        .route("/api/ps5/rp/session", get(session))
        .route("/api/ps5/rp/start", post(start))
        .route("/api/ps5/rp/stop", post(stop))
        .route("/api/ps5/rp/input", post(input))
        .route("/api/ps5/rp/input/release", post(release))
        .route("/api/ps5/rp/settings", post(settings))
        .route("/api/ps5/rp/controller", get(controller))
        .route("/api/ps5/rp/frame", get(frame))
        .route("/api/ps5/rp/live.es", get(live_es))
        .route("/api/ps5/power/wake", post(wake))
        .route("/api/ps5/power/pair", post(pair))
        .route("/api/payload/send", post(payload_send))
        .route("/api/ps5/rp/ws", get(ws))
        .fallback(|| async { err(StatusCode::NOT_FOUND, "not_in_builtin_engine", "the built-in engine does not do this (mods need PS5Upload's engine)") })
        .with_state(e)
}

async fn consoles(State(e): State<Engine>) -> Response {
    let s = match e.keys() {
        Ok(s) => s,
        Err(er) => return err(StatusCode::INTERNAL_SERVER_ERROR, "keys", er.to_string()),
    };
    let list: Vec<Value> = s.hosts().into_iter().map(|h| {
        let k = s.get(&h).unwrap();
        json!({"host": h, "id": h, "name": format!("PS5 ({h})"), "has_rp_credentials": true, "has_wake_credential": crate::ddp::credential(&k.regist_key).is_ok(),
               "rp_users": k.users.iter().map(|u| json!({"name": u.name, "chosen": true})).collect::<Vec<_>>()})
    }).collect();
    Json(json!({"consoles": list})).into_response()
}

fn session_json(e: &Engine) -> Value {
    match e.current() {
        Some(l) => json!({
            "host": l.host, "session": l.id, "playing": l.playing.load(Ordering::Relaxed), "attached": l.viewers.load(Ordering::Relaxed) > 0,
            "stage": *l.stage.lock().unwrap(), "passcode": false, "started_by": "api",
            "video": {"codec": if l.cfg.hevc { "h265" } else { "h264" }, "width": l.cfg.width, "height": l.cfg.height, "fps": l.cfg.fps, "bitrate_kbps": l.cfg.bitrate_kbps},
            "stats": {"frames": l.frames.load(Ordering::Relaxed), "audio_frames_total": l.audio_frames.load(Ordering::Relaxed)},
        }),
        None => json!({"host": null, "session": null, "last_end": *e.last_end.lock().unwrap()}),
    }
}

async fn session(State(e): State<Engine>) -> Json<Value> { Json(session_json(&e)) }

#[derive(Deserialize, Default)]
struct StartBody {
    host: String,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    codec: Option<String>,
    bitrate_kbps: Option<u32>,
    wait_s: Option<u64>,
}

fn cfg_of(b: &StartBody) -> StreamConfig {
    let codec = b.codec.as_deref().unwrap_or("h265");
    let (w, h) = (b.width.unwrap_or(1280), b.height.unwrap_or(720));
    let (w, h) = if h > 1080 { (1920, 1080) } else { (w, h) };
    StreamConfig { width: w, height: h, fps: if b.fps.unwrap_or(60) <= 30 { 30 } else { 60 }, bitrate_kbps: b.bitrate_kbps.unwrap_or(if h >= 1080 { 15000 } else { 10000 }), hevc: codec != "h264", hdr: codec == "h265_hdr" }
}

/// A failed start as the app reads it: "busy" (the console still holds its Remote Play slot:
/// 0x80108b10 IN_USE, or it closed the request unanswered) with a retry hint, or "other".
pub fn classify_start_error(msg: &str) -> (&'static str, Option<u64>) {
    let m = msg.to_ascii_lowercase();
    if m.contains("80108b10") || m.contains("in_use") || m.contains("in use") || m.contains("closed the connection") {
        ("busy", Some(10))
    } else {
        ("other", None)
    }
}

async fn start(State(e): State<Engine>, Json(b): Json<StartBody>) -> Response {
    let (l, started) = match e.start(&b.host, cfg_of(&b)) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let wait = Duration::from_secs(b.wait_s.unwrap_or(0).min(60));
    let end = Instant::now() + wait;
    while Instant::now() < end && !l.playing.load(Ordering::Relaxed) && l.error.lock().unwrap().is_none() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if let Some(er) = l.error.lock().unwrap().clone() {
        let (code, retry_s) = classify_start_error(&er);
        return (StatusCode::BAD_GATEWAY, Json(json!({"error": "start_failed", "message": er, "end": {"code": code, "retry_s": retry_s}}))).into_response();
    }
    Json(json!({"ok": true, "started": started, "host": l.host, "session": l.id, "playing": l.playing.load(Ordering::Relaxed), "passcode": false, "keep_alive_s": 600})).into_response()
}

async fn stop(State(e): State<Engine>) -> Response {
    match e.current() {
        Some(l) => {
            l.stop.store(true, Ordering::Relaxed);
            Json(json!({"ok": true})).into_response()
        }
        None => err(StatusCode::NOT_FOUND, "no_session", "nothing is streaming"),
    }
}

#[derive(Deserialize, Default)]
struct InputBody {
    #[serde(default)]
    buttons: Vec<String>,
    left: Option<[f32; 2]>,
    right: Option<[f32; 2]>,
    l2: Option<f32>,
    r2: Option<f32>,
    duration_ms: Option<u64>,
}

fn axis(v: f32) -> i16 { (v.clamp(-1.0, 1.0) * 32767.0) as i16 }

async fn input(State(e): State<Engine>, Json(b): Json<InputBody>) -> Response {
    let Some(l) = e.current() else { return err(StatusCode::NOT_FOUND, "no_session", "nothing is streaming") };
    let mut bits = 0;
    for n in &b.buttons {
        match button_bit(n) {
            Some(x) => bits |= x,
            None => return err(StatusCode::BAD_REQUEST, "bad_request", format!("unknown button {n}")),
        }
    }
    let p = PadState {
        buttons: bits,
        l2: (b.l2.unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8,
        r2: (b.r2.unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8,
        lx: b.left.map(|v| axis(v[0])).unwrap_or(0),
        ly: b.left.map(|v| axis(v[1])).unwrap_or(0),
        rx: b.right.map(|v| axis(v[0])).unwrap_or(0),
        ry: b.right.map(|v| axis(v[1])).unwrap_or(0),
    };
    let ms = b.duration_ms.unwrap_or(100).clamp(1, 5000);
    *l.api_pad.lock().unwrap() = (p, Some(Instant::now() + Duration::from_millis(ms)));
    Json(json!({"ok": true, "host": l.host, "session": l.id})).into_response()
}

async fn release(State(e): State<Engine>) -> Response {
    let Some(l) = e.current() else { return err(StatusCode::NOT_FOUND, "no_session", "nothing is streaming") };
    *l.api_pad.lock().unwrap() = (PadState::default(), None);
    Json(json!({"ok": true})).into_response()
}

async fn settings(State(e): State<Engine>, Json(b): Json<Value>) -> Response {
    let Some(l) = e.current() else { return err(StatusCode::NOT_FOUND, "no_session", "nothing is streaming") };
    if b.get("keyframe").and_then(Value::as_bool) == Some(true) {
        l.keyframe.store(true, Ordering::Relaxed);
    }
    Json(json!({"ok": true})).into_response()
}

async fn controller(State(e): State<Engine>) -> Response {
    let Some(l) = e.current() else { return Json(json!({"running": false})).into_response() };
    let page = *l.page_pad.lock().unwrap();
    let api = l.api_pad.lock().unwrap().0;
    let names = |p: PadState| ["cross", "circle", "square", "triangle", "left", "right", "up", "down", "l1", "r1", "l3", "r3", "options", "create", "touchpad", "ps"].iter().filter(|n| button_bit(n).map(|b| p.buttons & b != 0).unwrap_or(false)).collect::<Vec<_>>();
    let src = |name: &str, p: PadState| json!({"source": name, "state": {"pressed": names(p), "buttons": p.buttons, "l2": p.l2, "r2": p.r2, "lx": p.lx, "ly": p.ly, "rx": p.rx, "ry": p.ry}});
    Json(json!({"running": true, "host": l.host, "session": l.id, "sources": [src("page", page), src("automation", api)], "sent": src("sent", merge(page, api))})).into_response()
}

#[derive(Deserialize)]
struct FrameQ {
    format: Option<String>,
    max_width: Option<u32>,
}

/// A picture from the attached player page (it answers `{snapshot}` with binary kind 9).
async fn frame(State(e): State<Engine>, Query(q): Query<FrameQ>) -> Response {
    let Some(l) = e.current() else { return err(StatusCode::NOT_FOUND, "no_session", "nothing is streaming") };
    if l.viewers.load(Ordering::Relaxed) == 0 {
        return err(StatusCode::CONFLICT, "no_viewer", "no player shows the stream: use headless for frames without a window");
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    l.snapshots.lock().unwrap().insert(id, tx);
    let _ = l.out.send(Arc::new(WsOut::Text(json!({"snapshot": {"id": id, "format": q.format.clone().unwrap_or_else(|| "png".into()), "max_width": q.max_width}}).to_string())));
    let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(2), rx).await else {
        l.snapshots.lock().unwrap().remove(&id);
        return err(StatusCode::GATEWAY_TIMEOUT, "timeout", "the player did not answer");
    };
    // [9][u32 BE meta len][meta][image]
    if reply.len() < 5 {
        return err(StatusCode::BAD_GATEWAY, "page_error", "short snapshot");
    }
    let n = u32::from_be_bytes([reply[1], reply[2], reply[3], reply[4]]) as usize;
    let meta: Value = serde_json::from_slice(reply.get(5..5 + n).unwrap_or_default()).unwrap_or(Value::Null);
    if let Some(er) = meta.get("error").and_then(Value::as_str) {
        return err(StatusCode::SERVICE_UNAVAILABLE, er, "the player has no picture");
    }
    let img = reply[5 + n..].to_vec();
    let ct = if meta["format"] == "jpeg" { "image/jpeg" } else { "image/png" };
    let mut r = (StatusCode::OK, [(header::CONTENT_TYPE, ct)], img).into_response();
    let h = r.headers_mut();
    for (k, v) in [("x-frame-id", meta["frame_seq"].to_string()), ("x-frame-width", meta["width"].to_string()), ("x-frame-height", meta["height"].to_string()), ("x-frame-session", l.id.to_string())] {
        if let Ok(v) = v.parse() {
            h.insert(k, v);
        }
    }
    r
}

/// The raw elementary stream (Annex B) for ffmpeg: the codec header, then access units from the next keyframe.
async fn live_es(State(e): State<Engine>) -> Response {
    let Some(l) = e.current() else { return err(StatusCode::SERVICE_UNAVAILABLE, "no_session", "nothing is streaming") };
    let mut rx = l.out.subscribe();
    let header = l.headers.lock().unwrap().0.clone();
    l.keyframe.store(true, Ordering::Relaxed);
    let stream = async_stream(header, move |tx| async move {
        loop {
            match rx.recv().await {
                Ok(m) => {
                    if let WsOut::Bin(b) = &*m {
                        if (b[0] == 0 || b[0] == 1) && tx.send(Ok::<_, std::io::Error>(b[1..].to_vec())).await.is_err() {
                            return;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            }
        }
    });
    (StatusCode::OK, [(header::CONTENT_TYPE, if l.cfg.hevc { "video/h265" } else { "video/h264" })], stream).into_response()
}

fn async_stream<F, Fut>(first: Option<Vec<u8>>, f: F) -> Body
where
    F: FnOnce(tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    if let Some(h) = first {
        let _ = tx.try_send(Ok(h[1..].to_vec()));
    }
    tokio::spawn(f(tx));
    Body::from_stream(tokio_stream_from(rx))
}

fn tokio_stream_from(mut rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>) -> impl futures_core::Stream<Item = Result<Vec<u8>, std::io::Error>> {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

#[derive(Deserialize)]
struct PairBody {
    host: String,
    pin: Option<String>,
    account_id: Option<String>,
    user: Option<String>,
}

/// Pair: with nothing typed through our helper payload (jailbroken console), or with a PIN.
async fn pair(State(e): State<Engine>, Json(b): Json<PairBody>) -> Response {
    let host = b.host.clone();
    let r = tokio::task::spawn_blocking(move || -> anyhow::Result<(crate::keys::ConsoleKeys, String)> {
        match b.pin.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(pin) => {
                let pin: u32 = pin.parse().map_err(|_| anyhow::anyhow!("the PIN is 8 digits"))?;
                let acct = b.account_id.clone().ok_or_else(|| anyhow::anyhow!("pairing with a PIN needs the PSN account id"))?;
                let user = b.user.clone().unwrap_or_default();
                Ok((crate::pair::pair_with_pin(&b.host, pin, &acct, &user)?, user))
            }
            None => crate::pair::pair_auto(&b.host),
        }
    })
    .await;
    match r {
        Ok(Ok((keys, user))) => {
            let mut store = match e.keys() {
                Ok(s) => s,
                Err(er) => return err(StatusCode::INTERNAL_SERVER_ERROR, "keys", er.to_string()),
            };
            store.set(&host, keys);
            if let Err(er) = store.save() {
                return err(StatusCode::INTERNAL_SERVER_ERROR, "keys", er.to_string());
            }
            Json(json!({"ok": true, "host": host, "user": user})).into_response()
        }
        Ok(Err(er)) => err(StatusCode::BAD_GATEWAY, "pair_failed", format!("{er:#}")),
        Err(er) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", er.to_string()),
    }
}

#[derive(Deserialize)]
struct SendBody {
    host: String,
    path: Option<String>,
}

/// Send a payload file straight to the console's ELF loader (9021).
async fn payload_send(Json(b): Json<SendBody>) -> Response {
    let Some(path) = b.path else { return err(StatusCode::BAD_REQUEST, "bad_request", "the built-in engine sends a payload file (path); library payloads need PS5Upload") };
    let bytes = match tokio::fs::read(&path).await {
        Ok(v) => v,
        Err(er) => return err(StatusCode::BAD_REQUEST, "bad_path", format!("{path}: {er}")),
    };
    let host = b.host.clone();
    match tokio::task::spawn_blocking(move || crate::pair::send_elf(&host, &bytes)).await {
        Ok(Ok(())) => Json(json!({"ok": true, "sent": true, "via": "elfldr:9021"})).into_response(),
        Ok(Err(er)) => err(StatusCode::BAD_GATEWAY, "send_failed", format!("{er:#}")),
        Err(er) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", er.to_string()),
    }
}

#[derive(Deserialize)]
struct WakeBody {
    host: String,
}

async fn wake(State(e): State<Engine>, Json(b): Json<WakeBody>) -> Response {
    let s = match e.keys() {
        Ok(s) => s,
        Err(er) => return err(StatusCode::INTERNAL_SERVER_ERROR, "keys", er.to_string()),
    };
    let Some(c) = s.get(&b.host).and_then(|k| crate::ddp::credential(&k.regist_key).ok()) else {
        return err(StatusCode::CONFLICT, "no_credentials", "no wake credential for this console");
    };
    match crate::ddp::wake(&b.host, c) {
        Ok(()) => Json(json!({"ok": true, "sent": true})).into_response(),
        Err(er) => err(StatusCode::BAD_GATEWAY, "wake_failed", er.to_string()),
    }
}

async fn ws(State(e): State<Engine>, up: WebSocketUpgrade) -> Response {
    up.on_upgrade(move |socket| viewer(e, socket))
}

async fn viewer(e: Engine, mut sock: WebSocket) {
    // First message: what to show (and whether to start it).
    let Some(Ok(WsMsg::Text(first))) = sock.recv().await else { return };
    let v: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
    let host = v["host"].as_str().unwrap_or_default().to_string();
    let live = if v["attach_only"].as_bool() == Some(true) {
        match e.current().filter(|l| l.host == host) {
            Some(l) => l,
            None => {
                let _ = sock.send(WsMsg::Text(json!({"stage": "ended", "reason": "no session"}).to_string().into())).await;
                return;
            }
        }
    } else {
        let b = StartBody { host: host.clone(), width: v["width"].as_u64().map(|x| x as u32), height: v["height"].as_u64().map(|x| x as u32), fps: v["fps"].as_u64().map(|x| x as u32), codec: v["codec"].as_str().map(String::from), bitrate_kbps: v["bitrate_kbps"].as_u64().map(|x| x as u32), wait_s: None };
        match e.start(&host, cfg_of(&b)) {
            Ok((l, _)) => l,
            Err(_) => {
                let _ = sock.send(WsMsg::Text(json!({"stage": "error", "code": "busy"}).to_string().into())).await;
                return;
            }
        }
    };
    let mut rx = live.out.subscribe();
    live.viewers.fetch_add(1, Ordering::Relaxed);
    let (vh, ah) = live.headers.lock().unwrap().clone();
    for h in [vh, ah].into_iter().flatten() {
        let _ = sock.send(WsMsg::Binary(h.into())).await;
    }
    let _ = sock.send(WsMsg::Text(json!({"stage": *live.stage.lock().unwrap()}).to_string().into())).await;
    live.keyframe.store(true, Ordering::Relaxed);
    loop {
        tokio::select! {
            m = rx.recv() => match m {
                Ok(m) => {
                    let r = match &*m {
                        WsOut::Bin(b) => sock.send(WsMsg::Binary(b.clone().into())).await,
                        WsOut::Text(t) => sock.send(WsMsg::Text(t.clone().into())).await,
                    };
                    if r.is_err() { break; }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => { live.keyframe.store(true, Ordering::Relaxed); }
                Err(_) => break,
            },
            m = sock.recv() => match m {
                Some(Ok(WsMsg::Text(t))) => {
                    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                    if let Some(p) = v.get("pad").and_then(|p| serde_json::from_value::<PadState>(p.clone()).ok()) {
                        *live.page_pad.lock().unwrap() = p;
                    }
                    if v.get("keyframe").and_then(Value::as_bool) == Some(true) { live.keyframe.store(true, Ordering::Relaxed); }
                    if v.get("stop").and_then(Value::as_bool) == Some(true) { live.stop.store(true, Ordering::Relaxed); }
                    if let Some(p) = v.get("ping") { let _ = sock.send(WsMsg::Text(json!({"pong": p}).to_string().into())).await; }
                }
                Some(Ok(WsMsg::Binary(b))) => {
                    if b.first() == Some(&9) && b.len() >= 5 {
                        let n = u32::from_be_bytes([b[1], b[2], b[3], b[4]]) as usize;
                        let id = serde_json::from_slice::<Value>(b.get(5..5 + n).unwrap_or_default()).ok().and_then(|m| m["id"].as_u64());
                        if let Some(tx) = id.and_then(|id| live.snapshots.lock().unwrap().remove(&id)) {
                            let _ = tx.send(b.to_vec());
                        }
                    }
                }
                Some(Ok(_)) => {}
                _ => break,
            },
        }
    }
    live.viewers.fetch_sub(1, Ordering::Relaxed);
    // The page left: its buttons are let go.
    *live.page_pad.lock().unwrap() = PadState::default();
}

/// Serve the built-in engine on 127.0.0.1:`port` until the process ends.
pub async fn serve(e: Engine, port: u16) -> anyhow::Result<()> {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(l, router(e)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_ors_buttons_and_keeps_the_stronger() {
        let a = PadState { buttons: 1, lx: 100, l2: 10, ..Default::default() };
        let b = PadState { buttons: 2, lx: -3000, l2: 5, ..Default::default() };
        let m = merge(a, b);
        assert_eq!((m.buttons, m.lx, m.l2), (3, -3000, 10));
    }

    #[test]
    fn button_names_match_the_api() {
        assert_eq!(button_bit("cross"), Some(1));
        assert_eq!(button_bit("create"), Some(1 << 13));
        assert_eq!(button_bit("ps"), Some(1 << 15));
        assert_eq!(button_bit("x"), None);
    }

    #[test]
    fn stream_config_follows_the_request() {
        let c = cfg_of(&StartBody { host: "h".into(), width: Some(3840), height: Some(2160), fps: Some(30), codec: Some("h264".into()), ..Default::default() });
        assert_eq!((c.width, c.height, c.fps, c.hevc), (1920, 1080, 30, false));
        assert_eq!(cfg_of(&StartBody { host: "h".into(), ..Default::default() }).bitrate_kbps, 10000);
    }

    async fn serve_test(e: Engine) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, router(e)).await.unwrap() });
        format!("http://{a}")
    }

    #[test]
    fn in_use_is_busy_with_a_retry() {
        assert_eq!(classify_start_error("session init refused (HTTP 403): 80108b10"), ("busy", Some(10)));
        assert_eq!(classify_start_error("the console closed the connection without answering"), ("busy", Some(10)));
        assert_eq!(classify_start_error("control session refused (HTTP 403): bad key"), ("other", None));
    }

    #[tokio::test]
    async fn idle_session_and_unknown_console() {
        let dir = tempfile::tempdir().unwrap();
        let base = serve_test(Engine::new(dir.path().to_path_buf())).await;
        let c = reqwest::Client::new();
        let v: Value = c.get(format!("{base}/api/ps5/rp/session")).send().await.unwrap().json().await.unwrap();
        assert!(v["host"].is_null());
        let r = c.post(format!("{base}/api/ps5/rp/start")).json(&json!({"host": "10.9.9.9"})).send().await.unwrap();
        assert_eq!(r.status(), 409);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"], "no_credentials");
        let r = c.post(format!("{base}/api/ps5/rp/input")).json(&json!({"buttons": ["cross"]})).send().await.unwrap();
        assert_eq!(r.status(), 404);
        let v: Value = c.get(format!("{base}/api/version")).send().await.unwrap().json().await.unwrap();
        assert_eq!(v["engine"], "builtin");
    }
}
