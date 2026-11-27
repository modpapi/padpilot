// SPDX-License-Identifier: AGPL-3.0-or-later
//! Controller input as the console reads it. Two packet kinds:
//! * state (sticks and motion), on change and at least every 200 ms;
//! * history (buttons and triggers), the newest events first, sent once per change (as chiaki;
//!   a repeat would replay its events).
//! Byte formats follow chiaki-ng (feedback.c, feedbacksender.c).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Button bits (the same numbering as the app's pad state).
pub mod button {
    pub const CROSS: u32 = 1;
    pub const CIRCLE: u32 = 1 << 1;
    pub const SQUARE: u32 = 1 << 2;
    pub const TRIANGLE: u32 = 1 << 3;
    pub const LEFT: u32 = 1 << 4;
    pub const RIGHT: u32 = 1 << 5;
    pub const UP: u32 = 1 << 6;
    pub const DOWN: u32 = 1 << 7;
    pub const L1: u32 = 1 << 8;
    pub const R1: u32 = 1 << 9;
    pub const L3: u32 = 1 << 10;
    pub const R3: u32 = 1 << 11;
    pub const OPTIONS: u32 = 1 << 12;
    pub const SHARE: u32 = 1 << 13;
    pub const TOUCHPAD: u32 = 1 << 14;
    pub const PS: u32 = 1 << 15;
}

/// One pad snapshot: sticks i16 (down/right positive), triggers 0-255.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct PadState {
    #[serde(default)]
    pub buttons: u32,
    #[serde(default)]
    pub l2: u8,
    #[serde(default)]
    pub r2: u8,
    #[serde(default)]
    pub lx: i16,
    #[serde(default)]
    pub ly: i16,
    #[serde(default)]
    pub rx: i16,
    #[serde(default)]
    pub ry: i16,
}

fn button_event(bit: u32, down: bool) -> Option<Vec<u8>> {
    let v = if down { 0xff } else { 0 };
    let code = match bit {
        button::CROSS => 0x88,
        button::CIRCLE => 0x89,
        button::SQUARE => 0x8a,
        button::TRIANGLE => 0x8b,
        button::LEFT => 0x82,
        button::RIGHT => 0x83,
        button::UP => 0x80,
        button::DOWN => 0x81,
        button::L1 => 0x84,
        button::R1 => 0x85,
        button::L3 => return Some(vec![0x80, if down { 0xaf } else { 0x8f }]),
        button::R3 => return Some(vec![0x80, if down { 0xb0 } else { 0x90 }]),
        button::OPTIONS => return Some(vec![0x80, if down { 0xac } else { 0x8c }]),
        button::SHARE => return Some(vec![0x80, if down { 0xad } else { 0x8d }]),
        button::TOUCHPAD => return Some(vec![0x80, if down { 0xb1 } else { 0x91 }]),
        button::PS => return Some(vec![0x80, if down { 0xae } else { 0x8e }]),
        _ => return None,
    };
    Some(vec![0x80, code, v])
}

pub const STATE_SIZE: usize = 0x1c;

fn compress_quat(q: [f32; 4]) -> u32 {
    let mut largest = 0;
    for i in 1..4 {
        if q[i].abs() > q[largest].abs() {
            largest = i;
        }
    }
    let mut r: u32 = u32::from(q[largest] < 0.0) | ((largest as u32) << 1);
    let s = std::f32::consts::FRAC_1_SQRT_2;
    for i in 0..3 {
        let qi = if i < largest { i } else { i + 1 };
        let v = (q[qi].clamp(-s, s) + s) * (0x1ff as f32 / (2.0 * s));
        r |= (v as u32) << (3 + i * 9);
    }
    r
}

/// The state payload: still, level motion (gyro 0, gravity on y, identity orientation) and the sticks.
pub fn format_state(s: &PadState) -> [u8; STATE_SIZE] {
    fn scaled(v: f32, min: f32, max: f32) -> u16 {
        (0xffff as f32 * (v - min) / (max - min)) as u16
    }
    let (gyro, accel, orient) = ([0f32; 3], [0f32, 1.0, 0.0], [0f32, 0.0, 0.0, 1.0]);
    let mut b = [0u8; STATE_SIZE];
    b[0] = 0xa0;
    for i in 0..3 {
        b[1 + i * 2..3 + i * 2].copy_from_slice(&scaled(gyro[i], -30.0, 30.0).to_le_bytes());
        b[7 + i * 2..9 + i * 2].copy_from_slice(&scaled(accel[i], -5.0, 5.0).to_le_bytes());
    }
    b[0xd..0x11].copy_from_slice(&compress_quat(orient).to_le_bytes());
    b[0x11..0x13].copy_from_slice(&(s.lx as u16).to_be_bytes());
    b[0x13..0x15].copy_from_slice(&(s.ly as u16).to_be_bytes());
    b[0x15..0x17].copy_from_slice(&(s.rx as u16).to_be_bytes());
    b[0x17..0x19].copy_from_slice(&(s.ry as u16).to_be_bytes());
    b[0x1b] = 1;
    b
}

pub enum Packet {
    State([u8; STATE_SIZE]),
    /// Event count, payload, and whether it repeats the last one (same sequence number).
    History(u8, Vec<u8>, bool),
}

/// No repeats: a repeated history packet replays its events (one more tap each time).
const TAIL_MS: [u64; 0] = [];

pub struct FeedbackSender {
    state: PadState,
    last_state_at: Instant,
    state_dirty: bool,
    history: VecDeque<Vec<u8>>,
    queued: VecDeque<(u8, Vec<u8>)>,
    last_history: Option<(u8, Vec<u8>, Instant)>,
    tail_sent: usize,
}

impl Default for FeedbackSender {
    fn default() -> Self {
        FeedbackSender { state: PadState::default(), last_state_at: Instant::now() - Duration::from_millis(200), state_dirty: true, history: VecDeque::new(), queued: VecDeque::new(), last_history: None, tail_sent: TAIL_MS.len() }
    }
}

impl FeedbackSender {
    fn event(&mut self, ev: Vec<u8>) {
        self.history.push_front(ev);
        self.history.truncate(16);
        let packet: Vec<u8> = self.history.iter().flatten().copied().collect();
        self.queued.push_back((self.history.len() as u8, packet));
        self.history.truncate(8);
    }

    fn buttons(&mut self, prev: u32, now: u32, pressed: bool) {
        for i in 0..16 {
            let bit = 1 << i;
            let (p, n) = (prev & bit != 0, now & bit != 0);
            if p != n && n == pressed {
                if let Some(ev) = button_event(bit, n) {
                    self.event(ev);
                }
            }
        }
    }

    /// A new pad snapshot.
    pub fn set(&mut self, now: PadState) {
        let prev = self.state;
        if prev == now {
            return;
        }
        // Releases first, then presses, then triggers (chiaki's order).
        self.buttons(prev.buttons, now.buttons, false);
        self.buttons(prev.buttons, now.buttons, true);
        if prev.l2 != now.l2 {
            self.event(vec![0x80, 0x86, now.l2]);
        }
        if prev.r2 != now.r2 {
            self.event(vec![0x80, 0x87, now.r2]);
        }
        if (prev.lx, prev.ly, prev.rx, prev.ry) != (now.lx, now.ly, now.rx, now.ry) {
            self.state_dirty = true;
        }
        self.state = now;
    }

    /// What to send now.
    pub fn tick(&mut self, now: Instant) -> Vec<Packet> {
        let mut out = Vec::new();
        if let Some((n, p)) = self.queued.pop_front() {
            self.last_history = Some((n, p.clone(), now));
            self.tail_sent = 0;
            out.push(Packet::History(n, p, false));
        } else if let Some((n, p, at)) = &self.last_history {
            if self.tail_sent < TAIL_MS.len() && now >= *at + Duration::from_millis(TAIL_MS[self.tail_sent]) {
                self.tail_sent += 1;
                out.push(Packet::History(*n, p.clone(), true));
            }
        }
        if self.state_dirty || now.duration_since(self.last_state_at) >= Duration::from_millis(200) {
            self.state_dirty = false;
            self.last_state_at = now;
            out.push(Packet::State(format_state(&self.state)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(p: &[Packet]) -> Vec<(u8, Vec<u8>)> {
        p.iter().filter_map(|x| match x { Packet::History(n, b, _) => Some((*n, b.clone())), _ => None }).collect()
    }

    #[test]
    fn press_and_release_are_history_newest_first() {
        let mut f = FeedbackSender::default();
        f.set(PadState { buttons: button::CROSS, ..Default::default() });
        f.set(PadState::default());
        let t = Instant::now();
        let a = history(&f.tick(t));
        let b = history(&f.tick(t));
        assert_eq!(a, vec![(1, vec![0x80, 0x88, 0xff])]);
        assert_eq!(b, vec![(2, vec![0x80, 0x88, 0x00, 0x80, 0x88, 0xff])]);
    }

    #[test]
    fn history_is_sent_once_per_change_never_repeated() {
        // A repeat replays its events (press then release = another tap): live on FW 11.60,
        // three taps with repeats moved the menu ~15 steps.
        let mut f = FeedbackSender::default();
        f.set(PadState { buttons: button::UP, ..Default::default() });
        f.set(PadState::default());
        let t = Instant::now();
        let mut n = 0;
        for ms in [0u64, 0, 10, 25, 60, 120, 250, 400] {
            n += history(&f.tick(t + Duration::from_millis(ms))).len();
        }
        assert_eq!(n, 2, "press and release, once each");
    }
    #[test]
    fn state_carries_sticks_big_endian() {
        let s = format_state(&PadState { lx: 0x1234, ly: -1, ..Default::default() });
        assert_eq!(s[0], 0xa0);
        assert_eq!(&s[0x11..0x15], &[0x12, 0x34, 0xff, 0xff]);
        assert_eq!(s[0x1b], 1);
    }

    #[test]
    fn triggers_are_events_and_sticks_mark_state() {
        let mut f = FeedbackSender::default();
        let t = Instant::now();
        f.tick(t);
        f.set(PadState { r2: 200, lx: 100, ..Default::default() });
        let p = f.tick(t);
        assert_eq!(history(&p)[0].1, vec![0x80, 0x87, 200]);
        assert!(p.iter().any(|x| matches!(x, Packet::State(_))));
    }
}
