// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `TakionMessage` protobuf messages the stream uses, in proto2 wire format by hand.
//! Field numbers per chiaki-ng's takion.proto (AGPL-3.0).

use anyhow::{bail, Result};

pub mod kind {
    pub const BIG: u64 = 0;
    pub const BANG: u64 = 1;
    pub const HEARTBEAT: u64 = 3;
    pub const CORRUPTFRAME: u64 = 5;
    pub const DISCONNECT: u64 = 8;
    pub const STREAMINFO: u64 = 13;
    pub const STREAMINFOACK: u64 = 14;
    pub const CONNECTIONQUALITY: u64 = 16;
    pub const CONTROLLERCONNECTION: u64 = 21;
    pub const IDRREQUEST: u64 = 25;
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub fn put_u(out: &mut Vec<u8>, field: u32, v: u64) {
    put_varint(out, (field as u64) << 3);
    put_varint(out, v);
}

pub fn put_bytes(out: &mut Vec<u8>, field: u32, v: &[u8]) {
    put_varint(out, ((field as u64) << 3) | 2);
    put_varint(out, v.len() as u64);
    out.extend_from_slice(v);
}

fn wrap(kind: u64, field: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_u(&mut out, 1, kind);
    put_bytes(&mut out, field, payload);
    out
}

/// A message that is only its type (HEARTBEAT, STREAMINFOACK, IDRREQUEST).
pub fn bare(kind: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_u(&mut out, 1, kind);
    out
}

pub struct Big<'a> {
    pub client_version: u32,
    pub session_key: &'a str,
    pub launch_spec_b64: &'a str,
    pub ecdh_pub_key: &'a [u8],
    pub ecdh_sig: &'a [u8],
}

pub fn big(b: &Big) -> Vec<u8> {
    let mut p = Vec::new();
    put_u(&mut p, 1, b.client_version as u64);
    put_bytes(&mut p, 2, b.session_key.as_bytes());
    put_bytes(&mut p, 3, b.launch_spec_b64.as_bytes());
    put_bytes(&mut p, 4, &[0, 0, 0, 0]);
    put_bytes(&mut p, 5, b.ecdh_pub_key);
    put_bytes(&mut p, 6, b.ecdh_sig);
    wrap(kind::BIG, 2, &p)
}

/// A DualShock 4 (2) or DualSense (6) is connected.
pub fn controller_connection(dualsense: bool) -> Vec<u8> {
    let mut p = Vec::new();
    put_u(&mut p, 2, 1);
    put_u(&mut p, 3, if dualsense { 6 } else { 2 });
    wrap(kind::CONTROLLERCONNECTION, 22, &p)
}

/// Frames `start..=end` were lost.
pub fn corrupt_frame(start: u16, end: u16) -> Vec<u8> {
    let mut p = Vec::new();
    put_u(&mut p, 1, start as u64);
    put_u(&mut p, 2, end as u64);
    wrap(kind::CORRUPTFRAME, 6, &p)
}

pub fn disconnect(reason: &str) -> Vec<u8> {
    let mut p = Vec::new();
    put_bytes(&mut p, 1, reason.as_bytes());
    wrap(kind::DISCONNECT, 10, &p)
}

#[derive(Debug, Clone)]
pub enum Value {
    Varint(u64),
    Bytes(Vec<u8>),
    Fixed(u64),
}

/// Every field of a message, uninterpreted.
pub fn fields(mut buf: &[u8]) -> Result<Vec<(u32, Value)>> {
    fn varint(buf: &mut &[u8]) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let Some((&b, rest)) = buf.split_first() else { bail!("varint past the end") };
            *buf = rest;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        bail!("varint too long")
    }
    let mut out = Vec::new();
    while !buf.is_empty() {
        let key = varint(&mut buf)?;
        let field = (key >> 3) as u32;
        let take = |buf: &mut &[u8], n: usize| -> Result<Vec<u8>> {
            if buf.len() < n {
                bail!("field {field} past the end");
            }
            let v = buf[..n].to_vec();
            *buf = &buf[n..];
            Ok(v)
        };
        let v = match key & 7 {
            0 => Value::Varint(varint(&mut buf)?),
            1 => Value::Fixed(u64::from_le_bytes(take(&mut buf, 8)?.try_into().unwrap())),
            2 => {
                let n = varint(&mut buf)? as usize;
                Value::Bytes(take(&mut buf, n)?)
            }
            5 => Value::Fixed(u32::from_le_bytes(take(&mut buf, 4)?.try_into().unwrap()) as u64),
            w => bail!("wire type {w} not supported"),
        };
        out.push((field, v));
    }
    Ok(out)
}

pub fn get_u(f: &[(u32, Value)], field: u32) -> Option<u64> {
    f.iter().find_map(|(n, v)| match v { Value::Varint(x) if *n == field => Some(*x), _ => None })
}

pub fn get_bytes(f: &[(u32, Value)], field: u32) -> Option<&[u8]> {
    f.iter().find_map(|(n, v)| match v { Value::Bytes(x) if *n == field => Some(x.as_slice()), _ => None })
}

fn get_fixed(f: &[(u32, Value)], field: u32) -> Option<u64> {
    f.iter().find_map(|(n, v)| match v { Value::Fixed(x) if *n == field => Some(*x), _ => None })
}

#[derive(Debug)]
pub struct Bang {
    pub version_accepted: bool,
    pub encrypted_key_accepted: bool,
    pub ecdh_pub_key: Vec<u8>,
    pub ecdh_sig: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
    /// Annex-B parameter sets (SPS/PPS, and VPS for HEVC).
    pub video_header: Vec<u8>,
}

#[derive(Debug)]
pub struct StreamInfo {
    pub resolutions: Vec<Resolution>,
    pub audio_header: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct Quality {
    pub target_bitrate: Option<u32>,
    pub upstream_bitrate: Option<u32>,
    pub upstream_loss: Option<f32>,
    pub rtt: Option<f64>,
    pub loss: Option<u64>,
}

pub enum Message {
    Bang(Bang),
    StreamInfo(StreamInfo),
    Disconnect(String),
    Quality(Quality),
    Other(u64),
}

pub fn decode(buf: &[u8]) -> Result<Message> {
    let f = fields(buf)?;
    let Some(k) = get_u(&f, 1) else { bail!("message without a type") };
    let sub = |n| fields(get_bytes(&f, n).unwrap_or_default());
    Ok(match k {
        kind::BANG => {
            let p = sub(3)?;
            Message::Bang(Bang {
                encrypted_key_accepted: get_u(&p, 3).unwrap_or(0) != 0,
                version_accepted: get_u(&p, 4).unwrap_or(0) != 0,
                ecdh_pub_key: get_bytes(&p, 8).unwrap_or_default().to_vec(),
                ecdh_sig: get_bytes(&p, 9).unwrap_or_default().to_vec(),
            })
        }
        kind::STREAMINFO => {
            let p = sub(15)?;
            let mut resolutions = Vec::new();
            for (n, v) in &p {
                if let (1, Value::Bytes(r)) = (*n, v) {
                    let r = fields(r)?;
                    resolutions.push(Resolution {
                        width: get_u(&r, 1).unwrap_or(0) as u32,
                        height: get_u(&r, 2).unwrap_or(0) as u32,
                        video_header: get_bytes(&r, 3).unwrap_or_default().to_vec(),
                    });
                }
            }
            Message::StreamInfo(StreamInfo { resolutions, audio_header: get_bytes(&p, 2).unwrap_or_default().to_vec() })
        }
        kind::DISCONNECT => Message::Disconnect(String::from_utf8_lossy(get_bytes(&sub(10)?, 1).unwrap_or_default()).into_owned()),
        kind::CONNECTIONQUALITY => {
            let p = sub(17)?;
            Message::Quality(Quality {
                target_bitrate: get_u(&p, 1).map(|v| v as u32),
                upstream_bitrate: get_u(&p, 2).map(|v| v as u32),
                upstream_loss: get_fixed(&p, 3).map(|v| f32::from_bits(v as u32)),
                rtt: get_fixed(&p, 5).map(f64::from_bits),
                loss: get_u(&p, 6),
            })
        }
        other => Message::Other(other),
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_roundtrip() {
        for v in [0u64, 1, 127, 128, 300, 1 << 40] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            let f = fields(&{ let mut m = vec![0x08]; m.extend_from_slice(&b); m }).unwrap();
            assert_eq!(get_u(&f, 1), Some(v));
        }
    }

    #[test]
    fn bare_and_big_shapes() {
        assert_eq!(bare(kind::HEARTBEAT), vec![0x08, 0x03]);
        let m = big(&Big { client_version: 12, session_key: "sk", launch_spec_b64: "ls", ecdh_pub_key: &[1, 2], ecdh_sig: &[3] });
        let f = fields(&m).unwrap();
        assert_eq!(get_u(&f, 1), Some(kind::BIG));
        let p = fields(get_bytes(&f, 2).unwrap()).unwrap();
        assert_eq!(get_u(&p, 1), Some(12));
        assert_eq!(get_bytes(&p, 2), Some(&b"sk"[..]));
        assert_eq!(get_bytes(&p, 3), Some(&b"ls"[..]));
        assert_eq!(get_bytes(&p, 4), Some(&[0u8, 0, 0, 0][..]));
        assert_eq!(get_bytes(&p, 5), Some(&[1u8, 2][..]));
        assert_eq!(get_bytes(&p, 6), Some(&[3u8][..]));
    }

    #[test]
    fn decodes_bang_and_streaminfo() {
        let mut bang = Vec::new();
        put_u(&mut bang, 3, 1);
        put_u(&mut bang, 4, 1);
        put_bytes(&mut bang, 8, &[9; 65]);
        put_bytes(&mut bang, 9, &[7; 32]);
        let mut m = Vec::new();
        put_u(&mut m, 1, kind::BANG);
        put_bytes(&mut m, 3, &bang);
        match decode(&m).unwrap() {
            Message::Bang(b) => {
                assert!(b.version_accepted && b.encrypted_key_accepted);
                assert_eq!((b.ecdh_pub_key.len(), b.ecdh_sig.len()), (65, 32));
            }
            _ => panic!("not a bang"),
        }
        let mut res = Vec::new();
        put_u(&mut res, 1, 1920);
        put_u(&mut res, 2, 1080);
        put_bytes(&mut res, 3, &[0, 0, 0, 1, 0x40]);
        let mut si = Vec::new();
        put_bytes(&mut si, 1, &res);
        put_bytes(&mut si, 2, &[2, 16, 0, 0, 0xbb, 0x80, 0, 0, 1, 0xe0]);
        let mut m = Vec::new();
        put_u(&mut m, 1, kind::STREAMINFO);
        put_bytes(&mut m, 15, &si);
        match decode(&m).unwrap() {
            Message::StreamInfo(s) => {
                assert_eq!((s.resolutions[0].width, s.resolutions[0].height), (1920, 1080));
                assert_eq!(s.audio_header.len(), 10);
            }
            _ => panic!("not stream info"),
        }
    }

    #[test]
    fn disconnect_and_controller_roundtrip() {
        match decode(&disconnect("bye")).unwrap() {
            Message::Disconnect(r) => assert_eq!(r, "bye"),
            _ => panic!(),
        }
        let f = fields(&controller_connection(false)).unwrap();
        assert_eq!(get_u(&f, 1), Some(kind::CONTROLLERCONNECTION));
        assert_eq!(get_u(&fields(get_bytes(&f, 22).unwrap()).unwrap(), 3), Some(2));
    }
}

