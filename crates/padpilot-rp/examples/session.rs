//! `cargo run -p padpilot-rp --example session -- <host>`: our own session handshake, live.
use std::time::Duration;
fn main() -> anyhow::Result<()> {
    let host = std::env::args().nth(1).unwrap_or_else(|| "192.0.2.10".into());
    let store = padpilot_rp::keys::KeyStore::open(&std::env::temp_dir().join("padpilot-rp-keys"))?;
    let k = store.get(&host).ok_or_else(|| anyhow::anyhow!("no keys for {host}: run the import_keys example"))?;
    let (rk, pk) = (padpilot_rp::session::hex16(&k.regist_key)?, padpilot_rp::session::hex16(&k.rp_key)?);
    let t = std::time::Instant::now();
    let ctrl = padpilot_rp::session::Ctrl::connect(&host, &rk, &pk)?;
    println!("ctrl accepted (HTTP 200) in {} ms", t.elapsed().as_millis());
    match ctrl.wait_session_id(Duration::from_secs(15)) {
        Some(id) => println!("SESSION_ID received ({} bytes, printable: {})", id.len(), id.iter().all(|b| b.is_ascii_graphic() || *b == 0)),
        None => println!("no SESSION_ID within 15 s"),
    }
    { let g = ctrl.state.lock().unwrap(); for (n, p) in [("decrypted", &g.session_id), ("raw", &g.session_id_raw)] { if let Some(p) = p { let alnum = p[1..].iter().filter(|c| c.is_ascii_alphanumeric()).count(); let b64ish = p[1..].iter().filter(|c| c.is_ascii_alphanumeric() || **c == b'+' || **c == b'/' || **c == b'=').count(); println!("{n}: len byte {} of {} bytes; alnum {alnum}, base64-ish {b64ish}", p[0], p.len()); } } }
    { let raw = ctrl.state.lock().unwrap().session_id_raw.clone().unwrap(); let (amb, key) = (padpilot_rp::session::ambassador(&ctrl.nonce), padpilot_rp::session::bright(&ctrl.nonce, &pk)); for c in 0..4u64 { let p = padpilot_rp::session::decrypt_field(&key, &amb, c, &raw); println!("counter {c}: valid id: {}", padpilot_rp::session::session_id_ok(&p)); } }
    let (key, how) = ctrl.session_key();
    println!("session key: {} chars, {how}", key.len());
    std::thread::sleep(Duration::from_secs(6));
    let s = ctrl.state.lock().unwrap().clone();
    println!("messages seen: {:x?}, heartbeats answered: {}, closed: {:?}", s.messages, s.heartbeats, s.closed);
    Ok(())
}
