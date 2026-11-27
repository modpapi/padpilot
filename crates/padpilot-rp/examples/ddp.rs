//! `cargo run -p padpilot-rp --example ddp -- <host>`: what our DDP code sees.
fn main() -> anyhow::Result<()> {
    let host = std::env::args().nth(1).unwrap_or_else(|| "192.0.2.10".into());
    let s = padpilot_rp::ddp::probe(&host, std::time::Duration::from_secs(3))?;
    println!("{} {:?} {}", s.code, s.state(), serde_json::to_string(&s)?);
    Ok(())
}
