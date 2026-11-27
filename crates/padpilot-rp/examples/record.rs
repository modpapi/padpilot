//! `cargo run -p padpilot-rp --example record -- <host> <seconds> <out.hevc>`: our engine's frames to a file.
use std::io::Write;
use std::time::{Duration, Instant};
use padpilot_rp::frames::{AudioAssembler, VideoAssembler, VideoOut};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let host = a.get(1).cloned().unwrap_or_else(|| "192.0.2.10".into());
    let secs: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(5);
    let out = a.get(3).cloned().unwrap_or_else(|| "out.hevc".into());
    let store = padpilot_rp::keys::KeyStore::open(&std::env::temp_dir().join("padpilot-rp-keys"))?;
    let k = store.get(&host).ok_or_else(|| anyhow::anyhow!("no keys"))?;
    let mut s = padpilot_rp::stream::Stream::open(&host, &padpilot_rp::session::hex16(&k.regist_key)?, &padpilot_rp::session::hex16(&k.rp_key)?, &Default::default())?;
    let header = s.started.resolutions[0].2.clone();
    println!("video header {} bytes, starts {:02x?}, ends {:02x?}", header.len(), &header[..8.min(header.len())], &header[header.len().saturating_sub(8)..]);
    let mut f = std::fs::File::create(&out)?;
    f.write_all(&header)?;
    let (mut va, mut aa) = (VideoAssembler::default(), AudioAssembler::default());
    let (mut lost, mut opus) = (0, 0);
    let t0 = Instant::now();
    let (mut pressed, mut released) = (false, false);
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if !pressed && t0.elapsed() > Duration::from_secs(2) { s.set_pad(padpilot_rp::feedback::PadState { buttons: padpilot_rp::feedback::button::DOWN, ..Default::default() }); pressed = true; println!("pressed DOWN at {} ms", t0.elapsed().as_millis()); }
        if pressed && !released && t0.elapsed() > Duration::from_millis(2150) { s.set_pad(Default::default()); released = true; }
        if let Some(p) = s.poll(Duration::from_millis(10))? {
            if p.is_video {
                for o in va.push(&p) {
                    match o { VideoOut::Frame { au, .. } => f.write_all(&au)?, VideoOut::Lost { .. } => { lost += 1; s.request_keyframe()?; } }
                }
            } else {
                opus += aa.push(&p).len();
            }
        }
    }
    println!("{secs} s: {} frames ({} rebuilt by FEC), {lost} lost, {opus} opus frames -> {out}", va.stats.frames, va.stats.recovered);
    Ok(())
}
