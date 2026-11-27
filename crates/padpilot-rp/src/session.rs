//! The PS5 session handshake on TCP 9295: `sess/init` (regist key → nonce), then `sess/ctrl`
//! (five AES-128-CFB fields keyed from the nonce and RP key), then the binary control channel:
//! `[u32 BE len][u16 BE type][2 bytes][payload]`, heartbeats answered, SESSION_ID awaited.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aes::cipher::{AsyncStreamCipher, KeyIvInit};
use anyhow::{anyhow, bail, Result};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use crate::tables::{PS5_AUTH_NONCE_KEY, PS5_AUTH_SEED_KEY};

pub const PORT: u16 = 9295;
pub const RP_VERSION: &str = "1.0";
const HMAC_KEY_PS5: [u8; 16] = [0x46, 0x46, 0x87, 0xb3, 0x49, 0xca, 0x8c, 0xe8, 0x59, 0xc5, 0x27, 0x0f, 0x5d, 0x7a, 0x69, 0xd6];

pub const CTRL_SESSION_ID: u16 = 0x0033;
pub const CTRL_HEARTBEAT_REQ: u16 = 0x00fe;
pub const CTRL_HEARTBEAT_REP: u16 = 0x01fe;

type CfbEnc = cfb_mode::Encryptor<aes::Aes128>;
type CfbDec = cfb_mode::Decryptor<aes::Aes128>;

pub fn hex16(s: &str) -> Result<[u8; 16]> {
    let s = s.trim();
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("expected 32 hex characters");
    }
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)?;
    }
    Ok(out)
}

/// The nonce turned into the IV seed.
pub fn ambassador(nonce: &[u8; 16]) -> [u8; 16] {
    let off = (nonce[0] >> 3) as usize * 0x70;
    std::array::from_fn(|i| nonce[i].wrapping_sub(0x2d).wrapping_sub(i as u8) ^ PS5_AUTH_NONCE_KEY[off + i])
}

/// The AES key for the control fields: RP key, nonce and the seed table mixed.
pub fn bright(nonce: &[u8; 16], rp_key: &[u8; 16]) -> [u8; 16] {
    let off = (nonce[7] >> 3) as usize * 0x70;
    std::array::from_fn(|i| rp_key[i].wrapping_add(0x18).wrapping_add(i as u8) ^ nonce[i] ^ PS5_AUTH_SEED_KEY[off + i])
}

/// The IV for field `counter`: HMAC-SHA256(key, seed || counter BE), first 16 bytes.
pub fn iv(seed: &[u8; 16], counter: u64) -> [u8; 16] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&HMAC_KEY_PS5).expect("any key length");
    mac.update(seed);
    mac.update(&counter.to_be_bytes());
    let d = mac.finalize().into_bytes();
    std::array::from_fn(|i| d[i])
}

pub fn encrypt_field(key: &[u8; 16], seed: &[u8; 16], counter: u64, data: &[u8]) -> Vec<u8> {
    let mut b = data.to_vec();
    CfbEnc::new(key.into(), &iv(seed, counter).into()).encrypt(&mut b);
    b
}

pub fn decrypt_field(key: &[u8; 16], seed: &[u8; 16], counter: u64, data: &[u8]) -> Vec<u8> {
    let mut b = data.to_vec();
    CfbDec::new(key.into(), &iv(seed, counter).into()).decrypt(&mut b);
    b
}

/// This client's device id: a fixed frame around 16 bytes stable per console (from its key), so
/// the console sees the same device on every connection.
pub fn device_id(regist_key: &[u8; 16]) -> [u8; 32] {
    let mut d = [0u8; 32];
    d[..10].copy_from_slice(&[0x00, 0x18, 0x00, 0x00, 0x00, 0x07, 0x00, 0x40, 0x00, 0x80]);
    d[10..26].copy_from_slice(&Sha256::digest(regist_key)[..16]);
    d
}

pub fn init_request(host: &str, regist_key: &[u8; 16]) -> String {
    let end = regist_key.iter().position(|b| *b == 0).unwrap_or(16);
    let hex: String = regist_key[..end].iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "GET /sie/ps5/rp/sess/init HTTP/1.1\r\nHost: {host}:{PORT}\r\nUser-Agent: remoteplay Windows\r\nConnection: close\r\nContent-Length: 0\r\nRP-Registkey: {hex}\r\nRp-Version: {RP_VERSION}\r\n\r\n"
    )
}

pub struct Head {
    pub code: u16,
    pub headers: Vec<(String, String)>,
    pub body_at: usize,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// An HTTP status line and headers (names lowercased); where the body starts.
pub fn parse_head(raw: &[u8]) -> Result<Head> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("no complete HTTP head"))?;
    let text = String::from_utf8_lossy(&raw[..end]);
    let mut lines = text.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let code = status.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| anyhow!("bad status line"))?;
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    Ok(Head { code, headers, body_at: end + 4 })
}

pub fn ctrl_message(kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(8 + payload.len());
    m.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    m.extend_from_slice(&kind.to_be_bytes());
    m.extend_from_slice(&[0, 0]);
    m.extend_from_slice(payload);
    m
}

/// The next whole control message in `buf` (removed from it).
pub fn take_ctrl(buf: &mut Vec<u8>) -> Option<(u16, Vec<u8>)> {
    if buf.len() < 8 {
        return None;
    }
    let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len > 1 << 20 || buf.len() < 8 + len {
        return None;
    }
    let kind = u16::from_be_bytes([buf[4], buf[5]]);
    let payload = buf[8..8 + len].to_vec();
    buf.drain(..8 + len);
    Some((kind, payload))
}

fn addr(host: &str) -> Result<SocketAddr> {
    let bare = host.split(':').next().unwrap_or(host);
    (bare, PORT).to_socket_addrs()?.next().ok_or_else(|| anyhow!("no address for {bare}"))
}

fn read_head(s: &mut TcpStream) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        if raw.len() > 64 * 1024 {
            bail!("reply too long");
        }
    }
    if raw.is_empty() {
        bail!("the console closed the connection without answering (busy or still booting)");
    }
    Ok(raw)
}

fn refusal(h: &Head, what: &str) -> anyhow::Error {
    anyhow!("{what} refused (HTTP {}): {}", h.code, h.header("rp-application-reason").unwrap_or("no reason given"))
}

/// `sess/init`: the console's nonce for this session.
pub fn session_init(host: &str, regist_key: &[u8; 16]) -> Result<[u8; 16]> {
    let mut s = TcpStream::connect_timeout(&addr(host)?, Duration::from_secs(10))?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.write_all(init_request(host, regist_key).as_bytes())?;
    let _ = s.shutdown(Shutdown::Write);
    let raw = read_head(&mut s)?;
    let h = parse_head(&raw)?;
    if h.code != 200 {
        return Err(refusal(&h, "session init"));
    }
    let n = base64::engine::general_purpose::STANDARD.decode(h.header("rp-nonce").ok_or_else(|| anyhow!("no RP-Nonce"))?)?;
    <[u8; 16]>::try_from(n.as_slice()).map_err(|_| anyhow!("RP-Nonce is {} bytes", n.len()))
}

/// What the control channel has seen.
#[derive(Debug, Clone, Default)]
pub struct CtrlState {
    pub session_id: Option<Vec<u8>>,
    pub session_id_raw: Option<Vec<u8>>,
    pub heartbeats: u32,
    pub messages: Vec<u16>,
    pub closed: Option<String>,
}

/// A live control session. Dropping it closes the session.
pub struct Ctrl {
    pub nonce: [u8; 16],
    key: [u8; 16],
    amb: [u8; 16],
    pub state: Arc<Mutex<CtrlState>>,
    stop: Arc<AtomicBool>,
    stream: TcpStream,
}

impl Ctrl {
    /// init + ctrl, then a thread that answers heartbeats and records what the console says.
    pub fn connect(host: &str, regist_key: &[u8; 16], rp_key: &[u8; 16]) -> Result<Ctrl> {
        let nonce = session_init(host, regist_key)?;
        let amb = ambassador(&nonce);
        let key = bright(&nonce, rp_key);
        let mut counter = 0u64;
        let mut field = |d: &[u8]| {
            let e = encrypt_field(&key, &amb, counter, d);
            counter += 1;
            base64::engine::general_purpose::STANDARD.encode(e)
        };
        let auth = field(regist_key);
        let did = field(&device_id(regist_key));
        let os = field(b"Win10.0.0\0");
        let bitrate = field(&[0u8; 4]);
        let streaming = field(&2u32.to_le_bytes());
        let req = format!(
            "GET /sie/ps5/rp/sess/ctrl HTTP/1.1\r\nHost: {host}:{PORT}\r\nUser-Agent: remoteplay Windows\r\nConnection: keep-alive\r\nContent-Length: 0\r\nRP-Auth: {auth}\r\nRP-Version: {RP_VERSION}\r\nRP-Did: {did}\r\nRP-ControllerType: 3\r\nRP-ClientType: 11\r\nRP-OSType: {os}\r\nRP-ConPath: 1\r\nRP-StartBitrate: {bitrate}\r\nRP-StreamingType: {streaming}\r\n\r\n"
        );
        // The console may still be booting after a wake: it resets ctrl until it is up. The nonce
        // is taken once (asking again would be refused as in use); only ctrl is retried.
        let deadline = Instant::now() + Duration::from_secs(30);
        let (mut s, raw) = loop {
            let attempt = (|| -> Result<(TcpStream, Vec<u8>)> {
                let mut s = TcpStream::connect_timeout(&addr(host)?, Duration::from_secs(10))?;
                s.set_read_timeout(Some(Duration::from_secs(15)))?;
                s.write_all(req.as_bytes())?;
                let raw = read_head(&mut s)?;
                Ok((s, raw))
            })();
            match attempt {
                Ok(v) => break v,
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    std::thread::sleep(Duration::from_secs(2));
                }
                Err(e) => return Err(e),
            }
        };
        let h = parse_head(&raw)?;
        if h.code != 200 {
            return Err(refusal(&h, "control session"));
        }
        let state = Arc::new(Mutex::new(CtrlState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        s.set_read_timeout(Some(Duration::from_millis(500)))?;
        let mut reader = s.try_clone()?;
        let (st, sp) = (state.clone(), stop.clone());
        let mut buf = raw[h.body_at..].to_vec();
        std::thread::Builder::new().name("rp-ctrl".into()).spawn(move || {
            // The console's counter starts at 1 (measured on FW 11.60: the SESSION_ID after one
            // payload-bearing message decrypts at 2).
            let mut remote_counter = 1u64;
            let mut chunk = [0u8; 4096];
            while !sp.load(Ordering::Relaxed) {
                while let Some((kind, payload)) = take_ctrl(&mut buf) {
                    let mut g = st.lock().unwrap();
                    g.messages.push(kind);
                    if kind == CTRL_HEARTBEAT_REQ {
                        g.heartbeats += 1;
                        let _ = reader.write_all(&ctrl_message(CTRL_HEARTBEAT_REP, &[]));
                    }
                    if !payload.is_empty() {
                        let plain = decrypt_field(&key, &amb, remote_counter, &payload);
                        remote_counter += 1;
                        if kind == CTRL_SESSION_ID {
                            g.session_id_raw = Some(payload.clone());
                            g.session_id = Some(plain);
                        }
                    }
                }
                match reader.read(&mut chunk) {
                    Ok(0) => {
                        st.lock().unwrap().closed = Some("the console closed the control session".into());
                        break;
                    }
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(e) => {
                        st.lock().unwrap().closed = Some(e.to_string());
                        break;
                    }
                }
            }
        })?;
        let _ = &mut s;
        Ok(Ctrl { nonce, key, amb, state, stop, stream: s })
    }

    /// Wait until the console announced the session id (the session is ready).
    pub fn wait_session_id(&self, timeout: Duration) -> Option<Vec<u8>> {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            let g = self.state.lock().unwrap();
            if g.session_id.is_some() || g.closed.is_some() {
                return g.session_id.clone();
            }
            drop(g);
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

/// `[len][len alphanumeric bytes]`, 24 or more characters: a usable session id.
pub fn session_id_ok(p: &[u8]) -> bool {
    p.len() >= 25 && p[0] as usize == p.len() - 1 && p[1..].iter().all(|c| c.is_ascii_alphanumeric())
}

/// A stand-in session id the console accepts: seconds, then 48 random bytes in base64.
pub fn fallback_session_id() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() % 1_000_000).unwrap_or(0);
    let r: [u8; 48] = std::array::from_fn(|_| rand::random());
    format!("{secs}{}", base64::engine::general_purpose::STANDARD.encode(r))
}

impl Ctrl {
    /// The launch spec XORed with the control cipher's output for zeros at counter 0 (in CFB that is
    /// not the same as encrypting the spec itself past the first block; the console expects this).
    pub fn encrypt_launch_spec(&self, spec: &[u8]) -> Vec<u8> {
        let ks = encrypt_field(&self.key, &self.amb, 0, &vec![0u8; spec.len()]);
        spec.iter().zip(ks).map(|(a, b)| a ^ b).collect()
    }

    /// The session key for BIG: the console's id when usable (decrypted or as sent), else a stand-in.
    pub fn session_key(&self) -> (String, &'static str) {
        let g = self.state.lock().unwrap();
        for (p, how) in [(&g.session_id, "decrypted"), (&g.session_id_raw, "raw")] {
            if let Some(p) = p.as_ref().filter(|p| session_id_ok(p)) {
                return (String::from_utf8_lossy(&p[1..]).into_owned(), how);
            }
        }
        (fallback_session_id(), "fallback")
    }
}

impl Drop for Ctrl {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::{PS5_AUTH_NONCE_KEY, PS5_AUTH_SEED_KEY};

    #[test]
    fn ambassador_follows_its_formula() {
        let mut nonce = [0u8; 16];
        nonce[0] = 0x18; // offset (0x18 >> 3) * 0x70 = 3 * 0x70
        let a = ambassador(&nonce);
        for i in 0..16 {
            let v = nonce[i].wrapping_sub(0x2d).wrapping_sub(i as u8);
            assert_eq!(a[i], v ^ PS5_AUTH_NONCE_KEY[3 * 0x70 + i]);
        }
    }

    #[test]
    fn bright_follows_its_formula_and_needs_the_rp_key() {
        let nonce = [0x40u8; 16]; // offset (0x40 >> 3) * 0x70 = 8 * 0x70
        let rp = [5u8; 16];
        let b = bright(&nonce, &rp);
        for i in 0..16 {
            let v = rp[i].wrapping_add(0x18).wrapping_add(i as u8);
            assert_eq!(b[i], v ^ nonce[i] ^ PS5_AUTH_SEED_KEY[8 * 0x70 + i]);
        }
        assert_ne!(b, bright(&nonce, &[6u8; 16]));
    }

    #[test]
    fn cfb_fields_roundtrip_per_counter() {
        let (b, a) = ([1u8; 16], [2u8; 16]);
        let e0 = encrypt_field(&b, &a, 0, b"Win10.0.0\0");
        let e1 = encrypt_field(&b, &a, 1, b"Win10.0.0\0");
        assert_ne!(e0, e1, "each counter has its own IV");
        assert_eq!(decrypt_field(&b, &a, 1, &e1), b"Win10.0.0\0");
        assert_eq!(iv(&a, 0).len(), 16);
        assert_ne!(iv(&a, 0), iv(&a, 1));
    }

    #[test]
    fn device_id_is_stable_and_shaped() {
        let k = [9u8; 16];
        let d = device_id(&k);
        assert_eq!(d, device_id(&k));
        assert_eq!(&d[..10], &[0x00, 0x18, 0x00, 0x00, 0x00, 0x07, 0x00, 0x40, 0x00, 0x80]);
        assert_eq!(&d[26..], &[0u8; 6]);
        assert_ne!(d, device_id(&[8u8; 16]));
    }

    #[test]
    fn init_request_sends_the_significant_key_hex() {
        let mut k = [0u8; 16];
        k[..4].copy_from_slice(b"abcd");
        let r = init_request("192.0.2.10", &k);
        assert!(r.starts_with("GET /sie/ps5/rp/sess/init HTTP/1.1\r\n"));
        assert!(r.contains("RP-Registkey: 61626364\r\n"));
        assert!(r.contains("Rp-Version: 1.0\r\n"));
        assert!(r.ends_with("\r\n\r\n"));
    }

    #[test]
    fn parses_http_heads() {
        let h = parse_head(b"HTTP/1.1 200 OK\r\nRP-Nonce: AAAAAAAAAAAAAAAAAAAAAA==\r\nX: y\r\n\r\nrest").unwrap();
        assert_eq!(h.code, 200);
        assert_eq!(h.header("rp-nonce"), Some("AAAAAAAAAAAAAAAAAAAAAA=="));
        assert_eq!(h.body_at, 61);
        assert!(parse_head(b"garbage").is_err());
    }

    #[test]
    fn ctrl_messages_frame_and_parse() {
        let m = ctrl_message(0x01fe, &[]);
        assert_eq!(m, vec![0, 0, 0, 0, 0x01, 0xfe, 0, 0]);
        let mut buf = vec![0, 0, 0, 2, 0x00, 0x33, 0, 0, 0xaa, 0xbb, 0, 0, 0];
        let (t, p) = take_ctrl(&mut buf).unwrap();
        assert_eq!((t, p), (0x0033, vec![0xaa, 0xbb]));
        assert_eq!(buf, vec![0, 0, 0], "a partial message stays buffered");
        assert!(take_ctrl(&mut buf).is_none());
    }

    #[test]
    fn hex16_checks_size_and_digits() {
        assert_eq!(hex16("000102030405060708090a0b0c0d0e0f").unwrap()[15], 15);
        assert!(hex16("00").is_err());
        assert!(hex16("zz0102030405060708090a0b0c0d0e0f").is_err());
    }
}

