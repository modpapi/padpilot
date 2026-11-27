//! Headless viewing for agents: the engine's live feed (MPEG-TS) decoded by ffmpeg into JPEGs,
//! the newest kept in memory. No window, no display, no GPU decoder needed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

/// Cuts a byte stream of concatenated JPEGs (ffmpeg's image2pipe) into whole images.
#[derive(Default)]
pub struct JpegSplitter {
    buf: Vec<u8>,
}

fn find2(b: &[u8], from: usize, x: u8, y: u8) -> Option<usize> {
    (from..b.len().saturating_sub(1)).find(|&i| b[i] == x && b[i + 1] == y)
}

impl JpegSplitter {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        loop {
            let Some(soi) = find2(&self.buf, 0, 0xFF, 0xD8) else {
                // Keep a trailing 0xFF: it may start the next SOI.
                let keep = usize::from(self.buf.last() == Some(&0xFF));
                self.buf.drain(..self.buf.len() - keep);
                return out;
            };
            if soi > 0 {
                self.buf.drain(..soi);
            }
            match find2(&self.buf, 2, 0xFF, 0xD9) {
                Some(eoi) => {
                    out.push(self.buf[..eoi + 2].to_vec());
                    self.buf.drain(..eoi + 2);
                }
                None => {
                    // A runaway frame (not JPEG data): start over rather than grow for ever.
                    if self.buf.len() > 32 << 20 {
                        self.buf.clear();
                    }
                    return out;
                }
            }
        }
    }
}

/// Width and height from a JPEG's SOF marker.
pub fn jpeg_size(j: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < j.len() {
        if j[i] != 0xFF {
            return None;
        }
        let m = j[i + 1];
        let len = u16::from_be_bytes([j[i + 2], j[i + 3]]) as usize;
        if (0xC0..=0xCF).contains(&m) && m != 0xC4 && m != 0xC8 && m != 0xCC {
            let h = u16::from_be_bytes([j[i + 5], j[i + 6]]) as u32;
            let w = u16::from_be_bytes([j[i + 7], j[i + 8]]) as u32;
            return Some((w, h));
        }
        if m == 0xDA || m == 0xD9 {
            return None;
        }
        i += 2 + len;
    }
    None
}

/// Where the stream comes from: a URL and its container/codec for ffmpeg (`mpegts`, `hevc`, `h264`).
#[derive(Debug, Clone)]
pub struct Input {
    pub url: String,
    pub format: &'static str,
}

/// ffmpeg reading the live feed, writing `fps` JPEGs a second `width` wide to stdout.
pub fn ffmpeg_args(input: &Input, fps: u32, width: u32) -> Vec<String> {
    let url = input.url.clone();
    [
        "-hide_banner", "-loglevel", "error", "-nostdin",
        "-fflags", "nobuffer", "-flags", "low_delay", "-probesize", "65536", "-analyzeduration", "500000",
        "-f", input.format, "-i", &url,
        "-an", "-vf", &format!("fps={fps},scale={width}:-2"), "-flush_packets", "1",
        "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "4", "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// `<data>/tools/<ffmpeg-version>/bin/ffmpeg[.exe]`, the newest version there.
pub fn ffmpeg_in_data_dir(data: &Path) -> Option<PathBuf> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut found: Vec<PathBuf> = std::fs::read_dir(data.join("tools"))
        .ok()?
        .flatten()
        .map(|e| e.path().join("bin").join(exe))
        .filter(|p| p.exists())
        .collect();
    found.sort();
    found.pop()
}

/// The ffmpeg to use: the config's, `PS5UPLOAD_FFMPEG`, PS5Upload's own (installed for Go live),
/// or one on PATH.
pub fn find_ffmpeg(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured.filter(|p| p.exists()) {
        return Some(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("PS5UPLOAD_FFMPEG").map(PathBuf::from).filter(|p| p.exists()) {
        return Some(p);
    }
    // PS5Upload's data folder: PS5UPLOAD_DATA_DIR, else ~/.ps5upload (its remote::store::data_dir).
    let data = std::env::var_os("PS5UPLOAD_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(|h| PathBuf::from(h).join(".ps5upload")));
    if let Some(p) = data.and_then(|d| ffmpeg_in_data_dir(&d)) {
        return Some(p);
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(exe)).find(|p| p.exists()))
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct HeadlessStatus {
    pub running: bool,
    pub host: Option<String>,
    pub frames: u64,
    pub width: u32,
    pub height: u32,
    /// Age of the newest picture.
    pub age_ms: Option<u64>,
    pub fps: u32,
    pub ffmpeg: Option<String>,
    pub error: Option<String>,
    pub restarts: u32,
}

struct State {
    seq: u64,
    jpeg: Option<Arc<Vec<u8>>>,
    at: Option<Instant>,
    size: (u32, u32),
    status: HeadlessStatus,
}

/// The headless viewer. Cheap to clone; stops when `stop` is called (or every clone is dropped).
#[derive(Clone)]
pub struct Headless {
    st: Arc<(Mutex<State>, Condvar)>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Headless {
    /// A viewer that runs nothing (frames can be stored by hand: tests).
    pub fn idle() -> Headless {
        Headless {
            st: Arc::new((Mutex::new(State { seq: 0, jpeg: None, at: None, size: (0, 0), status: HeadlessStatus::default() }), Condvar::new())),
            stop: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(None)),
        }
    }

    /// Start reading `host`'s live feed through `ffmpeg`, restarting it whenever it ends.
    pub fn start(ffmpeg: PathBuf, input: Input, host: String, fps: u32, width: u32) -> Headless {
        let h = Headless::idle();
        {
            let mut g = h.st.0.lock().unwrap();
            g.status.running = true;
            g.status.host = Some(host.clone());
            g.status.fps = fps;
            g.status.ffmpeg = Some(ffmpeg.display().to_string());
        }
        let me = h.clone();
        std::thread::Builder::new()
            .name("headless".into())
            .spawn(move || me.run(ffmpeg, input, fps, width))
            .expect("headless thread");
        h
    }

    fn run(&self, ffmpeg: PathBuf, input: Input, fps: u32, width: u32) {
        let mut wait = Duration::from_millis(500);
        while !self.stop.load(Ordering::Relaxed) {
            let mut cmd = Command::new(&ffmpeg);
            cmd.args(ffmpeg_args(&input, fps, width)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let started = Instant::now();
            match cmd.spawn() {
                Err(e) => self.set_error(format!("ffmpeg did not start: {e}")),
                Ok(mut child) => {
                    let mut out = child.stdout.take().unwrap();
                    let mut err = child.stderr.take().unwrap();
                    *self.child.lock().unwrap() = Some(child);
                    let errs = std::thread::spawn(move || {
                        let mut s = String::new();
                        let _ = err.read_to_string(&mut s);
                        s
                    });
                    let mut split = JpegSplitter::default();
                    let mut buf = vec![0u8; 256 * 1024];
                    loop {
                        match out.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                for j in split.push(&buf[..n]) {
                                    self.store(j);
                                }
                            }
                        }
                    }
                    if let Some(mut c) = self.child.lock().unwrap().take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    let msg = errs.join().unwrap_or_default();
                    if !self.stop.load(Ordering::Relaxed) {
                        let line = msg.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("the live feed ended").to_string();
                        self.set_error(line);
                    }
                }
            }
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            // A feed that ran a while: try again soon (a new session); one that failed at once: back off.
            wait = if started.elapsed() > Duration::from_secs(10) { Duration::from_millis(500) } else { (wait * 2).min(Duration::from_secs(5)) };
            self.st.0.lock().unwrap().status.restarts += 1;
            std::thread::sleep(wait);
        }
        self.st.0.lock().unwrap().status.running = false;
    }

    fn set_error(&self, e: String) {
        self.st.0.lock().unwrap().status.error = Some(e);
    }

    /// Keep `jpeg` as the newest picture.
    pub fn store(&self, jpeg: Vec<u8>) {
        let (m, cv) = &*self.st;
        let mut g = m.lock().unwrap();
        if let Some(s) = jpeg_size(&jpeg) {
            g.size = s;
        }
        g.seq += 1;
        g.jpeg = Some(Arc::new(jpeg));
        g.at = Some(Instant::now());
        g.status.error = None;
        cv.notify_all();
    }

    /// The newest picture: (sequence number, JPEG).
    pub fn latest(&self) -> Option<(u64, Arc<Vec<u8>>)> {
        let g = self.st.0.lock().unwrap();
        g.jpeg.clone().map(|j| (g.seq, j))
    }

    /// A picture newer than `seq`, waiting up to `wait` for it.
    pub fn newer_than(&self, seq: u64, wait: Duration) -> Option<(u64, Arc<Vec<u8>>)> {
        let (m, cv) = &*self.st;
        let g = m.lock().unwrap();
        let (g, _) = cv.wait_timeout_while(g, wait, |s| s.seq <= seq).unwrap();
        (g.seq > seq).then(|| (g.seq, g.jpeg.clone().unwrap()))
    }

    /// A picture came within `ms`.
    pub fn fresh(&self, ms: u64) -> bool {
        self.st.0.lock().unwrap().at.map(|t| t.elapsed() < Duration::from_millis(ms)).unwrap_or(false)
    }

    pub fn host(&self) -> Option<String> { self.st.0.lock().unwrap().status.host.clone() }

    pub fn status(&self) -> HeadlessStatus {
        let g = self.st.0.lock().unwrap();
        let mut s = g.status.clone();
        s.frames = g.seq;
        s.width = g.size.0;
        s.height = g.size.1;
        s.age_ms = g.at.map(|t| t.elapsed().as_millis() as u64);
        s
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u16, h: u16, fill: u8) -> Vec<u8> {
        // SOI, APP0 stub, SOF0 with size, some data, EOI.
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        v.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        v.extend_from_slice(&[0xFF, 0xDA, fill, fill, 0xFF, 0x00, fill]);
        v.extend_from_slice(&[0xFF, 0xD9]);
        v
    }

    #[test]
    fn splits_concatenated_jpegs_across_chunks() {
        let a = jpeg(1280, 720, 1);
        let b = jpeg(640, 360, 2);
        let all: Vec<u8> = a.iter().chain(b.iter()).copied().collect();
        let mut s = JpegSplitter::default();
        let mut out = Vec::new();
        for chunk in all.chunks(5) {
            out.extend(s.push(chunk));
        }
        assert_eq!(out, vec![a, b]);
    }

    #[test]
    fn skips_garbage_before_a_frame() {
        let a = jpeg(16, 16, 3);
        let mut s = JpegSplitter::default();
        let mut input = vec![1, 2, 3, 0xFF, 0x00];
        input.extend_from_slice(&a);
        assert_eq!(s.push(&input), vec![a]);
    }

    #[test]
    fn reads_size_from_sof() {
        assert_eq!(jpeg_size(&jpeg(1920, 1080, 0)), Some((1920, 1080)));
        assert_eq!(jpeg_size(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
    }

    #[test]
    fn ffmpeg_args_ask_for_jpegs_on_stdout() {
        let a = ffmpeg_args(&Input { url: "http://127.0.0.1:19113/api/ps5/rp/live.ts?addr=192.0.2.10".into(), format: "mpegts" }, 10, 1280);
        let s = a.join(" ");
        assert!(s.contains("-i http://127.0.0.1:19113/api/ps5/rp/live.ts?addr=192.0.2.10"));
        assert!(s.contains("fps=10,scale=1280:-2"));
        assert!(s.ends_with("-f image2pipe -c:v mjpeg -q:v 4 -"));
    }

    #[test]
    fn finds_ps5upload_ffmpeg_in_its_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
        let bin = dir.path().join("tools").join("ffmpeg-9.0.2").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(exe), b"x").unwrap();
        assert_eq!(ffmpeg_in_data_dir(dir.path()), Some(bin.join(exe)));
        assert_eq!(ffmpeg_in_data_dir(&dir.path().join("none")), None);
    }

    #[test]
    fn latest_waits_for_newer() {
        let h = Headless::idle();
        h.store(vec![0xFF, 0xD8, 0xFF, 0xD9]);
        let (seq, _) = h.latest().unwrap();
        assert_eq!(seq, 1);
        assert!(h.newer_than(seq, std::time::Duration::from_millis(50)).is_none());
        h.store(vec![0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(h.newer_than(seq, std::time::Duration::from_millis(50)).unwrap().0, 2);
    }
}

