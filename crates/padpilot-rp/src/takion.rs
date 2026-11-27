// SPDX-License-Identifier: AGPL-3.0-or-later
//! Takion: Remote Play's SCTP-like transport over UDP 9296. A datagram's low nibble is its kind
//! (0 control chunk, 2 video, 3 audio, 5 congestion, 6/7 feedback). Control chunks: INIT,
//! INIT_ACK, COOKIE, COOKIE_ACK, DATA, DATA_ACK. After the key exchange every packet carries a
//! 4-byte GMAC and its key position; AV payloads are encrypted. Behaviour follows chiaki-ng.

use std::collections::BTreeMap;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};

use crate::crypto::{GkCrypt, KeyState, BLOCK, GMAC_SIZE};

const A_RWND: u32 = 0x19000;
const STREAMS: u16 = 0x64;
const HEADER: usize = 0x10;
const COOKIE: usize = 0x20;

pub const PACKET_CONTROL: u8 = 0;
pub const PACKET_VIDEO: u8 = 2;
pub const PACKET_AUDIO: u8 = 3;
pub const PACKET_CONGESTION: u8 = 5;
pub const PACKET_FEEDBACK_STATE: u8 = 6;
pub const PACKET_FEEDBACK_HISTORY: u8 = 1;

const CHUNK_DATA: u8 = 0;
const CHUNK_INIT: u8 = 1;
const CHUNK_INIT_ACK: u8 = 2;
const CHUNK_DATA_ACK: u8 = 3;
const CHUNK_COOKIE: u8 = 0xa;
const CHUNK_COOKIE_ACK: u8 = 0xb;

pub const DATA_TYPE_PROTOBUF: u8 = 0;

pub const MTU_LAN: u32 = 1454;

fn mac_offset(kind: u8) -> Option<usize> {
    match kind {
        PACKET_CONTROL => Some(5),
        PACKET_VIDEO | PACKET_AUDIO => Some(0xa),
        PACKET_CONGESTION => Some(7),
        _ => None,
    }
}

fn key_pos_offset(kind: u8) -> Option<usize> {
    match kind {
        PACKET_CONTROL => Some(9),
        PACKET_VIDEO | PACKET_AUDIO => Some(0xe),
        PACKET_CONGESTION => Some(0xb),
        _ => None,
    }
}

fn be16(b: &[u8]) -> u16 { u16::from_be_bytes([b[0], b[1]]) }
fn be32(b: &[u8]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }
fn seq32_lt(a: u32, b: u32) -> bool { a != b && (a.wrapping_sub(b) as i32) < 0 }

/// One video or audio packet, payload decrypted.
#[derive(Debug, Clone)]
pub struct AvPacket {
    pub is_video: bool,
    pub packet_index: u16,
    pub frame_index: u16,
    pub unit_index: u16,
    pub units_in_frame_total: u16,
    pub units_in_frame_fec: u16,
    pub codec: u8,
    pub adaptive_stream_index: u8,
    pub is_haptics: bool,
    pub key_pos: u64,
    pub data: Vec<u8>,
}

pub enum Event {
    /// A data message, in order: its type (0 protobuf) and body.
    Data(u8, Vec<u8>),
    Av(AvPacket),
}

/// A control chunk header: tag, MAC (zero), key position, chunk type, flags, length.
pub fn control_header(tag: u32, key_pos: u64, chunk: u8, flags: u8, data_len: usize) -> [u8; HEADER] {
    let mut h = [0u8; HEADER];
    h[0..4].copy_from_slice(&tag.to_be_bytes());
    h[8..12].copy_from_slice(&(key_pos as u32).to_be_bytes());
    h[0xc] = chunk;
    h[0xd] = flags;
    h[0xe..0x10].copy_from_slice(&((data_len + 4) as u16).to_be_bytes());
    h
}

/// Video/audio packet layout (Takion v12).
pub fn parse_av(buf: &[u8], key_state: &mut KeyState) -> Option<AvPacket> {
    let is_video = buf[0] & 0xf == PACKET_VIDEO;
    let nalu_info = (buf[0] >> 4) & 1 != 0;
    let av = &buf[1..];
    if av.len() < if is_video { 0x18 } else { 0x14 } {
        return None;
    }
    let dword2 = be32(&av[4..8]);
    let (unit_index, total, fec) = if is_video {
        (((dword2 >> 0x15) & 0x7ff) as u16, (((dword2 >> 0xa) & 0x7ff) + 1) as u16, (dword2 & 0x3ff) as u16)
    } else {
        (((dword2 >> 0x18) & 0xff) as u16, (((dword2 >> 0x10) & 0xff) + 1) as u16, (dword2 & 0xffff) as u16)
    };
    let key_pos = key_state.request_pos(be32(&av[0xd..0x11]), true);
    let mut p = 0x11;
    let mut adaptive = 0;
    if is_video {
        adaptive = av[p + 2] >> 5;
        p += 3;
    } else {
        p += 1;
    }
    if nalu_info {
        p += 3;
    }
    let mut haptics = false;
    if !is_video {
        haptics = av.get(p) == Some(&0x02);
        p += 1;
    }
    if p > av.len() {
        return None;
    }
    Some(AvPacket {
        is_video,
        packet_index: be16(&av[0..2]),
        frame_index: be16(&av[2..4]),
        unit_index,
        units_in_frame_total: total,
        units_in_frame_fec: fec,
        codec: av[8],
        adaptive_stream_index: adaptive,
        is_haptics: haptics,
        key_pos,
        data: av[p..].to_vec(),
    })
}

struct Unacked {
    seq: u32,
    pkt: Vec<u8>,
    sent: Instant,
    tries: u32,
}

pub struct Takion {
    sock: UdpSocket,
    pub mtu: u32,
    tag_local: u32,
    tag_remote: u32,
    seq_local: u32,
    key_pos_local: u64,
    pub gk_local: Option<GkCrypt>,
    pub gk_remote: Option<GkCrypt>,
    key_state: KeyState,
    seq_remote_next: u32,
    data_early: BTreeMap<u32, (u8, Vec<u8>)>,
    postponed: Vec<Vec<u8>>,
    unacked: Vec<Unacked>,
    pub av_received: u64,
    pub av_bad_mac: u64,
    pub data_resent: u64,
    pub last_rx: Instant,
    /// Longest silence between two packets from the console since the caller last reset it.
    pub rx_gap_max: Duration,
    closed: bool,
}

/// Socket receive buffer for the stream. Windows' default (64 KB) holds ~35 ms of a 15 Mbit/s
/// stream, so a short stall of the receiving thread overflowed it and cost whole frames.
pub const STREAM_RCVBUF: usize = 4 << 20;

/// The stream's UDP socket, with a large receive buffer (best effort).
fn stream_socket(addr: SocketAddr) -> Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let local: SocketAddr = if addr.is_ipv4() { "0.0.0.0:0".parse()? } else { "[::]:0".parse()? };
    let s = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP)).context("creating the stream socket")?;
    let _ = s.set_recv_buffer_size(STREAM_RCVBUF);
    s.bind(&local.into()).context("binding the stream socket")?;
    Ok(s.into())
}

impl Takion {
    /// Bind, connect to the console's stream port and run the INIT/COOKIE handshake.
    pub fn connect(addr: SocketAddr) -> Result<Takion> {
        let sock = stream_socket(addr)?;
        sock.connect(addr)?;
        let tag_local = rand::random::<u32>() | 1;
        let mut t = Takion {
            sock,
            mtu: MTU_LAN,
            tag_local,
            tag_remote: 0,
            seq_local: tag_local,
            key_pos_local: 0,
            gk_local: None,
            gk_remote: None,
            key_state: KeyState::default(),
            seq_remote_next: 0,
            data_early: BTreeMap::new(),
            postponed: Vec::new(),
            unacked: Vec::new(),
            av_received: 0,
            av_bad_mac: 0,
            data_resent: 0,
            last_rx: Instant::now(),
            rx_gap_max: Duration::ZERO,
            closed: false,
        };
        t.handshake()?;
        Ok(t)
    }

    fn recv(&self, buf: &mut [u8], timeout: Duration) -> Result<Option<usize>> {
        self.sock.set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
        match self.sock.recv(buf) {
            Ok(n) => Ok(Some(n)),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
            // An ICMP "port unreachable" from an earlier send surfaces here on Windows: not fatal.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => Ok(None),
            Err(e) => Err(anyhow!("receiving from the console: {e}")),
        }
    }

    fn handshake(&mut self) -> Result<()> {
        let mut init = vec![PACKET_CONTROL];
        init.extend_from_slice(&control_header(0, 0, CHUNK_INIT, 0, 0x10));
        init.extend_from_slice(&self.tag_local.to_be_bytes());
        init.extend_from_slice(&A_RWND.to_be_bytes());
        init.extend_from_slice(&STREAMS.to_be_bytes());
        init.extend_from_slice(&STREAMS.to_be_bytes());
        init.extend_from_slice(&self.seq_local.to_be_bytes());
        let mut buf = [0u8; 1500];
        let mut cookie = None;
        for _ in 0..3 {
            self.sock.send(&init)?;
            if let Some(n) = self.recv(&mut buf, Duration::from_secs(3))? {
                let (chunk, payload) = self.parse_control(&buf[..n])?;
                if chunk != CHUNK_INIT_ACK || payload.len() < 0x10 + COOKIE {
                    bail!("expected INIT_ACK, got chunk {chunk:#x}");
                }
                self.tag_remote = be32(&payload[0..4]);
                cookie = Some(payload[0x10..0x10 + COOKIE].to_vec());
                break;
            }
        }
        let cookie = cookie.ok_or_else(|| anyhow!("the console did not answer the stream INIT (UDP 9296)"))?;
        self.seq_remote_next = self.tag_remote;
        let mut msg = vec![PACKET_CONTROL];
        msg.extend_from_slice(&control_header(self.tag_remote, 0, CHUNK_COOKIE, 0, COOKIE));
        msg.extend_from_slice(&cookie);
        for _ in 0..3 {
            self.sock.send(&msg)?;
            let end = Instant::now() + Duration::from_secs(3);
            while let Some(n) = self.recv(&mut buf, end.saturating_duration_since(Instant::now()))? {
                match self.parse_control(&buf[..n]) {
                    Ok((CHUNK_COOKIE_ACK, _)) => return Ok(()),
                    Ok((CHUNK_INIT_ACK, _)) => continue,
                    Ok((c, _)) => bail!("expected COOKIE_ACK, got chunk {c:#x}"),
                    Err(_) => continue,
                }
                #[allow(unreachable_code)]
                {}
            }
        }
        bail!("the console did not acknowledge the stream cookie")
    }

    fn parse_control<'a>(&mut self, pkt: &'a [u8]) -> Result<(u8, &'a [u8])> {
        if pkt.first() != Some(&PACKET_CONTROL) || pkt.len() < 1 + HEADER {
            bail!("not a control message");
        }
        let m = &pkt[1..];
        if be32(&m[0..4]) != self.tag_local {
            bail!("control message for another session");
        }
        self.key_state.request_pos(be32(&m[8..12]), true);
        if m.len() != be16(&m[0xe..0x10]) as usize + 0xc {
            bail!("control message size mismatch");
        }
        Ok((m[0xc], &m[HEADER..]))
    }

    /// Our key position for `len` bytes (0 until the crypt is on).
    fn advance(&mut self, mut len: usize) -> u64 {
        if self.gk_local.is_none() {
            return 0;
        }
        len += len % BLOCK;
        let cur = self.key_pos_local;
        self.key_pos_local += len as u64;
        cur
    }

    fn seal(&mut self, pkt: &mut [u8], key_pos: u64) {
        let kind = pkt[0] & 0xf;
        let (mo, ko) = (mac_offset(kind).unwrap(), key_pos_offset(kind).unwrap());
        pkt[mo..mo + GMAC_SIZE].fill(0);
        if let Some(gk) = self.gk_local.as_mut() {
            let saved: [u8; 4] = pkt[ko..ko + 4].try_into().unwrap();
            if kind == PACKET_CONTROL || kind == PACKET_CONGESTION {
                pkt[ko..ko + 4].fill(0);
            }
            let mac = gk.gmac(key_pos, pkt);
            pkt[mo..mo + GMAC_SIZE].copy_from_slice(&mac);
            pkt[ko..ko + 4].copy_from_slice(&saved);
        }
    }

    fn send_raw(&self, pkt: &[u8]) -> Result<()> {
        match self.sock.send(pkt) {
            Ok(_) => Ok(()),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::WouldBlock) => Ok(()),
            Err(e) => Err(anyhow!("sending to the console: {e}")),
        }
    }

    fn send_data(&mut self, flags: u8, channel: u16, data: &[u8], first: bool) -> Result<()> {
        let key_pos = self.advance(data.len());
        let head = if first { 9 } else { 8 };
        let mut pkt = vec![PACKET_CONTROL];
        pkt.extend_from_slice(&control_header(self.tag_remote, key_pos, CHUNK_DATA, flags, head + data.len()));
        let seq = self.seq_local;
        self.seq_local = seq.wrapping_add(1);
        pkt.extend_from_slice(&seq.to_be_bytes());
        pkt.extend_from_slice(&channel.to_be_bytes());
        pkt.extend_from_slice(&[0, 0]);
        if first {
            pkt.push(0);
        }
        pkt.extend_from_slice(data);
        self.seal(&mut pkt, key_pos);
        self.send_raw(&pkt)?;
        if self.unacked.len() < 16 {
            self.unacked.push(Unacked { seq, pkt, sent: Instant::now(), tries: 1 });
        }
        Ok(())
    }

    /// Send a protobuf message on `channel`, split to the MTU.
    pub fn send_message(&mut self, channel: u16, msg: &[u8]) -> Result<()> {
        let room_max = self.mtu as usize - 50;
        if msg.len() + 26 <= room_max {
            return self.send_data(1, channel, msg, true);
        }
        let (mut pos, mut first) = (0, true);
        loop {
            let room = if first { room_max - 26 } else { room_max - 25 };
            if msg.len() - pos <= room {
                return self.send_data(1, channel, &msg[pos..], first);
            }
            self.send_data(0, channel, &msg[pos..pos + room], first)?;
            pos += room;
            first = false;
        }
    }

    fn send_data_ack(&mut self, seq: u32) -> Result<()> {
        let key_pos = self.advance(1 + HEADER + 0xc);
        let mut pkt = vec![PACKET_CONTROL];
        pkt.extend_from_slice(&control_header(self.tag_remote, key_pos, CHUNK_DATA_ACK, 0, 0xc));
        pkt.extend_from_slice(&seq.to_be_bytes());
        pkt.extend_from_slice(&A_RWND.to_be_bytes());
        pkt.extend_from_slice(&[0, 0, 0, 0]);
        self.seal(&mut pkt, key_pos);
        self.send_raw(&pkt)
    }

    /// The congestion report: packets received and lost since the last one.
    pub fn send_congestion(&mut self, received: u16, lost: u16) -> Result<()> {
        if self.gk_local.is_none() {
            return Ok(());
        }
        let key_pos = self.advance(0xf);
        let mut pkt = [0u8; 0xf];
        pkt[0] = PACKET_CONGESTION;
        pkt[3..5].copy_from_slice(&received.to_be_bytes());
        pkt[5..7].copy_from_slice(&lost.to_be_bytes());
        pkt[0xb..0xf].copy_from_slice(&(key_pos as u32).to_be_bytes());
        self.seal(&mut pkt, key_pos);
        self.send_raw(&pkt)
    }

    /// A controller feedback packet (6 state, 1 history): `[kind][seq u16][count][key pos u32][GMAC 4]`,
    /// then the payload encrypted at key pos + 16.
    pub fn send_feedback(&mut self, kind: u8, seq: u16, count: u8, payload: &[u8]) -> Result<()> {
        if self.gk_local.is_none() {
            return Ok(());
        }
        let key_pos = self.advance(payload.len() + BLOCK);
        let gk = self.gk_local.as_mut().unwrap();
        let mut pkt = Vec::with_capacity(0xc + payload.len());
        pkt.push(kind);
        pkt.extend_from_slice(&seq.to_be_bytes());
        pkt.push(count);
        pkt.extend_from_slice(&(key_pos as u32).to_be_bytes());
        pkt.extend_from_slice(&[0, 0, 0, 0]);
        let mut body = payload.to_vec();
        gk.apply(key_pos + BLOCK as u64, &mut body);
        pkt.extend_from_slice(&body);
        let mac = gk.gmac(key_pos, &pkt);
        pkt[8..12].copy_from_slice(&mac);
        self.send_raw(&pkt)
    }
    fn verify(&mut self, pkt: &mut [u8]) -> bool {
        let kind = pkt[0] & 0xf;
        let (Some(mo), Some(ko)) = (mac_offset(kind), key_pos_offset(kind)) else { return true };
        let Some(gk) = self.gk_remote.as_mut() else { return true };
        if pkt.len() < mo + GMAC_SIZE || pkt.len() < ko + 4 {
            return false;
        }
        let key_pos = self.key_state.request_pos(be32(&pkt[ko..ko + 4]), false);
        let got: [u8; 4] = pkt[mo..mo + GMAC_SIZE].try_into().unwrap();
        pkt[mo..mo + GMAC_SIZE].fill(0);
        let saved: [u8; 4] = pkt[ko..ko + 4].try_into().unwrap();
        if kind == PACKET_CONTROL || kind == PACKET_CONGESTION {
            pkt[ko..ko + 4].fill(0);
        }
        let want = gk.gmac(key_pos, pkt);
        pkt[ko..ko + 4].copy_from_slice(&saved);
        pkt[mo..mo + GMAC_SIZE].copy_from_slice(&got);
        want == got
    }

    fn resend_due(&mut self) {
        let now = Instant::now();
        let mut out = Vec::new();
        self.unacked.retain_mut(|u| {
            if now.duration_since(u.sent) < Duration::from_millis(200) {
                return true;
            }
            if u.tries >= 10 {
                return false;
            }
            u.tries += 1;
            u.sent = now;
            out.push(u.pkt.clone());
            true
        });
        for p in out {
            self.data_resent += 1;
            let _ = self.send_raw(&p);
        }
    }

    /// The next event, waiting up to `timeout`.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        self.resend_due();
        if self.gk_remote.is_some() && !self.postponed.is_empty() {
            let mut p = self.postponed.remove(0);
            if let Some(ev) = self.handle(&mut p)? {
                return Ok(Some(ev));
            }
        }
        if let Some(d) = self.pop_data()? {
            return Ok(Some(Event::Data(d.0, d.1)));
        }
        let mut buf = vec![0u8; 2048];
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let Some(n) = self.recv(&mut buf, left)? else { return Ok(None) };
            let now = Instant::now();
            self.rx_gap_max = self.rx_gap_max.max(now - self.last_rx);
            self.last_rx = now;
            let mut pkt = buf[..n].to_vec();
            if let Some(ev) = self.handle(&mut pkt)? {
                return Ok(Some(ev));
            }
            if let Some(d) = self.pop_data()? {
                return Ok(Some(Event::Data(d.0, d.1)));
            }
            if left.is_zero() {
                return Ok(None);
            }
        }
    }

    fn pop_data(&mut self) -> Result<Option<(u8, Vec<u8>)>> {
        let next = self.seq_remote_next;
        if let Some(d) = self.data_early.remove(&next) {
            self.seq_remote_next = next.wrapping_add(1);
            self.send_data_ack(next)?;
            return Ok(Some(d));
        }
        Ok(None)
    }

    fn handle(&mut self, pkt: &mut Vec<u8>) -> Result<Option<Event>> {
        if pkt.is_empty() {
            return Ok(None);
        }
        let kind = pkt[0] & 0xf;
        if (kind == PACKET_VIDEO || kind == PACKET_AUDIO) && self.gk_remote.is_none() {
            if self.postponed.len() < 256 {
                self.postponed.push(std::mem::take(pkt));
            }
            return Ok(None);
        }
        if !self.verify(pkt) {
            if kind == PACKET_VIDEO || kind == PACKET_AUDIO {
                self.av_bad_mac += 1;
            }
            return Ok(None);
        }
        match kind {
            PACKET_CONTROL => {
                let Ok((chunk, payload)) = self.parse_control(pkt) else { return Ok(None) };
                if chunk == CHUNK_DATA_ACK && payload.len() >= 4 {
                    let cum = be32(&payload[0..4]);
                    self.unacked.retain(|u| u.seq != cum && !seq32_lt(u.seq, cum));
                } else if chunk == CHUNK_DATA && payload.len() >= 9 {
                    let seq = be32(&payload[0..4]);
                    if seq32_lt(seq, self.seq_remote_next) {
                        self.send_data_ack(self.seq_remote_next.wrapping_sub(1))?;
                    } else {
                        self.data_early.insert(seq, (payload[8], payload[9..].to_vec()));
                    }
                }
                Ok(None)
            }
            PACKET_VIDEO | PACKET_AUDIO => {
                let Some(mut av) = parse_av(pkt, &mut self.key_state) else { return Ok(None) };
                if let Some(gk) = self.gk_remote.as_ref() {
                    gk.apply(av.key_pos + BLOCK as u64, &mut av.data);
                }
                self.av_received += 1;
                Ok(Some(Event::Av(av)))
            }
            _ => Ok(None),
        }
    }

    /// Say goodbye (a DISCONNECT message) once.
    pub fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.send_message(1, &crate::proto::disconnect("Client Disconnecting"));
        }
    }
}

impl Drop for Takion {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_socket_has_a_large_receive_buffer() {
        let s = socket2::Socket::from(stream_socket("127.0.0.1:9".parse().unwrap()).unwrap());
        assert!(s.recv_buffer_size().unwrap() >= STREAM_RCVBUF / 2, "got {}", s.recv_buffer_size().unwrap());
    }

    /// A fake console: answers INIT and COOKIE, then sends one DATA message and records our packets.
    fn fake_console() -> (SocketAddr, std::sync::mpsc::Receiver<Vec<u8>>) {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = sock.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let tag_console: u32 = 0x5000_0001;
            let mut client_tag = 0u32;
            sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            while let Ok((n, from)) = sock.recv_from(&mut buf) {
                let p = buf[..n].to_vec();
                tx.send(p.clone()).ok();
                if p[0] != PACKET_CONTROL {
                    continue;
                }
                match p[1 + 0xc] {
                    CHUNK_INIT => {
                        client_tag = be32(&p[1 + HEADER..1 + HEADER + 4]);
                        let mut a = vec![PACKET_CONTROL];
                        a.extend_from_slice(&control_header(client_tag, 0, CHUNK_INIT_ACK, 0, 0x10 + COOKIE));
                        a.extend_from_slice(&tag_console.to_be_bytes());
                        a.extend_from_slice(&[0u8; 12]);
                        a.extend_from_slice(&[0xc0u8; COOKIE]);
                        sock.send_to(&a, from).unwrap();
                    }
                    CHUNK_COOKIE => {
                        let mut a = vec![PACKET_CONTROL];
                        a.extend_from_slice(&control_header(client_tag, 0, CHUNK_COOKIE_ACK, 0, 0));
                        sock.send_to(&a, from).unwrap();
                        // Two DATA messages, the second first (out of order).
                        for seq in [tag_console + 1, tag_console] {
                            let body = if seq == tag_console { b"one".to_vec() } else { b"two".to_vec() };
                            let mut d = vec![PACKET_CONTROL];
                            d.extend_from_slice(&control_header(client_tag, 0, CHUNK_DATA, 1, 9 + body.len()));
                            d.extend_from_slice(&seq.to_be_bytes());
                            d.extend_from_slice(&[0, 1, 0, 0, DATA_TYPE_PROTOBUF]);
                            d.extend_from_slice(&body);
                            sock.send_to(&d, from).unwrap();
                        }
                    }
                    _ => {}
                }
            }
        });
        (addr, rx)
    }

    #[test]
    fn handshake_then_in_order_data_with_acks() {
        let (addr, rx) = fake_console();
        let mut t = Takion::connect(addr).unwrap();
        let mut got = Vec::new();
        while got.len() < 2 {
            if let Some(Event::Data(kind, body)) = t.poll(Duration::from_secs(2)).unwrap() {
                assert_eq!(kind, DATA_TYPE_PROTOBUF);
                got.push(body);
            }
        }
        assert_eq!(got, vec![b"one".to_vec(), b"two".to_vec()], "delivered in sequence order");
        std::thread::sleep(Duration::from_millis(100));
        let sent: Vec<Vec<u8>> = rx.try_iter().collect();
        let acks = sent.iter().filter(|p| p[0] == PACKET_CONTROL && p[1 + 0xc] == CHUNK_DATA_ACK).count();
        assert_eq!(acks, 2, "each DATA acknowledged");
    }

    #[test]
    fn our_data_is_resent_until_acknowledged() {
        let (addr, rx) = fake_console();
        let mut t = Takion::connect(addr).unwrap();
        t.send_message(1, b"hello").unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            let _ = t.poll(Duration::from_millis(50));
        }
        assert!(t.data_resent >= 1, "the fake console never acks: we resend");
        let ours = rx.try_iter().filter(|p| p[0] == PACKET_CONTROL && p[1 + 0xc] == CHUNK_DATA).count();
        assert!(ours >= 2);
    }

    #[test]
    fn parses_a_video_packet_header() {
        let mut p = vec![PACKET_VIDEO];
        let mut av = vec![0u8; 0x14 + 4];
        av[0..2].copy_from_slice(&7u16.to_be_bytes());
        av[2..4].copy_from_slice(&42u16.to_be_bytes());
        let dword2: u32 = (3 << 0x15) | ((9 - 1) << 0xa) | 2;
        av[4..8].copy_from_slice(&dword2.to_be_bytes());
        av[8] = 6;
        av[0xd..0x11].copy_from_slice(&0x100u32.to_be_bytes());
        av[0x11 + 2] = 0b0100_0000;
        av[0x14..].copy_from_slice(&[1, 2, 3, 4]);
        p.extend_from_slice(&av);
        let a = parse_av(&p, &mut KeyState::default()).unwrap();
        assert!(a.is_video);
        assert_eq!((a.packet_index, a.frame_index, a.unit_index, a.units_in_frame_total, a.units_in_frame_fec), (7, 42, 3, 9, 2));
        assert_eq!((a.codec, a.adaptive_stream_index, a.key_pos), (6, 2, 0x100));
        assert_eq!(a.data, vec![1, 2, 3, 4]);
    }

    #[test]
    fn sealed_packets_verify_on_the_other_side() {
        let (hk, secret) = ([4u8; 16], [5u8; 32]);
        let (addr, _rx) = fake_console();
        let mut a = Takion::connect(addr).unwrap();
        a.gk_local = Some(GkCrypt::new(2, &hk, &secret));
        let mut pkt = [0u8; 0xf];
        pkt[0] = PACKET_CONGESTION;
        pkt[0xb..0xf].copy_from_slice(&32u32.to_be_bytes());
        a.seal(&mut pkt, 32);
        // A receiver whose remote crypt is our local one accepts it; one bit off, it does not.
        a.gk_remote = Some(GkCrypt::new(2, &hk, &secret));
        let mut ok = pkt;
        assert!(a.verify(&mut ok));
        let mut bad = pkt;
        bad[4] ^= 1;
        assert!(!a.verify(&mut bad));
    }
}
