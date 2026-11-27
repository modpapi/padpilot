// SPDX-License-Identifier: AGPL-3.0-or-later
//! Whole video frames and audio frames out of Takion AV units.
//!
//! Video: a frame is k source units then m FEC units, padded to one size; a source unit's first
//! 2 bytes are its padding length, the rest the next slice of the Annex-B access unit. A frame is
//! handed on once k units are in, missing source units rebuilt by FEC.
//! Audio: a packet carries `source` consecutive Opus frames from its frame index, then `fec`
//! copies of the frames just before it; each frame is handed on once, tagged with its index.

use crate::fec;
use crate::takion::AvPacket;

fn seq16_gt(a: u16, b: u16) -> bool { a != b && (a.wrapping_sub(b) as i16) > 0 }

#[derive(Debug, PartialEq, Eq)]
pub enum VideoOut {
    Frame { index: u16, au: Vec<u8> },
    /// Frames `from..=to` will never be whole.
    Lost { from: u16, to: u16 },
}

#[derive(Default, Debug, Clone, Copy, serde::Serialize)]
pub struct VideoStats {
    pub frames: u64,
    pub recovered: u64,
    pub dropped: u64,
}

#[derive(Default)]
pub struct VideoAssembler {
    index: Option<u16>,
    last_done: Option<u16>,
    flushed: bool,
    k: usize,
    m: usize,
    unit_size: usize,
    units: Vec<Option<Vec<u8>>>,
    pub stats: VideoStats,
}

impl VideoAssembler {
    pub fn push(&mut self, p: &AvPacket) -> Vec<VideoOut> {
        let mut out = Vec::new();
        if let Some(cur) = self.index {
            if p.frame_index != cur && !seq16_gt(p.frame_index, cur) {
                return out;
            }
        }
        if self.index != Some(p.frame_index) {
            if self.index.is_some() && !self.flushed {
                self.flush(&mut out);
            }
            self.start(p, &mut out);
        }
        if self.flushed {
            return out;
        }
        let i = p.unit_index as usize;
        if i < self.units.len() && self.units[i].is_none() && !p.data.is_empty() && p.data.len() <= self.unit_size {
            self.units[i] = Some(p.data.clone());
        }
        let have = self.units.iter().filter(|u| u.is_some()).count();
        if have >= self.k || i + 1 == self.units.len() {
            self.flush(&mut out);
        }
        out
    }

    fn start(&mut self, p: &AvPacket, out: &mut Vec<VideoOut>) {
        if let Some(done) = self.last_done {
            let expected = done.wrapping_add(1);
            if seq16_gt(p.frame_index, expected) {
                let to = p.frame_index.wrapping_sub(1);
                self.stats.dropped += to.wrapping_sub(expected) as u64 + 1;
                out.push(VideoOut::Lost { from: expected, to });
            }
        }
        self.index = Some(p.frame_index);
        self.flushed = false;
        let total = (p.units_in_frame_total as usize).max(1);
        self.m = (p.units_in_frame_fec as usize).min(total);
        self.k = total - self.m;
        self.unit_size = p.data.len();
        if (p.unit_index as usize) < self.k && p.data.len() >= 2 {
            self.unit_size += u16::from_be_bytes([p.data[0], p.data[1]]) as usize;
        }
        self.units = vec![None; total];
    }

    fn flush(&mut self, out: &mut Vec<VideoOut>) {
        self.flushed = true;
        let Some(index) = self.index else { return };
        self.last_done = Some(index);
        let k = self.k;
        let missing: Vec<usize> = (0..self.units.len()).filter(|&i| self.units[i].is_none()).collect();
        let mut sizes: Vec<usize> = self.units.iter().map(|u| u.as_ref().map_or(0, Vec::len)).collect();
        if missing.iter().any(|&i| i < k) {
            let mut padded: Vec<Vec<u8>> = self.units.iter().map(|u| { let mut v = u.clone().unwrap_or_default(); v.resize(self.unit_size, 0); v }).collect();
            let ok = self.m > 0 && self.unit_size >= 2 && fec::decode(&mut padded, k, self.m, &missing).is_ok() && missing.iter().filter(|&&i| i < k).all(|&i| {
                let pad = u16::from_be_bytes([padded[i][0], padded[i][1]]) as usize;
                if pad >= self.unit_size {
                    return false;
                }
                sizes[i] = self.unit_size - pad;
                self.units[i] = Some(padded[i].clone());
                true
            });
            if !ok {
                self.stats.dropped += 1;
                out.push(VideoOut::Lost { from: index, to: index });
                return;
            }
            self.stats.recovered += 1;
        }
        let mut au = Vec::new();
        for (i, u) in self.units[..k].iter().enumerate() {
            let u = u.as_ref().unwrap();
            if sizes[i] >= 2 {
                au.extend_from_slice(&u[2..sizes[i].min(u.len())]);
            }
        }
        self.stats.frames += 1;
        out.push(VideoOut::Frame { index, au });
    }
}

/// A 64k-slot "seen" set for 16-bit indexes, forgetting old ones as new ones come.
struct Seen {
    bits: Vec<u64>,
    newest: Option<u16>,
}

impl Default for Seen {
    fn default() -> Self { Seen { bits: vec![0; 1024], newest: None } }
}

impl Seen {
    /// True the first time `i` is marked (recently).
    fn mark(&mut self, i: u16) -> bool {
        if let Some(n) = self.newest {
            if seq16_gt(i, n) {
                // Clear the slots between, so indexes reused after a wrap count as new.
                let mut j = n.wrapping_add(1);
                for _ in 0..i.wrapping_sub(n).min(4096) {
                    self.bits[j as usize / 64] &= !(1 << (j % 64));
                    j = j.wrapping_add(1);
                }
                self.newest = Some(i);
            } else if n.wrapping_sub(i) > 30000 {
                return false;
            }
        } else {
            self.newest = Some(i);
        }
        let (w, b) = (i as usize / 64, i % 64);
        let fresh = self.bits[w] & (1 << b) == 0;
        self.bits[w] |= 1 << b;
        fresh
    }
}

#[derive(Default)]
pub struct AudioAssembler {
    delivered: Seen,
    pub frames: u64,
}

impl AudioAssembler {
    /// The Opus frames in this packet not handed on before, with their index.
    pub fn push(&mut self, p: &AvPacket) -> Vec<(u16, Vec<u8>)> {
        let mut out = Vec::new();
        if p.codec != 5 {
            return out;
        }
        let unit = (p.units_in_frame_fec >> 8) as usize;
        let source = (p.units_in_frame_fec & 0xf) as usize;
        let fec = ((p.units_in_frame_fec >> 4) & 0xf) as usize;
        if unit == 0 || source + fec != p.units_in_frame_total as usize || p.data.len() != unit * (source + fec) {
            return out;
        }
        for i in 0..source + fec {
            let idx = if i < source {
                p.frame_index.wrapping_add(i as u16)
            } else {
                let f = i - source;
                if p.frame_index < 0x8000 && (p.frame_index as usize + f) < fec + 1 {
                    continue;
                }
                p.frame_index.wrapping_sub(fec as u16).wrapping_add(f as u16)
            };
            if self.delivered.mark(idx) {
                self.frames += 1;
                out.push((idx, p.data[unit * i..unit * (i + 1)].to_vec()));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(frame: u16, idx: u16, total: u16, fec: u16, data: &[u8]) -> AvPacket {
        AvPacket { is_video: true, packet_index: 0, frame_index: frame, unit_index: idx, units_in_frame_total: total, units_in_frame_fec: fec, codec: 0, adaptive_stream_index: 0, is_haptics: false, key_pos: 0, data: data.to_vec() }
    }

    fn frames(o: Vec<VideoOut>) -> Vec<Vec<u8>> {
        o.into_iter().filter_map(|x| match x { VideoOut::Frame { au, .. } => Some(au), _ => None }).collect()
    }

    #[test]
    fn joins_source_units_stripping_padding() {
        let mut a = VideoAssembler::default();
        assert!(a.push(&unit(1, 0, 3, 1, &[0, 0, 1, 2])).is_empty());
        assert_eq!(frames(a.push(&unit(1, 1, 3, 1, &[0, 1, 3]))), vec![vec![1, 2, 3]]);
        assert!(a.push(&unit(1, 2, 3, 1, &[9, 9, 9, 9])).is_empty(), "the FEC unit after the flush is ignored");
    }

    #[test]
    fn rebuilds_a_lost_unit_and_reports_skipped_frames() {
        // k=2, m=1: coding = src0 * C[0][0] + src1 * C[0][1], C[0][j] = 1/(0 ^ (1 + j)).
        let src = [[0u8, 0, 0xaa, 0xbb], [0u8, 1, 0xcc, 0]];
        let g = super::fec::tests_support::gf_mul;
        let c0 = super::fec::tests_support::gf_inv(1);
        let c1 = super::fec::tests_support::gf_inv(2);
        let coding: Vec<u8> = (0..4).map(|b| g(src[0][b], c0) ^ g(src[1][b], c1)).collect();
        let mut a = VideoAssembler::default();
        a.push(&unit(5, 0, 3, 1, &src[0]));
        assert_eq!(frames(a.push(&unit(5, 2, 3, 1, &coding))), vec![vec![0xaa, 0xbb, 0xcc]]);
        assert_eq!(a.stats.recovered, 1);
        let out = a.push(&unit(8, 0, 1, 0, &[0, 0, 7]));
        assert_eq!(out[0], VideoOut::Lost { from: 6, to: 7 });
    }

    #[test]
    fn audio_frames_come_once_each() {
        // unit 3 bytes, source 2, fec 1, three units.
        let mk = |frame: u16| AvPacket { is_video: false, packet_index: 0, frame_index: frame, unit_index: 0, units_in_frame_total: 3, units_in_frame_fec: (3 << 8) | (1 << 4) | 2, codec: 5, adaptive_stream_index: 0, is_haptics: false, key_pos: 0, data: (0..9).collect() };
        let mut a = AudioAssembler::default();
        let f1: Vec<u16> = a.push(&mk(10)).into_iter().map(|f| f.0).collect();
        assert_eq!(f1, vec![10, 11, 9], "two new frames and the FEC copy of the one before");
        let f2: Vec<u16> = a.push(&mk(12)).into_iter().map(|f| f.0).collect();
        assert_eq!(f2, vec![12, 13], "the FEC copy of 11 was already delivered");
    }
}
