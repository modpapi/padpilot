#[tokio::main]
async fn main() {
    for id in std::env::args().skip(1) {
        match padpilot_core::mods::fetch(&id, true).await {
            Ok(p) => println!("{id}: {} ({} bytes)", p.file_name().unwrap().to_string_lossy(), std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0)),
            Err(e) => println!("{id}: error: {e:#}"),
        }
    }
}
