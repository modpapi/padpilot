//! Pairing keys: what a console gave us when a user was paired (regist key, RP key), per console.
//! Imported from PS5Upload's store, kept in our own sealed file. Never logged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One paired PS5 user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserKeys {
    pub name: String,
    pub regist_key: String,
    pub rp_key: String,
    #[serde(default)]
    pub account_id: Option<String>,
}

/// A console's keys: the default user's, and every paired user's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsoleKeys {
    pub regist_key: String,
    pub rp_key: String,
    #[serde(default)]
    pub users: Vec<UserKeys>,
}

/// `base64(nonce || AES-256-GCM(plain))` (the same format PS5Upload seals with).
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Result<String> {
    use rand::RngCore;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("{e}"))?;
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| anyhow!("could not seal"))?;
    let mut blob = nonce.to_vec();
    blob.extend_from_slice(&ct);
    Ok(base64::engine::general_purpose::STANDARD.encode(blob))
}

/// What [`seal`] sealed under `key`; None for anything else.
pub fn open_sealed(key: &[u8; 32], blob: &str) -> Option<Vec<u8>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(blob).ok()?;
    if bytes.len() < 12 {
        return None;
    }
    let (n, ct) = bytes.split_at(12);
    Aes256Gcm::new_from_slice(key).ok()?.decrypt(Nonce::from_slice(n), ct).ok()
}

fn read_key(path: &Path) -> Result<[u8; 32]> {
    let b = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    <[u8; 32]>::try_from(b.as_slice()).map_err(|_| anyhow!("{} is not a 32-byte key", path.display()))
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(|x| x.trim().to_ascii_lowercase()).filter(|x| !x.is_empty())
}

/// Keys from PS5Upload's store (`<data>/state/console-keys.{key,json}`), by console address.
pub fn import_ps5upload(state_dir: &Path) -> Result<BTreeMap<String, ConsoleKeys>> {
    let key = read_key(&state_dir.join("console-keys.key"))?;
    let file: Value = serde_json::from_slice(&std::fs::read(state_dir.join("console-keys.json"))?)?;
    let mut out = BTreeMap::new();
    for (host, blob) in file["consoles"].as_object().into_iter().flatten() {
        let Some(plain) = blob.as_str().and_then(|b| open_sealed(&key, b)) else { continue };
        let Ok(c) = serde_json::from_slice::<Value>(&plain) else { continue };
        // PS5Upload keeps the user list as JSON inside a string; accept a plain array too.
        let list: Value = match &c["rp_users"] {
            Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
            other => other.clone(),
        };
        let users: Vec<UserKeys> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| Some(UserKeys { name: u["name"].as_str().unwrap_or("?").to_string(), regist_key: s(u, "wake_regist_key")?, rp_key: s(u, "wake_rp_key")?, account_id: u["account_id"].as_str().map(str::to_string) }))
            .collect();
        let (Some(regist_key), Some(rp_key)) = (s(&c, "wake_regist_key").or_else(|| users.first().map(|u| u.regist_key.clone())), s(&c, "wake_rp_key").or_else(|| users.first().map(|u| u.rp_key.clone()))) else {
            continue;
        };
        out.insert(host.to_ascii_lowercase(), ConsoleKeys { regist_key, rp_key, users });
    }
    Ok(out)
}

/// PS5Upload's state folder: `PS5UPLOAD_DATA_DIR`, else `~/.ps5upload`, then `state`.
pub fn ps5upload_state_dir() -> Option<PathBuf> {
    let data = std::env::var_os("PS5UPLOAD_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(|h| PathBuf::from(h).join(".ps5upload")))?;
    Some(data.join("state"))
}

/// Our own sealed store: `<dir>/keys.key` and `<dir>/keys.json`.
pub struct KeyStore {
    dir: PathBuf,
    key: [u8; 32],
    map: BTreeMap<String, ConsoleKeys>,
}

impl KeyStore {
    pub fn open(dir: &Path) -> Result<KeyStore> {
        std::fs::create_dir_all(dir)?;
        let kp = dir.join("keys.key");
        let key = if kp.exists() {
            read_key(&kp)?
        } else {
            use rand::RngCore;
            let mut k = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut k);
            std::fs::write(&kp, k)?;
            k
        };
        let mut map = BTreeMap::new();
        if let Ok(text) = std::fs::read(dir.join("keys.json")) {
            let file: BTreeMap<String, String> = serde_json::from_slice(&text).unwrap_or_default();
            for (host, blob) in file {
                if let Some(c) = open_sealed(&key, &blob).and_then(|p| serde_json::from_slice(&p).ok()) {
                    map.insert(host, c);
                }
            }
        }
        Ok(KeyStore { dir: dir.to_path_buf(), key, map })
    }

    pub fn get(&self, host: &str) -> Option<&ConsoleKeys> { self.map.get(&host.to_ascii_lowercase()) }
    pub fn set(&mut self, host: &str, keys: ConsoleKeys) { self.map.insert(host.to_ascii_lowercase(), keys); }
    pub fn hosts(&self) -> Vec<String> { self.map.keys().cloned().collect() }

    pub fn save(&self) -> Result<()> {
        let mut file = BTreeMap::new();
        for (h, c) in &self.map {
            file.insert(h.clone(), seal(&self.key, &serde_json::to_vec(c)?)?);
        }
        let tmp = self.dir.join("keys.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&file)?)?;
        std::fs::rename(tmp, self.dir.join("keys.json"))?;
        Ok(())
    }

    /// Add every console PS5Upload knows that we don't; how many.
    pub fn import_from_ps5upload(&mut self) -> Result<usize> {
        let dir = ps5upload_state_dir().ok_or_else(|| anyhow!("no PS5Upload data folder"))?;
        let mut n = 0;
        for (h, c) in import_ps5upload(&dir)? {
            if !self.map.contains_key(&h) {
                self.map.insert(h, c);
                n += 1;
            }
        }
        Ok(n)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn seal_roundtrip_and_wrong_key() {
        let k = [7u8; 32];
        let blob = seal(&k, b"secret").unwrap();
        assert_eq!(open_sealed(&k, &blob).unwrap(), b"secret");
        assert!(open_sealed(&[8u8; 32], &blob).is_none());
        assert!(open_sealed(&k, "not base64!").is_none());
    }

    #[test]
    fn imports_ps5upload_store() {
        let dir = tempfile::tempdir().unwrap();
        let key = [3u8; 32];
        std::fs::write(dir.path().join("console-keys.key"), key).unwrap();
        let creds = json!({"wake_regist_key": "AABB", "wake_rp_key": "CCDD", "wake_credential": "123",
                           "rp_users": json!([{"name": "Player1", "account_id": "x", "wake_regist_key": "AABB", "wake_rp_key": "CCDD"}]).to_string()});
        let file = json!({"version": 1, "consoles": {"192.0.2.10": seal(&key, creds.to_string().as_bytes()).unwrap()}});
        std::fs::write(dir.path().join("console-keys.json"), file.to_string()).unwrap();
        let got = import_ps5upload(dir.path()).unwrap();
        let c = &got["192.0.2.10"];
        assert_eq!(c.regist_key, "aabb");
        assert_eq!(c.rp_key, "ccdd");
        assert_eq!(c.users[0].name, "Player1");
    }

    #[test]
    fn own_store_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = KeyStore::open(dir.path()).unwrap();
        s.set("10.0.0.5", ConsoleKeys { regist_key: "aa".into(), rp_key: "bb".into(), users: vec![] });
        s.save().unwrap();
        let text = std::fs::read_to_string(dir.path().join("keys.json")).unwrap();
        assert!(!text.contains("\"aa\""), "keys are sealed on disk");
        let again = KeyStore::open(dir.path()).unwrap();
        assert_eq!(again.get("10.0.0.5").unwrap().rp_key, "bb");
    }
}

