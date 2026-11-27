// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pairing a jailbroken console with nothing typed (PS5Upload's approach): our helper payload
//! (payload/padpilot-pair.c) is sent to the console's ELF loader on 9021; it turns Remote Play on,
//! generates a PIN and reads the signed-in user's PSN account id; we register with those.
//! A PIN typed from the console's Link Device screen works too (`pair_with_pin`).

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;

use crate::keys::{ConsoleKeys, UserKeys};
use crate::regist::{self, Registration};

pub const ELF_LOADER_PORT: u16 = 9021;
pub const HELPER_PORT: u16 = 9224;

/// The helper payload, built from payload/padpilot-pair.c.
pub static HELPER_ELF: &[u8] = include_bytes!("../../../payload/padpilot-pair.elf");

fn addr(host: &str, port: u16) -> Result<std::net::SocketAddr> {
    let bare = host.split(':').next().unwrap_or(host);
    (bare, port).to_socket_addrs()?.next().ok_or_else(|| anyhow!("no address for {bare}"))
}

/// Send an ELF payload to the console's loader (the loader runs it as it arrives).
pub fn send_elf(host: &str, elf: &[u8]) -> Result<()> {
    if elf.len() < 4 || &elf[..4] != b"\x7fELF" {
        bail!("not an ELF file");
    }
    let mut s = TcpStream::connect_timeout(&addr(host, ELF_LOADER_PORT)?, Duration::from_secs(5))
        .context("the console's ELF loader (port 9021) does not answer: is the jailbreak loaded?")?;
    s.write_all(elf)?;
    s.flush()?;
    Ok(())
}

/// What the helper says to PAIR.
#[derive(Debug, Clone, PartialEq)]
pub struct HelperPin {
    pub pin: u32,
    pub account_id: String,
    pub user: String,
}

pub fn parse_pair_reply(line: &str) -> Result<HelperPin> {
    let v: Value = serde_json::from_str(line.trim()).context("the helper's answer is not JSON")?;
    if v["ok"] != true {
        bail!("the console's helper: {}", v["error"].as_str().unwrap_or("failed"));
    }
    let pin: u32 = v["pin"].as_str().and_then(|p| p.parse().ok()).ok_or_else(|| anyhow!("no PIN in the helper's answer"))?;
    let account_id = v["account_id"].as_str().unwrap_or_default().to_string();
    regist::account_id_b64(&account_id)?;
    Ok(HelperPin { pin, account_id, user: v["user"].as_str().unwrap_or("").to_string() })
}

fn helper_command(host: &str, cmd: &str, wait: Duration) -> Result<String> {
    let end = Instant::now() + wait;
    let mut s = loop {
        match TcpStream::connect_timeout(&addr(host, HELPER_PORT)?, Duration::from_secs(2)) {
            Ok(s) => break s,
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(300)),
            Err(e) => bail!("the pairing helper did not start on the console: {e}"),
        }
    };
    s.set_read_timeout(Some(Duration::from_secs(20)))?;
    s.write_all(format!("{cmd}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line)?;
    Ok(line)
}

/// The `status` of a STATUS answer (2 paired, 3 failed, 4 aborted).
pub fn confirm_status(line: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v["ok"] != true {
        return None;
    }
    v["status"].as_u64()
}

/// The keys a registration gives, as our store keeps them.
pub fn keys_of(r: &Registration, user: &str, account_id: &str) -> ConsoleKeys {
    ConsoleKeys {
        regist_key: r.regist_key.clone(),
        rp_key: r.rp_key.clone(),
        users: vec![UserKeys { name: if user.is_empty() { "PS5 user".into() } else { user.to_string() }, regist_key: r.regist_key.clone(), rp_key: r.rp_key.clone(), account_id: Some(account_id.to_string()) }],
    }
}

/// Pair with nothing typed: helper payload → PIN + account id → registration.
pub fn pair_auto(host: &str) -> Result<(ConsoleKeys, String)> {
    let st = crate::ddp::probe(host, Duration::from_secs(3)).context("the PS5 does not answer on the network")?;
    if st.code != 200 {
        bail!("the PS5 is resting: wake it first");
    }
    // A helper from an earlier try still holds its port: ask it to go, so this one can listen.
    if helper_command(host, "QUIT", Duration::from_millis(500)).is_ok() {
        std::thread::sleep(Duration::from_secs(1));
    }
    send_elf(host, HELPER_ELF)?;
    let line = helper_command(host, &format!("PAIR {}", st.system_version), Duration::from_secs(15))?;
    let p = parse_pair_reply(&line)?;
    let r = regist::register(host, &p.account_id, p.pin);
    // The console finalises a registration only when asked (sceRemoteplayConfirmDeviceRegist):
    // until then sessions are refused (80108b13). Ask until it says paired, failed or aborted.
    let mut confirmed = None;
    if r.is_ok() {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            if let Ok(line) = helper_command(host, "STATUS", Duration::from_secs(2)) {
                if let Some(s) = confirm_status(&line) {
                    if s >= 2 {
                        confirmed = Some(s);
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let _ = helper_command(host, "QUIT", Duration::from_secs(2));
    let r = r?;
    match confirmed {
        Some(2) => {}
        Some(s) => bail!("the console did not confirm the pairing (status {s})"),
        None => bail!("the console never confirmed the pairing"),
    }
    Ok((keys_of(&r, &p.user, &p.account_id), p.user))
}

/// Pair with the PIN the console's Link Device screen shows, as `account_id` (number or base64).
pub fn pair_with_pin(host: &str, pin: u32, account_id: &str, user: &str) -> Result<ConsoleKeys> {
    let a = regist::account_id_b64(account_id)?;
    let r = regist::register(host, &a, pin)?;
    Ok(keys_of(&r, user, &a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_helpers_answer() {
        let p = parse_pair_reply(r#"{"ok":true,"pin":"01234567","account_id":"AQAAAAAAAAA=","user":"Player1"}"#).unwrap();
        assert_eq!(p, HelperPin { pin: 1234567, account_id: "AQAAAAAAAAA=".into(), user: "Player1".into() });
        let e = parse_pair_reply(r#"{"ok":false,"error":"no signed-in user with an activated PSN account"}"#).unwrap_err();
        assert!(e.to_string().contains("no signed-in user"));
        assert!(parse_pair_reply(r#"{"ok":true,"pin":"1","account_id":"bad"}"#).is_err());
    }

    #[test]
    fn reads_the_confirm_status() {
        assert_eq!(confirm_status(r#"{"ok":true,"rc":"0x00000000","status":2,"err":"0x00000000"}"#), Some(2));
        assert_eq!(confirm_status(r#"{"ok":false,"error":"x"}"#), None);
    }

    #[test]
    fn the_helper_is_an_elf_and_only_elves_are_sent() {
        assert_eq!(&HELPER_ELF[..4], b"\x7fELF");
        assert!(send_elf("127.0.0.1", b"not an elf").is_err());
    }

    #[test]
    fn keys_of_a_registration_name_the_user() {
        let r = Registration { regist_key: "aa".into(), rp_key: "bb".into(), ..Default::default() };
        let k = keys_of(&r, "Player1", "AQAAAAAAAAA=");
        assert_eq!(k.users[0].name, "Player1");
        assert_eq!(k.users[0].account_id.as_deref(), Some("AQAAAAAAAAA="));
    }
}
