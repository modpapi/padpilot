//! `cargo run -p padpilot-rp --example import_keys -- <store dir>`: import PS5Upload's pairing keys.
fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("padpilot-rp-keys"));
    let mut s = padpilot_rp::keys::KeyStore::open(&dir)?;
    let n = s.import_from_ps5upload()?;
    s.save()?;
    println!("imported {n} console(s) into {}", dir.display());
    for h in s.hosts() {
        let c = s.get(&h).unwrap();
        let users: Vec<_> = c.users.iter().map(|u| u.name.as_str()).collect();
        println!("{h}: regist_key {} hex chars, rp_key {} hex chars, users {users:?}, credential ok: {}", c.regist_key.len(), c.rp_key.len(), padpilot_rp::ddp::credential(&c.regist_key).is_ok());
    }
    Ok(())
}
