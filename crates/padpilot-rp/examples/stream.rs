//! `cargo run -p padpilot-rp --example stream -- <host> [seconds]`: our own engine, live, up to AV packets.
use std::time::{Duration, Instant};
fn main() -> anyhow::Result<()> {
    let host = std::env::args().nth(1).unwrap_or_else(|| "192.0.2.10".into());
    let secs: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(8);
    let store = padpilot_rp::keys::KeyStore::open(&std::env::temp_dir().join("padpilot-rp-keys"))?;
    let k = store.get(&host).ok_or_else(|| anyhow::anyhow!("no keys for {host}"))?;
    let (rk, pk) = (padpilot_rp::session::hex16(&k.regist_key)?, padpilot_rp::session::hex16(&k.rp_key)?);
    let t = Instant::now();
    let mut s = padpilot_rp::stream::Stream::open(&host, &rk, &pk, &Default::default())?;
    println!("STREAMINFO in {} ms: resolutions {:?}, audio header {} bytes", t.elapsed().as_millis(), s.started.resolutions.iter().map(|r| (r.0, r.1, r.2.len())).collect::<Vec<_>>(), s.started.audio_header.len());
    let (mut v, mut a, mut bytes, mut frames) = (0u64, 0u64, 0u64, std::collections::BTreeSet::new());
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end && s.ended.is_none() {
        if let Some(p) = s.poll(Duration::from_millis(100))? {
            bytes += p.data.len() as u64;
            if p.is_video { v += 1; frames.insert(p.frame_index); } else { a += 1; }
        }
    }
    println!("{secs} s: {v} video packets ({} frames), {a} audio packets, {} KB, bad MAC {}, ended: {:?}", frames.len(), bytes / 1024, s.takion.av_bad_mac, s.ended);
    Ok(())
}
