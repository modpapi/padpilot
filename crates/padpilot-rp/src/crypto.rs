// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stream crypto. ECDH on secp256k1: each side signs its uncompressed public key with
//! HMAC-SHA256(handshake key); the shared secret is the x coordinate. GKCrypt per direction
//! (2 = ours, 3 = the console's): HMAC-SHA256(secret, [1, index, 0, handshake key, 1, 0]) gives
//! a 16-byte key and base IV; the keystream is AES-128 of (IV + key_pos/16, little-endian) and
//! each packet carries a 4-byte GMAC (AES-GCM tag over the packet, IV + key_pos/16) whose key
//! is re-derived every 45000 bytes of key position. Behaviour follows chiaki-ng (AGPL-3.0).

use aes::cipher::{BlockEncrypt, KeyInit};
use aes_gcm::aead::AeadInPlace;
use aes_gcm::aead::consts::U16;
use anyhow::{anyhow, bail, Result};
use hmac::{Hmac, Mac};
use k256::elliptic_curve::sec1::ToEncodedPoint;
use sha2::{Digest, Sha256};

pub const BLOCK: usize = 16;
pub const GMAC_SIZE: usize = 4;
const GMAC_REKEY_POS: u64 = 45000;
const GMAC_REKEY_IV_OFFSET: u64 = 44910;

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length");
    m.update(data);
    m.finalize().into_bytes().into()
}

/// `base + v`, `base` read as a little-endian 128-bit number.
pub fn counter_add(base: &[u8; BLOCK], v: u64) -> [u8; BLOCK] {
    u128::from_le_bytes(*base).wrapping_add(v as u128).to_le_bytes()
}

/// Our side of the key exchange.
pub struct Ecdh {
    secret: k256::SecretKey,
}

impl Ecdh {
    pub fn new() -> Ecdh {
        Ecdh { secret: k256::SecretKey::random(&mut rand::thread_rng()) }
    }

    /// Our uncompressed public key (65 bytes) and its HMAC signature.
    pub fn public_key_and_sig(&self, handshake_key: &[u8; 16]) -> (Vec<u8>, [u8; 32]) {
        let pk = self.secret.public_key().to_encoded_point(false).as_bytes().to_vec();
        let sig = hmac_sha256(handshake_key, &pk);
        (pk, sig)
    }

    /// The shared secret from the console's key, once its signature checks out.
    pub fn derive(&self, remote_pub: &[u8], remote_sig: &[u8], handshake_key: &[u8; 16]) -> Result<[u8; 32]> {
        if hmac_sha256(handshake_key, remote_pub).as_slice() != remote_sig {
            bail!("the console's key exchange signature does not match");
        }
        let remote = k256::PublicKey::from_sec1_bytes(remote_pub).map_err(|_| anyhow!("invalid ECDH public key from the console"))?;
        let shared = k256::ecdh::diffie_hellman(self.secret.to_nonzero_scalar(), remote.as_affine());
        Ok((*shared.raw_secret_bytes()).into())
    }
}

impl Default for Ecdh {
    fn default() -> Self { Ecdh::new() }
}

fn gmac_key(index: u64, key_base: &[u8; BLOCK], iv: &[u8; BLOCK]) -> [u8; BLOCK] {
    let mut data = [0u8; 32];
    data[..16].copy_from_slice(key_base);
    data[16..].copy_from_slice(&counter_add(iv, index.wrapping_mul(GMAC_REKEY_IV_OFFSET)));
    let md = Sha256::digest(data);
    std::array::from_fn(|i| md[i] ^ md[i + 16])
}

/// One direction's stream cipher and MAC.
pub struct GkCrypt {
    cipher: aes::Aes128,
    pub(crate) iv: [u8; BLOCK],
    gmac_base: [u8; BLOCK],
    gmac_index: u64,
    gmac_current: [u8; BLOCK],
}

impl GkCrypt {
    /// `index` 2 = what we send, 3 = what the console sends.
    pub fn new(index: u8, handshake_key: &[u8; 16], secret: &[u8; 32]) -> GkCrypt {
        let mut data = [0u8; 21];
        data[0] = 1;
        data[1] = index;
        data[3..19].copy_from_slice(handshake_key);
        data[19] = 1;
        let h = hmac_sha256(secret, &data);
        let key_base: [u8; 16] = h[..16].try_into().unwrap();
        let iv: [u8; 16] = h[16..].try_into().unwrap();
        let gmac_base = gmac_key(0, &key_base, &iv);
        GkCrypt { cipher: aes::Aes128::new(&key_base.into()), iv, gmac_base, gmac_index: 0, gmac_current: gmac_base }
    }

    /// XOR the keystream at `key_pos` into `buf` (encrypts and decrypts).
    pub fn apply(&self, key_pos: u64, buf: &mut [u8]) {
        let mut pos = key_pos;
        let mut i = 0;
        while i < buf.len() {
            let mut block = counter_add(&self.iv, pos / BLOCK as u64).into();
            self.cipher.encrypt_block(&mut block);
            let off = (pos % BLOCK as u64) as usize;
            let n = (BLOCK - off).min(buf.len() - i);
            for k in 0..n {
                buf[i + k] ^= block[off + k];
            }
            i += n;
            pos += n as u64;
        }
    }

    /// The 4-byte GMAC of `buf` at `key_pos`.
    pub fn gmac(&mut self, key_pos: u64, buf: &[u8]) -> [u8; GMAC_SIZE] {
        let iv = counter_add(&self.iv, key_pos / BLOCK as u64);
        let idx = key_pos.saturating_sub(1) / GMAC_REKEY_POS;
        let key = if idx > self.gmac_index {
            self.gmac_current = gmac_key(idx, &self.gmac_base, &self.iv);
            self.gmac_index = idx;
            self.gmac_current
        } else if idx < self.gmac_index {
            if idx == 0 { self.gmac_base } else { gmac_key(idx, &self.gmac_base, &self.iv) }
        } else {
            self.gmac_current
        };
        let gcm = aes_gcm::AesGcm::<aes::Aes128, U16>::new(&key.into());
        let mut empty: Vec<u8> = Vec::new();
        let tag = gcm.encrypt_in_place_detached(&iv.into(), buf, &mut empty).expect("GCM over nothing");
        [tag[0], tag[1], tag[2], tag[3]]
    }
}

fn seq32_gt(a: u32, b: u32) -> bool { a != b && (a.wrapping_sub(b) as i32) > 0 }
fn seq32_lt(a: u32, b: u32) -> bool { a != b && (a.wrapping_sub(b) as i32) < 0 }

/// The console's key position high word (packets carry only the low 32 bits).
#[derive(Default)]
pub struct KeyState {
    prev: u64,
}

impl KeyState {
    pub fn request_pos(&mut self, low: u32, commit: bool) -> u64 {
        let prev_low = self.prev as u32;
        let mut high = (self.prev >> 32) as u32;
        if seq32_gt(low, prev_low) && low < prev_low {
            high = high.wrapping_add(1);
        } else if seq32_lt(low, prev_low) && low > prev_low && high > 0 {
            high -= 1;
        }
        let r = ((high as u64) << 32) | low as u64;
        if commit {
            self.prev = r;
        }
        r
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_add_is_little_endian_128() {
        let mut b = [0u8; 16];
        b[0] = 0xff;
        let r = counter_add(&b, 1);
        assert_eq!((r[0], r[1]), (0, 1));
        assert_eq!(counter_add(&[0xff; 16], 1), [0u8; 16]);
    }

    #[test]
    fn ecdh_sides_agree_and_check_signatures() {
        let hk = [7u8; 16];
        let (a, b) = (Ecdh::new(), Ecdh::new());
        let (pa, sa) = a.public_key_and_sig(&hk);
        let (pb, sb) = b.public_key_and_sig(&hk);
        assert_eq!(pa.len(), 65);
        assert_eq!(a.derive(&pb, &sb, &hk).unwrap(), b.derive(&pa, &sa, &hk).unwrap());
        assert!(a.derive(&pb, &sb, &[8u8; 16]).is_err(), "wrong handshake key");
    }

    #[test]
    fn gkcrypt_applies_at_any_position_and_both_ways() {
        let g = GkCrypt::new(2, &[1u8; 16], &[2u8; 32]);
        let plain = b"hello takion world, more than one block".to_vec();
        let mut x = plain.clone();
        g.apply(37, &mut x);
        assert_ne!(x, plain);
        // Encrypting a slice in two parts gives the same as at once.
        let mut y = plain.clone();
        let (a, b) = y.split_at_mut(5);
        g.apply(37, a);
        g.apply(42, b);
        assert_eq!(x, y);
        g.apply(37, &mut x);
        assert_eq!(x, plain);
        assert_ne!(GkCrypt::new(3, &[1u8; 16], &[2u8; 32]).iv, g.iv, "directions differ");
    }

    #[test]
    fn gmac_is_deterministic_and_rekeys() {
        let mut g = GkCrypt::new(3, &[1u8; 16], &[2u8; 32]);
        let t1 = g.gmac(100, b"packet");
        assert_eq!(t1, g.gmac(100, b"packet"));
        assert_ne!(t1, g.gmac(100, b"packez"));
        let far = g.gmac(90_000 + 16, b"packet");
        assert_eq!(far, g.gmac(90_000 + 16, b"packet"));
        // Going back to an early position after a rekey still gives the original tag.
        assert_eq!(t1, g.gmac(100, b"packet"));
    }

    #[test]
    fn key_state_extends_the_low_word() {
        let mut k = KeyState::default();
        assert_eq!(k.request_pos(0xffff_ff00, true), 0xffff_ff00);
        assert_eq!(k.request_pos(0x10, true), 0x1_0000_0010, "wrapped forward");
        assert_eq!(k.request_pos(0xffff_fff0, false), 0xffff_fff0, "slightly behind, before the wrap");
    }
}

