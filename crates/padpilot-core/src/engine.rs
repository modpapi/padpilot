//! The PS5Upload engine: its HTTP API (Remote Play, payloads, cheats) and keeping it running.

use std::path::{Path, PathBuf};
use std::time::Duration;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// An engine answer that was not a success, or no answer at all (`engine_down`, 503).
#[derive(Debug, Clone, PartialEq)]
pub struct EngineError {
    pub status: u16,
    pub code: String,
    pub body: Value,
}

impl EngineError {
    fn down(detail: impl std::fmt::Display) -> EngineError {
        EngineError { status: 503, code: "engine_down".into(), body: json!({"message": detail.to_string()}) }
    }
    /// How long the engine says to wait (a console still holding its slot).
    pub fn retry_s(&self) -> Option<u64> {
        self.body.get("retry_s").or_else(|| self.body.get("end").and_then(|e| e.get("retry_s"))).and_then(Value::as_u64)
    }
    pub fn message(&self) -> String {
        self.body.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| self.body.to_string())
    }
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "engine {}: {} ({})", self.status, self.code, self.body)
    }
}
impl std::error::Error for EngineError {}

pub type EResult<T> = Result<T, EngineError>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StartReq {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_alive_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InputReq {
    pub host: String,
    pub session: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub l2: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r2: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

/// A picture from the stream.
pub struct Frame {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub frame_id: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone)]
pub struct Engine {
    base: String,
    http: reqwest::Client,
}

impl Engine {
    pub fn new(base: &str) -> Engine {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(75))
            .connect_timeout(Duration::from_secs(2))
            .no_proxy()
            .build()
            .expect("http client");
        Engine { base: base.trim_end_matches('/').to_string(), http }
    }

    pub fn base(&self) -> &str { &self.base }

    async fn answer(resp: Result<reqwest::Response, reqwest::Error>) -> EResult<Value> {
        let resp = resp.map_err(EngineError::down)?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(EngineError::down)?;
        let body: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"message": text}));
        if (200..300).contains(&status) {
            Ok(body)
        } else {
            let code = body.get("code").and_then(Value::as_str)
                .filter(|_| body.get("error").and_then(Value::as_str).map(|e| e.contains(' ')).unwrap_or(false))
                .or_else(|| body.get("error").and_then(Value::as_str))
                .unwrap_or("engine_error")
                .to_string();
            Err(EngineError { status, code, body })
        }
    }

    /// GET a path (with its query) on the engine.
    pub async fn get(&self, path_and_query: &str) -> EResult<Value> {
        Self::answer(self.http.get(format!("{}{}", self.base, path_and_query)).send().await).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> EResult<Value> {
        Self::answer(self.http.post(format!("{}{}", self.base, path)).json(body).send().await).await
    }

    pub async fn version(&self) -> EResult<String> {
        let v = self.get("/api/version").await?;
        Ok(v.get("version").and_then(Value::as_str).unwrap_or("?").to_string())
    }

    pub async fn consoles(&self) -> EResult<Value> { self.get("/api/consoles").await }

    /// The stream now, without counting as use (`passive=1`).
    pub async fn session(&self) -> EResult<Value> { self.get("/api/ps5/rp/session?passive=1").await }

    pub async fn start(&self, req: &StartReq) -> EResult<Value> {
        self.post("/api/ps5/rp/start", &serde_json::to_value(req).unwrap()).await
    }

    pub async fn stop(&self, host: &str, session: Option<u64>) -> EResult<Value> {
        self.post("/api/ps5/rp/stop", &json!({"host": host, "session": session})).await
    }

    pub async fn input(&self, req: &InputReq) -> EResult<Value> {
        self.post("/api/ps5/rp/input", &serde_json::to_value(req).unwrap()).await
    }

    pub async fn release(&self, host: &str, session: u64) -> EResult<Value> {
        self.post("/api/ps5/rp/input/release", &json!({"host": host, "session": session})).await
    }

    pub async fn passcode(&self, host: &str, session: u64, digits: &str) -> EResult<Value> {
        self.post("/api/ps5/rp/passcode", &json!({"host": host, "session": session, "digits": digits})).await
    }

    pub async fn keyframe(&self, host: &str, session: u64) -> EResult<Value> {
        self.post("/api/ps5/rp/settings", &json!({"host": host, "session": session, "keyframe": true})).await
    }

    pub async fn frame(&self, host: &str, session: u64, format: &str, max_width: Option<u32>) -> EResult<Frame> {
        let mut url = format!("{}/api/ps5/rp/frame?host={}&session={}&format={}", self.base, enc(host), session, enc(format));
        if let Some(w) = max_width {
            url.push_str(&format!("&max_width={w}"));
        }
        let resp = self.http.get(url).send().await.map_err(EngineError::down)?;
        if !resp.status().is_success() {
            return Self::answer(Ok(resp)).await.map(|_| unreachable!());
        }
        let h = resp.headers().clone();
        let hs = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
        let bytes = resp.bytes().await.map_err(EngineError::down)?.to_vec();
        Ok(Frame {
            bytes,
            content_type: hs("content-type").unwrap_or_else(|| "image/png".into()),
            frame_id: hs("x-frame-id"),
            width: hs("x-frame-width").and_then(|v| v.parse().ok()),
            height: hs("x-frame-height").and_then(|v| v.parse().ok()),
        })
    }

    pub async fn wake(&self, host: &str) -> EResult<Value> {
        self.post("/api/ps5/power/wake", &json!({"host": host})).await
    }

    // Mods.
    pub async fn payloads(&self, host: &str) -> EResult<Value> { self.get(&format!("/api/ps5/pldmgr?host={}", enc(host))).await }
    pub async fn payload_send(&self, host: &str, payload_id: Option<&str>, path: Option<&str>) -> EResult<Value> {
        self.post("/api/payload/send", &json!({"host": host, "payload_id": payload_id, "path": path})).await
    }
    pub async fn payload_library(&self) -> EResult<Value> { self.get("/api/payloads").await }
    pub async fn cheats(&self, host: &str) -> EResult<Value> { self.get(&format!("/api/ps5/cheats/list?addr={}", enc(host))).await }
    pub async fn cheats_get(&self, host: &str, title_id: &str) -> EResult<Value> {
        self.get(&format!("/api/ps5/cheats/get?addr={}&title_id={}", enc(host), enc(title_id))).await
    }
    pub async fn cheat_toggle(&self, host: &str, title_id: &str, index: i32, on: bool) -> EResult<Value> {
        self.post("/api/ps5/cheats/toggle", &json!({"addr": host, "title_id": title_id, "index": index, "on": on})).await
    }
}

/// Percent-encode a query value.
pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnsureOutcome {
    AlreadyUp,
    Started,
    /// No engine executable found to start.
    Missing,
    /// Started, but it never answered.
    NoAnswer,
}

pub struct Supervisor;

impl Supervisor {
    /// Where the PS5Upload app keeps its engine.
    pub fn default_exe() -> Option<PathBuf> {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        let p = local.join("com.phantomptr.ps5upload").join("engine").join("ps5upload-engine.exe");
        p.exists().then_some(p)
    }

    /// The engine answers, or is started from `exe` (else the usual place) and waited for.
    pub async fn ensure(engine: &Engine, exe: Option<&Path>) -> EnsureOutcome {
        if engine.version().await.is_ok() {
            return EnsureOutcome::AlreadyUp;
        }
        let exe = match exe.map(Path::to_path_buf).or_else(Self::default_exe) {
            Some(p) if p.exists() => p,
            _ => return EnsureOutcome::Missing,
        };
        let mut cmd = std::process::Command::new(&exe);
        if let Some(port) = engine.base.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) {
            cmd.env("PS5UPLOAD_ENGINE_PORT", port.to_string());
        }
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
        }
        if cmd.spawn().is_err() {
            return EnsureOutcome::Missing;
        }
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if engine.version().await.is_ok() {
                return EnsureOutcome::Started;
            }
        }
        EnsureOutcome::NoAnswer
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::{get, post}, Json, Router, http::StatusCode};
    use serde_json::json;

    async fn mock() -> String {
        let app = Router::new()
            .route("/api/version", get(|| async { Json(json!({"version": "12.6.38"})) }))
            .route("/api/ps5/rp/start", post(|| async {
                (StatusCode::CONFLICT, Json(json!({"error": "busy", "retry_s": 12})))
            }))
            .route("/api/ps5/rp/input", post(|Json(b): Json<serde_json::Value>| async move {
                Json(json!({"ok": true, "echo": b}))
            }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn version_ok() {
        let e = Engine::new(&mock().await);
        assert_eq!(e.version().await.unwrap(), "12.6.38");
    }

    #[tokio::test]
    async fn start_maps_409_to_error_code() {
        let e = Engine::new(&mock().await);
        let err = e.start(&StartReq { host: "1.2.3.4".into(), ..Default::default() }).await.unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "busy");
        assert_eq!(err.retry_s(), Some(12));
    }

    #[test]
    fn retry_s_is_read_from_end_too() {
        let e = EngineError { status: 502, code: "start_failed".into(), body: json!({"error": "start_failed", "end": {"code": "busy", "retry_s": 9}}) };
        assert_eq!(e.retry_s(), Some(9));
    }

    #[tokio::test]
    async fn input_sends_engine_shape() {
        let e = Engine::new(&mock().await);
        let r = e.input(&InputReq { host: "h".into(), session: 3, buttons: vec!["cross".into()], duration_ms: Some(150), ..Default::default() }).await.unwrap();
        assert_eq!(r["echo"], json!({"host": "h", "session": 3, "buttons": ["cross"], "duration_ms": 150}));
    }

    #[tokio::test]
    async fn down_engine_is_engine_down() {
        let e = Engine::new("http://127.0.0.1:1");
        let err = e.version().await.unwrap_err();
        assert_eq!(err.code, "engine_down");
        assert_eq!(err.status, 503);
    }

    #[tokio::test]
    async fn ensure_reports_missing_exe() {
        let e = Engine::new("http://127.0.0.1:1");
        let out = Supervisor::ensure(&e, Some(std::path::Path::new("Z:/nope/ps5upload-engine.exe"))).await;
        assert_eq!(out, EnsureOutcome::Missing);
    }
}

