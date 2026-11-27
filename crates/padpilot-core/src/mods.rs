//! Mods without PS5Upload: a curated payload catalog, downloaded from each project's latest GitHub
//! release (unzipped when the release is a zip), cached, and sent to the console's ELF loader.
//! Entries follow PS5Upload's catalogue (repos and asset names). Cheats come as a payload too
//! (CheatRunner): send it, then toggle cheats on the console.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub role: &'static str,
    pub repo: &'static str,
    /// Substring of the release asset's name ("" = the first .elf).
    pub asset_hint: &'static str,
}

pub const CATALOG: &[Entry] = &[
    Entry { id: "kstuff-echostretch", display_name: "kstuff-lite (EchoStretch)", role: "Kernel exploit + R/W: load first", repo: "EchoStretch/kstuff-lite", asset_hint: "kstuff" },
    Entry { id: "kstuff-lite-drakmor", display_name: "kstuff-lite (drakmor)", role: "Kernel exploit, faster .ffpkg mounting", repo: "drakmor/kstuff-lite", asset_hint: "kstuff" },
    Entry { id: "elfldr", display_name: "elfldr", role: "ELF loader (port 9021)", repo: "ps5-payload-dev/elfldr", asset_hint: "elfldr-ps5.elf" },
    Entry { id: "shadowmountplus", display_name: "ShadowMount+", role: "Auto-mount and register game backups", repo: "drakmor/shadowMountPlus", asset_hint: "shadowmountplus" },
    Entry { id: "etahen", display_name: "etaHEN", role: "Homebrew enabler", repo: "etaHEN/etaHEN", asset_hint: "etaHEN" },
    Entry { id: "cheatrunner", display_name: "CheatRunner", role: "Game cheats: send, then toggle cheats on the console", repo: "notmaj0r/CheatRunner", asset_hint: "" },
    Entry { id: "ftpsrv", display_name: "ftpsrv", role: "FTP server on :2121", repo: "ps5-payload-dev/ftpsrv", asset_hint: "ftpsrv" },
    Entry { id: "websrv", display_name: "websrv", role: "Homebrew launcher page on :8080", repo: "ps5-payload-dev/websrv", asset_hint: "websrv" },
    Entry { id: "shsrv", display_name: "shsrv", role: "Telnet shell + ELF launcher", repo: "ps5-payload-dev/shsrv", asset_hint: "shsrv" },
    Entry { id: "klogsrv", display_name: "klogsrv", role: "Kernel log server", repo: "ps5-payload-dev/klogsrv", asset_hint: "klogsrv" },
    Entry { id: "ps5-app-dumper", display_name: "ps5-app-dumper", role: "Dump installed games", repo: "EchoStretch/ps5-app-dumper", asset_hint: "dumper" },
];

pub fn entry(id: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.id == id)
}

fn is_payload_name(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    l.ends_with(".elf") || l.ends_with(".bin")
}

/// The release asset to take: a payload file matching the hint, else a zip matching it, else the
/// first payload file. Returns (name, download URL).
pub fn pick_asset(release: &Value, hint: &str) -> Option<(String, String)> {
    let mut all: Vec<&Value> = release["assets"].as_array()?.iter().collect();
    // A PS5 build first, a PS4 build last (some repos ship both); within each, the build that
    // runs before an "-install" one (which only adds a home-screen app).
    let rank = |a: &&Value| {
        let n = a["name"].as_str().unwrap_or("").to_ascii_lowercase();
        let console = if n.contains("ps5") { 0 } else if n.contains("ps4") { 2 } else { 1 };
        (console, n.contains("install"))
    };
    all.sort_by_key(rank);
    let assets = &all;
    let named = |a: &&Value| (a["name"].as_str().unwrap_or("").to_string(), a["browser_download_url"].as_str().unwrap_or("").to_string());
    let h = hint.to_ascii_lowercase();
    let matches = |n: &str| h.is_empty() || n.to_ascii_lowercase().contains(&h);
    assets.iter().map(named).find(|(n, _)| is_payload_name(n) && matches(n))
        .or_else(|| assets.iter().map(named).find(|(n, _)| n.to_ascii_lowercase().ends_with(".zip") && matches(n)))
        .or_else(|| assets.iter().map(named).find(|(n, _)| is_payload_name(n)))
        .or_else(|| assets.iter().map(named).find(|(n, _)| n.to_ascii_lowercase().ends_with(".zip")))
}

/// The payload inside a zip: the entry matching the hint, else the first .elf/.bin.
pub fn from_zip(bytes: &[u8], hint: &str) -> Result<(String, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("not a zip")?;
    let names: Vec<String> = (0..z.len()).filter_map(|i| z.by_index(i).ok().map(|f| f.name().to_string())).collect();
    let h = hint.to_ascii_lowercase();
    let pick = names.iter().find(|n| is_payload_name(n) && (h.is_empty() || n.to_ascii_lowercase().contains(&h))).or_else(|| names.iter().find(|n| is_payload_name(n))).ok_or_else(|| anyhow!("no .elf or .bin in the zip"))?.clone();
    let mut f = z.by_name(&pick)?;
    let mut out = Vec::new();
    f.read_to_end(&mut out)?;
    Ok((pick.rsplit('/').next().unwrap_or(&pick).to_string(), out))
}

pub fn cache_dir() -> PathBuf { crate::config::data_dir().join("payloads") }

/// Cached copies: (id, file).
pub fn cached() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for e in CATALOG {
        let d = cache_dir().join(e.id);
        if let Ok(rd) = std::fs::read_dir(&d) {
            if let Some(f) = rd.flatten().map(|f| f.path()).find(|p| p.is_file()) {
                out.push((e.id.to_string(), f));
            }
        }
    }
    out
}

/// Download `id`'s latest release payload (or reuse the cached one); its path.
pub async fn fetch(id: &str, refresh: bool) -> Result<PathBuf> {
    let e = entry(id).ok_or_else(|| anyhow!("no payload {id:?} in the catalog"))?;
    let dir = cache_dir().join(e.id);
    if !refresh {
        if let Some((_, p)) = cached().into_iter().find(|(i, _)| i == id) {
            return Ok(p);
        }
    }
    let http = reqwest::Client::builder().user_agent("padpilot").build()?;
    let rel: Value = http.get(format!("https://api.github.com/repos/{}/releases/latest", e.repo)).send().await?.error_for_status().context("GitHub release lookup")?.json().await?;
    let (name, url) = pick_asset(&rel, e.asset_hint).ok_or_else(|| anyhow!("{}'s latest release has no payload file to send", e.display_name))?;
    let bytes = http.get(&url).send().await?.error_for_status()?.bytes().await?.to_vec();
    let (name, bytes) = if name.to_ascii_lowercase().ends_with(".zip") { from_zip(&bytes, e.asset_hint)? } else { (name, bytes) };
    if bytes.len() < 4 || (&bytes[..4] != b"\x7fELF" && !name.to_ascii_lowercase().ends_with(".bin")) {
        bail!("{name} is not an ELF payload");
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(sanitize(&name));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

fn sanitize(n: &str) -> String {
    n.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect()
}

/// The library as the API answers it (the same shape the UI reads from PS5Upload's).
pub fn library_json() -> Value {
    let cached = cached();
    serde_json::json!({
        "source": "builtin",
        "payloads": CATALOG.iter().map(|e| serde_json::json!({"id": e.id, "display_name": e.display_name, "role": e.role, "homepage": format!("https://github.com/{}", e.repo)})).collect::<Vec<_>>(),
        "local": cached.iter().map(|(id, p)| serde_json::json!({"id": id, "file": p.file_name().map(|f| f.to_string_lossy().to_string())})).collect::<Vec<_>>(),
    })
}

pub fn is_file(p: &Path) -> bool { p.is_file() }

/// CheatRunner's dashboard port on the console.
pub const CHEATRUNNER_PORT: u16 = 9999;

/// CheatRunner's dashboard URL when it answers on `host:port`.
pub async fn cheat_dashboard(host: &str, port: u16) -> Option<String> {
    let bare = host.split(':').next().unwrap_or(host);
    let ok = tokio::time::timeout(std::time::Duration::from_millis(1500), tokio::net::TcpStream::connect((bare, port))).await;
    matches!(ok, Ok(Ok(_))).then(|| format!("http://{bare}:{port}/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_the_matching_payload_then_a_zip() {
        let rel = json!({"assets": [
            {"name": "README.txt", "browser_download_url": "u0"},
            {"name": "other.elf", "browser_download_url": "u1"},
            {"name": "kstuff.elf", "browser_download_url": "u2"},
        ]});
        assert_eq!(pick_asset(&rel, "kstuff").unwrap().1, "u2");
        assert_eq!(pick_asset(&rel, "").unwrap().1, "u1");
        let z = json!({"assets": [{"name": "etaHEN-2.0.zip", "browser_download_url": "z"}]});
        assert_eq!(pick_asset(&z, "etaHEN").unwrap().0, "etaHEN-2.0.zip");
        assert!(pick_asset(&json!({"assets": []}), "x").is_none());
    }

    #[test]
    fn prefers_the_ps5_build() {
        let rel = json!({"assets": [
            {"name": "klogsrv-ps4.elf", "browser_download_url": "p4"},
            {"name": "klogsrv-ps5.elf", "browser_download_url": "p5"},
        ]});
        assert_eq!(pick_asset(&rel, "klogsrv").unwrap().1, "p5");
        let only4 = json!({"assets": [{"name": "x-ps4.elf", "browser_download_url": "p4"}, {"name": "x.elf", "browser_download_url": "plain"}]});
        assert_eq!(pick_asset(&only4, "x").unwrap().1, "plain");
    }

    #[test]
    fn prefers_the_running_build_over_the_installer() {
        // ftpsrv v0.22: the -install build only adds a home-screen app; the plain one runs the server.
        let rel = json!({"assets": [
            {"name": "ftpsrv-ps4.elf", "browser_download_url": "p4"},
            {"name": "ftpsrv-ps5-install.elf", "browser_download_url": "inst"},
            {"name": "ftpsrv-ps5.elf", "browser_download_url": "run"},
        ]});
        assert_eq!(pick_asset(&rel, "ftpsrv").unwrap().1, "run");
        let only_inst = json!({"assets": [{"name": "x-ps5-install.elf", "browser_download_url": "inst"}]});
        assert_eq!(pick_asset(&only_inst, "x").unwrap().1, "inst");
    }

    #[test]
    fn takes_the_payload_out_of_a_zip() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let o: zip::write::SimpleFileOptions = Default::default();
            w.start_file("docs/readme.md", o).unwrap();
            std::io::Write::write_all(&mut w, b"hi").unwrap();
            w.start_file("bin/etaHEN.bin", o).unwrap();
            std::io::Write::write_all(&mut w, b"\x7fELFdata").unwrap();
            w.finish().unwrap();
        }
        let (name, bytes) = from_zip(buf.get_ref(), "etahen").unwrap();
        assert_eq!(name, "etaHEN.bin");
        assert_eq!(bytes, b"\x7fELFdata");
    }

    #[tokio::test]
    async fn finds_a_running_cheat_dashboard() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_eq!(cheat_dashboard("127.0.0.1", port).await, Some(format!("http://127.0.0.1:{port}/")));
        drop(l);
        assert_eq!(cheat_dashboard("127.0.0.1", port).await, None);
    }

    #[test]
    fn the_catalog_has_cheats_and_unique_ids() {
        assert!(entry("cheatrunner").is_some());
        let mut ids: Vec<_> = CATALOG.iter().map(|e| e.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), CATALOG.len());
    }
}
