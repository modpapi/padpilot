//! DDP: the console's discovery protocol. HTTP-shaped text over UDP 9302.
//! `SRCH` asks a console who it is and whether it is awake (200) or resting (620);
//! `WAKEUP` with the user-credential wakes it.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

pub const PORT: u16 = 9302;
pub const VERSION: &str = "00030010";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerState {
    Awake,
    Standby,
    Unknown,
}

/// What a console said about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub code: u16,
    pub host_id: String,
    pub host_name: String,
    pub host_type: String,
    pub system_version: String,
    pub running_app_name: String,
    pub running_app_titleid: String,
}

impl Status {
    pub fn state(&self) -> PowerState {
        match self.code {
            200 => PowerState::Awake,
            620 => PowerState::Standby,
            _ => PowerState::Unknown,
        }
    }
}

/// Parse a reply; unknown keys are ignored (firmware adds some).
pub fn parse_reply(text: &str) -> Result<Status> {
    let mut lines = text.lines();
    let head = lines.next().unwrap_or_default().trim();
    let mut parts = head.split_whitespace();
    if !parts.next().unwrap_or_default().starts_with("HTTP/") {
        bail!("not a DDP reply");
    }
    let code: u16 = parts.next().and_then(|c| c.parse().ok()).ok_or_else(|| anyhow!("not a DDP reply"))?;
    let mut s = Status { code, ..Default::default() };
    for line in lines {
        let Some((k, v)) = line.trim_end_matches('\0').trim().split_once(':') else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "host-id" => s.host_id = v,
            "host-name" => s.host_name = v,
            "host-type" => s.host_type = v,
            "system-version" => s.system_version = v,
            "running-app-name" => s.running_app_name = v,
            "running-app-titleid" => s.running_app_titleid = v,
            _ => {}
        }
    }
    Ok(s)
}

/// A SRCH, with its trailing NUL.
pub fn search_packet() -> Vec<u8> {
    format!("SRCH * HTTP/1.1\ndevice-discovery-protocol-version:{VERSION}\n\0").into_bytes()
}

/// A WAKEUP for `credential`, with its trailing NUL (without it the console stops answering).
pub fn wake_packet(credential: u64) -> Vec<u8> {
    format!(
        "WAKEUP * HTTP/1.1\nclient-type:vr\nauth-type:R\nmodel:w\napp-type:r\nuser-credential:{credential}\ndevice-discovery-protocol-version:{VERSION}\n\0"
    )
    .into_bytes()
}

/// The user-credential from a regist key: the key is hex of NUL-padded ASCII hex text.
pub fn credential(regist_key_hex: &str) -> Result<u64> {
    let s = regist_key_hex.trim();
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("regist key is not hex");
    }
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..end]).context("regist key is not text")?.trim();
    u64::from_str_radix(text, 16).context("regist key is not a hex number")
}

fn addr(host: &str) -> Result<SocketAddr> {
    let bare = host.split(':').next().unwrap_or(host);
    (bare, PORT).to_socket_addrs()?.next().ok_or_else(|| anyhow!("no address for {bare}"))
}

/// Ask `host` for its status, resending the SRCH (UDP can drop one) until `timeout`.
pub fn probe(host: &str, timeout: Duration) -> Result<Status> {
    let to = addr(host)?;
    let sock = UdpSocket::bind(("0.0.0.0", 0))?;
    sock.set_read_timeout(Some(Duration::from_millis(250)))?;
    let pkt = search_packet();
    let start = Instant::now();
    let mut last_send = None::<Instant>;
    let mut buf = [0u8; 2048];
    while start.elapsed() < timeout {
        if last_send.map(|t| t.elapsed() > Duration::from_millis(500)).unwrap_or(true) {
            sock.send_to(&pkt, to)?;
            last_send = Some(Instant::now());
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from.ip() == to.ip() => {
                if let Ok(s) = parse_reply(&String::from_utf8_lossy(&buf[..n])) {
                    return Ok(s);
                }
            }
            _ => {}
        }
    }
    bail!("no DDP answer from {host} within {timeout:?} (off, or not on this network)")
}

/// Send WAKEUP (fire and forget; the console never acknowledges it).
pub fn wake(host: &str, credential: u64) -> Result<()> {
    let sock = UdpSocket::bind(("0.0.0.0", 0))?;
    let pkt = wake_packet(credential);
    let to = addr(host)?;
    for _ in 0..2 {
        sock.send_to(&pkt, to)?;
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    const AWAKE: &str = "HTTP/1.1 200 Ok\nhost-id:A1B2C3D4E5F6\nhost-type:PS5\nhost-name:PS5-123\nhost-request-port:997\ndevice-discovery-protocol-version:00030010\nsystem-version:07010000\nrunning-app-name:Grand Theft Auto VI\nrunning-app-titleid:PPSA01234\n\0";

    #[test]
    fn parses_an_awake_reply() {
        let s = parse_reply(AWAKE).unwrap();
        assert_eq!(s.code, 200);
        assert_eq!(s.state(), PowerState::Awake);
        assert_eq!(s.host_id, "A1B2C3D4E5F6");
        assert_eq!(s.host_type, "PS5");
        assert_eq!(s.host_name, "PS5-123");
        assert_eq!(s.system_version, "07010000");
        assert_eq!(s.running_app_titleid, "PPSA01234");
    }

    #[test]
    fn parses_standby_and_rejects_garbage() {
        let s = parse_reply("HTTP/1.1 620 Server Standby\nhost-type:PS5\n").unwrap();
        assert_eq!(s.state(), PowerState::Standby);
        assert!(parse_reply("hello").is_err());
    }

    #[test]
    fn search_packet_ends_with_nul() {
        let p = search_packet();
        assert_eq!(p, b"SRCH * HTTP/1.1\ndevice-discovery-protocol-version:00030010\n\0");
    }

    #[test]
    fn wake_packet_matches_the_protocol() {
        let p = String::from_utf8(wake_packet(0x1234abcd)).unwrap();
        assert_eq!(p, "WAKEUP * HTTP/1.1\nclient-type:vr\nauth-type:R\nmodel:w\napp-type:r\nuser-credential:305441741\ndevice-discovery-protocol-version:00030010\n\0");
    }

    #[test]
    fn credential_from_regist_key() {
        // The regist key is hex of NUL-padded ASCII hex text.
        let text = b"1234abcd\0\0\0\0\0\0\0\0";
        let hex: String = text.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(credential(&hex).unwrap(), 0x1234abcd);
        assert!(credential("zz").is_err());
    }
}

