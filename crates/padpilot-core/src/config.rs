use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};

/// Where the player goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DisplayPref {
    /// The display the window is on now (or the primary one).
    Current,
    /// A monitor by its GDI device name (`\\.\DISPLAY2`).
    Named { name: String },
    /// A Parsec virtual display at this mode, created if missing.
    Virtual { width: u32, height: u32, hz: u32 },
}

impl Default for DisplayPref {
    fn default() -> Self { DisplayPref::Current }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The console's address (or its name on the engine's list).
    pub console: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// `h264`, `h265` or `h265_hdr`.
    pub codec: String,
    pub bitrate_kbps: Option<u32>,
    /// Bring everything up by itself and keep it up.
    pub unattended: bool,
    /// Start the app (in unattended mode if set) when the user logs on.
    pub autostart: bool,
    pub display: DisplayPref,
    pub fullscreen: bool,
    pub api_port: u16,
    /// Bearer token for the agent API.
    pub token: String,
    pub engine_url: String,
    /// The engine executable, when not at its usual place.
    pub engine_exe: Option<PathBuf>,
    /// Stick dead zone, 0–1.
    pub deadzone: f32,
    pub low_latency: bool,
    /// No player window: the picture is decoded by ffmpeg for agents only.
    pub headless: bool,
    /// Headless pictures per second and width.
    pub headless_fps: u32,
    pub headless_width: u32,
    /// ffmpeg for headless, when not PS5Upload's own or on PATH.
    pub ffmpeg: Option<PathBuf>,
    /// "builtin" (our own Remote Play engine) or "ps5upload" (PS5Upload's, at engine_url).
    pub engine: String,
    /// Where the built-in engine listens.
    pub builtin_port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            console: None,
            width: 1920,
            height: 1080,
            fps: 60,
            codec: "h265".into(),
            bitrate_kbps: None,
            unattended: false,
            autostart: false,
            display: DisplayPref::Current,
            fullscreen: true,
            api_port: 19210,
            token: String::new(),
            engine_url: "http://127.0.0.1:19113".into(),
            engine_exe: None,
            deadzone: 0.08,
            low_latency: true,
            headless: false,
            headless_fps: 10,
            headless_width: 1280,
            ffmpeg: None,
            engine: "builtin".into(),
            builtin_port: 19114,
        }
    }
}

pub fn new_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `%APPDATA%\padpilot` (or `$HOME/.config/padpilot`).
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("PADPILOT_HOME") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("padpilot");
    // Settings, pairings and payloads from before the rename (the project was "ps5-remote-host").
    let legacy = base.join("ps5-remote-host");
    if !dir.exists() && legacy.is_dir() {
        let _ = std::fs::rename(&legacy, &dir);
    }
    dir
}

pub fn config_path() -> PathBuf { data_dir().join("config.json") }
pub fn events_path() -> PathBuf { data_dir().join("events.jsonl") }

impl Config {
    pub fn builtin(&self) -> bool { self.engine != "ps5upload" }

    /// The Remote Play engine's URL: ours, or PS5Upload's.
    pub fn rp_engine_url(&self) -> String {
        if self.builtin() { format!("http://127.0.0.1:{}", self.builtin_port) } else { self.engine_url.clone() }
    }

    /// Read the config, or make (and write) a default one with a fresh token.
    pub fn load_or_default(path: &Path) -> anyhow::Result<Config> {
        let mut c: Config = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e.into()),
        };
        if c.token.is_empty() {
            c.token = new_token();
            c.save(path)?;
        }
        Ok(c)
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_have_token() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let c = Config::load_or_default(&p).unwrap();
        assert_eq!(c.token.len(), 32);
        assert!(c.token.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_eq!((c.width, c.height, c.fps), (1920, 1080, 60));
        assert_eq!(c.api_port, 19210);
        assert_eq!(c.engine_url, "http://127.0.0.1:19113");
        assert!(p.exists(), "a new config is written so the token is stable");
        let again = Config::load_or_default(&p).unwrap();
        assert_eq!(again.token, c.token);
    }

    #[test]
    fn config_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("config.json");
        let mut c = Config::load_or_default(&p).unwrap();
        c.console = Some("192.0.2.10".into());
        c.unattended = true;
        c.display = DisplayPref::Virtual { width: 2560, height: 1440, hz: 60 };
        c.save(&p).unwrap();
        let back = Config::load_or_default(&p).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn config_tolerates_missing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, r#"{"console":"10.0.0.2","token":"abc"}"#).unwrap();
        let c = Config::load_or_default(&p).unwrap();
        assert_eq!(c.console.as_deref(), Some("10.0.0.2"));
        assert_eq!(c.token, "abc");
        assert_eq!(c.fps, 60);
    }
}

