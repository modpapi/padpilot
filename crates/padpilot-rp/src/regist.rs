// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pairing (registration) with the PIN from the PS5's Settings › System › Remote Play › Link Device.
//!
//! One UDP `SRC3` → `RES3` announcement on 9295, then `POST /sie/ps5/rp/sess/rgst` whose body is
//! 480 bytes of padding (carrying an obfuscated nonce at 0xc7 and 0x191) and an AES-128-CFB record
//! `Client-Type: …\r\nNp-AccountId: <base64 account id>\r\n`. The key is a table row picked by the
//! padding, with the PIN XORed into its last 4 bytes; the IV is the session IV of the nonce at
//! counter 0. The reply decrypts the same way to `PS5-RegistKey`, `RP-Key`, `PS5-Mac`, `PS5-Nickname`.
//! Algorithm and tables as in playactor (ISC).

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

use aes::cipher::{AsyncStreamCipher, KeyIvInit};
use anyhow::{anyhow, bail, Result};
use base64::Engine as _;

use crate::session::iv;
use crate::tables::{PS5_AERO_KEY, PS5_INIT_KEY};

pub const PORT: u16 = 9295;
const PADDING: usize = 480;
const CLIENT_TYPE: &str = "dabfa2ec873de5839bee8d3f4c0239c4282c07c25c6077a2931afcf0adc0d34f";

type CfbEnc = cfb_mode::Encryptor<aes::Aes128>;
type CfbDec = cfb_mode::Decryptor<aes::Aes128>;

/// The record key: table row at `off`, PIN in the last four bytes.
pub fn seed(pin: u32, off: usize) -> [u8; 16] {
    let mut s: [u8; 16] = std::array::from_fn(|i| PS5_INIT_KEY[(i * 0x20 + off) % PS5_INIT_KEY.len()]);
    for (k, b) in pin.to_be_bytes().iter().enumerate() {
        s[0xc + k] ^= b;
    }
    s
}

/// The nonce, obfuscated with the table row the padding's first byte picks.
pub fn aeropause(nonce: &[u8; 16], padding: &[u8]) -> [u8; 16] {
    let off = (padding[0] >> 3) as usize;
    std::array::from_fn(|i| (nonce[i] ^ PS5_AERO_KEY[i * 0x20 + off]).wrapping_add(0xd3).wrapping_add(i as u8))
}

/// The 480-byte preface ('A' filled, the nonce's halves swapped in) and the key offset it implies.
pub fn preface(nonce: &[u8; 16]) -> ([u8; PADDING], usize) {
    let mut p = [b'A'; PADDING];
    let off = (p[0x18d] & 0x1f) as usize;
    let a = aeropause(nonce, &p);
    p[0xc7..0xc7 + 8].copy_from_slice(&a[8..16]);
    p[0x191..0x191 + 8].copy_from_slice(&a[0..8]);
    (p, off)
}

pub struct Request {
    pub body: Vec<u8>,
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

pub fn request_body(account_id_b64: &str, pin: u32, nonce: &[u8; 16]) -> Request {
    let (pad, off) = preface(nonce);
    let key = seed(pin, off);
    let v = iv(nonce, 0);
    let mut rec = format!("Client-Type: {CLIENT_TYPE}\r\nNp-AccountId: {account_id_b64}\r\n").into_bytes();
    CfbEnc::new(&key.into(), &v.into()).encrypt(&mut rec);
    let mut body = pad.to_vec();
    body.extend_from_slice(&rec);
    Request { body, key, iv: v }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Registration {
    /// 32 hex characters (the console's text key, NUL padded).
    pub regist_key: String,
    pub rp_key: String,
    pub mac: String,
    pub nickname: String,
}

/// The console sends its regist key as 16 hex characters: pad to 16 bytes (32 hex).
pub fn pad_key(hex: &str) -> String {
    if hex.len() < 32 && hex.len() % 2 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("{hex:0<32}")
    } else {
        hex.to_string()
    }
}

pub fn parse_reply(plain: &[u8]) -> Result<Registration> {
    let text = String::from_utf8_lossy(plain);
    let mut r = Registration::default();
    for line in text.split("\r\n") {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "PS5-RegistKey" => r.regist_key = pad_key(&v.to_ascii_lowercase()),
            "RP-Key" => r.rp_key = v.to_ascii_lowercase(),
            "PS5-Mac" => r.mac = v,
            "PS5-Nickname" => r.nickname = v,
            _ => {}
        }
    }
    if r.regist_key.is_empty() || r.rp_key.is_empty() {
        bail!("the reply has no keys: usually a wrong or expired PIN");
    }
    Ok(r)
}

/// What a refusal code means.
pub fn reason(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "80108b09" => "the PIN was wrong or has expired",
        "80108b02" => "the console rejected the PSN account id",
        "80108b03" => "Remote Play isn't ready: the user must be signed in and Remote Play enabled",
        "80108b10" => "Remote Play is already in use",
        "80108b11" => "the console wants another Remote Play version",
        _ => "the console refused the pairing",
    }
}

/// Pair with `host` as the PSN account `account_id_b64`, using the PIN the console shows.
pub fn register(host: &str, account_id_b64: &str, pin: u32) -> Result<Registration> {
    let id = base64::engine::general_purpose::STANDARD.decode(account_id_b64.trim()).map_err(|_| anyhow!("the account id is not base64"))?;
    if id.len() != 8 {
        bail!("the account id must decode to 8 bytes");
    }
    let bare = host.split(':').next().unwrap_or(host);
    let addr = (bare, PORT).to_socket_addrs()?.next().ok_or_else(|| anyhow!("no address for {bare}"))?;
    // Announce first: without it the console refuses.
    let udp = UdpSocket::bind(("0.0.0.0", PORT)).or_else(|_| UdpSocket::bind("0.0.0.0:0"))?;
    udp.set_read_timeout(Some(Duration::from_secs(5)))?;
    udp.send_to(b"SRC3", addr)?;
    let mut buf = [0u8; 256];
    let (n, _) = udp.recv_from(&mut buf).map_err(|_| anyhow!("the PS5 did not answer the pairing search: open Settings › System › Remote Play › Link Device on it"))?;
    if !buf[..n].starts_with(b"RES3") {
        bail!("unexpected answer to the pairing search");
    }
    let nonce: [u8; 16] = rand::random();
    let req = request_body(account_id_b64.trim(), pin, &nonce);
    let mut http = format!("POST /sie/ps5/rp/sess/rgst HTTP/1.1\r\nHOST: 10.0.2.15\r\nUser-Agent: remoteplay Windows\r\nConnection: close\r\nContent-Length: {}\r\nRP-Version: 1.0\r\n\r\n", req.body.len()).into_bytes();
    http.extend_from_slice(&req.body);
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
    s.set_read_timeout(Some(Duration::from_secs(15)))?;
    s.write_all(&http)?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) if !raw.is_empty() => break,
            Err(e) => return Err(anyhow!("reading the pairing reply: {e}")),
        }
        if raw.len() > 1 << 20 {
            break;
        }
    }
    let _ = s.shutdown(Shutdown::Both);
    let head = crate::session::parse_head(&raw)?;
    if head.code >= 300 {
        let code = head.header("rp-application-reason").unwrap_or("");
        bail!("pairing refused (HTTP {}): {} ({code})", head.code, reason(code));
    }
    let mut body = raw[head.body_at..].to_vec();
    CfbDec::new(&req.key.into(), &req.iv.into()).decrypt(&mut body);
    parse_reply(&body)
}

/// An account id typed as a decimal number becomes the base64 of its 8 little-endian bytes.
pub fn account_id_b64(input: &str) -> Result<String> {
    let t = input.trim();
    if let Ok(n) = t.parse::<u64>() {
        return Ok(base64::engine::general_purpose::STANDARD.encode(n.to_le_bytes()));
    }
    let b = base64::engine::general_purpose::STANDARD.decode(t).map_err(|_| anyhow!("an account id is a number or base64"))?;
    if b.len() != 8 {
        bail!("the account id must be 8 bytes");
    }
    Ok(t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_is_the_table_row_with_the_pin() {
        let s = seed(0x0102_0304, 5);
        for i in 0..12 {
            assert_eq!(s[i], PS5_INIT_KEY[i * 0x20 + 5]);
        }
        assert_eq!(s[0xc], PS5_INIT_KEY[0xc * 0x20 + 5] ^ 1);
        assert_eq!(s[0xf], PS5_INIT_KEY[0xf * 0x20 + 5] ^ 4);
    }

    #[test]
    fn preface_hides_the_nonce_halves_swapped() {
        let nonce: [u8; 16] = std::array::from_fn(|i| i as u8);
        let (p, off) = preface(&nonce);
        assert_eq!(off, (b'A' & 0x1f) as usize);
        let a = aeropause(&nonce, &[b'A']);
        assert_eq!(&p[0xc7..0xcf], &a[8..16]);
        assert_eq!(&p[0x191..0x199], &a[0..8]);
        assert_eq!(p[0], b'A');
        assert_eq!(p[0x18d], b'A');
    }

    #[test]
    fn request_record_decrypts_back() {
        let nonce = [7u8; 16];
        let r = request_body("AAAAAAAAAAA=", 12345678, &nonce);
        assert_eq!(r.body.len(), 480 + "Client-Type: \r\nNp-AccountId: AAAAAAAAAAA=\r\n".len() + CLIENT_TYPE.len());
        let mut rec = r.body[480..].to_vec();
        CfbDec::new(&r.key.into(), &r.iv.into()).decrypt(&mut rec);
        assert!(String::from_utf8(rec).unwrap().ends_with("Np-AccountId: AAAAAAAAAAA=\r\n"));
    }

    #[test]
    fn reply_keys_are_read_and_padded() {
        let r = parse_reply(b"PS5-RegistKey: 6131623263336434\r\nRP-Key: 00112233445566778899AABBCCDDEEFF\r\nPS5-Nickname: PS5-772\r\n").unwrap();
        assert_eq!(r.regist_key, "61316232633364340000000000000000");
        assert_eq!(r.rp_key, "00112233445566778899aabbccddeeff");
        assert_eq!(r.nickname, "PS5-772");
        assert!(parse_reply(b"\x01\x02garbage").is_err());
    }

    #[test]
    fn account_ids_as_number_or_base64() {
        assert_eq!(account_id_b64("1").unwrap(), "AQAAAAAAAAA=");
        assert_eq!(account_id_b64("AQAAAAAAAAA=").unwrap(), "AQAAAAAAAAA=");
        assert!(account_id_b64("xyz").is_err());
    }
}
