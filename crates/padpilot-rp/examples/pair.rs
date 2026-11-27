//! `cargo run -p padpilot-rp --example pair -- <host> <store dir>`: pair with nothing typed, then stream with the new keys.
use std::time::{Duration, Instant};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let host = a.get(1).cloned().unwrap_or_else(|| "192.0.2.10".into());
    let dir = std::path::PathBuf::from(a.get(2).cloned().unwrap_or_else(|| std::env::temp_dir().join("padpilot-pair-test").display().to_string()));
    let t = Instant::now();
    let (keys, user) = padpilot_rp::pair::pair_auto(&host)?;
    println!("paired as {user:?} in {} ms: regist_key {} hex, rp_key {} hex", t.elapsed().as_millis(), keys.regist_key.len(), keys.rp_key.len());
    let mut store = padpilot_rp::keys::KeyStore::open(&dir)?;
    store.set(&host, keys.clone());
    store.save()?;
    std::thread::sleep(Duration::from_secs(2));
    let mut s = padpilot_rp::stream::Stream::open(&host, &padpilot_rp::session::hex16(&keys.regist_key)?, &padpilot_rp::session::hex16(&keys.rp_key)?, &Default::default())?;
    let mut frames = 0;
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end { if let Some(p) = s.poll(Duration::from_millis(50))? { if p.is_video { frames += 1; } } }
    println!("streamed with the new keys: {frames} video packets in 4 s");
    Ok(())
}
