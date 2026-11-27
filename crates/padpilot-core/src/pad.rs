//! Controllers on this computer (real ones, Parsec's virtual pads) to the PS5's pad state.

use serde::{Deserialize, Serialize};

/// Button bits as the console (and chiaki, and the engine) number them.
pub struct PadButton;
impl PadButton {
    pub const CROSS: u32 = 1;
    pub const CIRCLE: u32 = 2;
    pub const SQUARE: u32 = 4;
    pub const TRIANGLE: u32 = 8;
    pub const LEFT: u32 = 16;
    pub const RIGHT: u32 = 32;
    pub const UP: u32 = 64;
    pub const DOWN: u32 = 128;
    pub const L1: u32 = 256;
    pub const R1: u32 = 512;
    pub const L3: u32 = 1024;
    pub const R3: u32 = 2048;
    pub const OPTIONS: u32 = 4096;
    pub const SHARE: u32 = 8192;
    pub const TOUCHPAD: u32 = 16384;
    pub const PS: u32 = 32768;
}

/// The engine's button names, with their bits.
pub const BUTTON_NAMES: [(&str, u32); 16] = [
    ("cross", 1), ("circle", 2), ("square", 4), ("triangle", 8),
    ("left", 16), ("right", 32), ("up", 64), ("down", 128),
    ("l1", 256), ("r1", 512), ("l3", 1024), ("r3", 2048),
    ("options", 4096), ("create", 8192), ("touchpad", 16384), ("ps", 32768),
];

/// A button by name (the engine's names, plus a few common aliases).
pub fn parse_button(name: &str) -> Option<u32> {
    let n = name.trim().to_ascii_lowercase();
    let n = match n.as_str() {
        "x" | "a" => "cross",
        "o" | "b" => "circle",
        "share" | "select" | "back" => "create",
        "start" | "menu" => "options",
        "home" | "guide" => "ps",
        "lb" => "l1",
        "rb" => "r1",
        "ls" => "l3",
        "rs" => "r3",
        "dpad_up" => "up",
        "dpad_down" => "down",
        "dpad_left" => "left",
        "dpad_right" => "right",
        other => other,
    };
    BUTTON_NAMES.iter().find(|(k, _)| *k == n).map(|(_, b)| *b)
}

/// The names of the buttons held in `bits`.
pub fn button_names(bits: u32) -> Vec<&'static str> {
    BUTTON_NAMES.iter().filter(|(_, b)| bits & b != 0).map(|(k, _)| *k).collect()
}

/// What the engine's ws takes as `{"pad": …}`: sticks i16 with down/right positive, triggers 0–255.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PadState {
    pub buttons: u32,
    pub l2: u8,
    pub r2: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

impl PadState {
    pub const IDLE: PadState = PadState { buttons: 0, l2: 0, r2: 0, lx: 0, ly: 0, rx: 0, ry: 0 };
}

/// Buttons as a host controller reports them (Xbox naming: South = A = ✕).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawButton {
    South, East, West, North,
    DPadUp, DPadDown, DPadLeft, DPadRight,
    LeftBumper, RightBumper, LeftThumb, RightThumb,
    Start, Select, Mode, Touchpad,
}

/// One host controller's state: sticks -1..1 with **up positive** (gilrs), triggers 0..1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawPad {
    pub pressed: Vec<RawButton>,
    pub lt: f32,
    pub rt: f32,
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
}

fn raw_bit(b: RawButton) -> u32 {
    use RawButton::*;
    match b {
        South => PadButton::CROSS,
        East => PadButton::CIRCLE,
        West => PadButton::SQUARE,
        North => PadButton::TRIANGLE,
        DPadUp => PadButton::UP,
        DPadDown => PadButton::DOWN,
        DPadLeft => PadButton::LEFT,
        DPadRight => PadButton::RIGHT,
        LeftBumper => PadButton::L1,
        RightBumper => PadButton::R1,
        LeftThumb => PadButton::L3,
        RightThumb => PadButton::R3,
        Start => PadButton::OPTIONS,
        Select => PadButton::SHARE,
        Mode => PadButton::PS,
        Touchpad => PadButton::TOUCHPAD,
    }
}

fn axis(v: f32, deadzone: f32, flip: bool) -> i16 {
    let v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
    if v.abs() < deadzone {
        return 0;
    }
    // Rescale past the dead zone so the full range is still reachable.
    let mag = (v.abs() - deadzone) / (1.0 - deadzone).max(f32::EPSILON);
    let s = (mag * 32767.0).round().min(32767.0) as i16;
    let s = if v < 0.0 { -s } else { s };
    if flip { -s } else { s }
}

fn trigger(v: f32) -> u8 {
    let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    (v * 255.0).round() as u8
}

pub fn map_raw(r: &RawPad, deadzone: f32) -> PadState {
    PadState {
        buttons: r.pressed.iter().fold(0, |acc, b| acc | raw_bit(*b)),
        l2: trigger(r.lt),
        r2: trigger(r.rt),
        lx: axis(r.lx, deadzone, false),
        ly: axis(r.ly, deadzone, true),
        rx: axis(r.rx, deadzone, false),
        ry: axis(r.ry, deadzone, true),
    }
}

fn bigger(a: i16, b: i16) -> i16 {
    if (b as i32).abs() > (a as i32).abs() { b } else { a }
}

/// Several controllers as one: buttons held on any, the strongest stick and trigger.
pub fn merge(pads: &[PadState]) -> PadState {
    pads.iter().fold(PadState::IDLE, |m, p| PadState {
        buttons: m.buttons | p.buttons,
        l2: m.l2.max(p.l2),
        r2: m.r2.max(p.r2),
        lx: bigger(m.lx, p.lx),
        ly: bigger(m.ly, p.ly),
        rx: bigger(m.rx, p.rx),
        ry: bigger(m.ry, p.ry),
    })
}

/// A controller the host sees.
#[derive(Debug, Clone, Serialize)]
pub struct PadInfo {
    pub id: usize,
    pub name: String,
    pub connected: bool,
    /// Parsec's or another virtual controller (by name).
    pub is_virtual: bool,
}

#[cfg(feature = "gamepad")]
pub use poller::PadPoller;

#[cfg(feature = "gamepad")]
mod poller {
    use super::*;
    use gilrs::{Axis, Button, Gilrs};

    /// Reads every controller the host sees. Not `Send` on every platform: keep it on one thread.
    pub struct PadPoller {
        gilrs: Gilrs,
        deadzone: f32,
    }

    impl PadPoller {
        pub fn new(deadzone: f32) -> anyhow::Result<PadPoller> {
            let gilrs = Gilrs::new().map_err(|e| anyhow::anyhow!("gamepad init: {e}"))?;
            Ok(PadPoller { gilrs, deadzone })
        }

        pub fn set_deadzone(&mut self, d: f32) { self.deadzone = d.clamp(0.0, 0.9); }

        /// Drain pending events and return all controllers merged.
        pub fn poll(&mut self) -> PadState {
            while self.gilrs.next_event().is_some() {}
            let pads: Vec<PadState> = self
                .gilrs
                .gamepads()
                .filter(|(_, g)| g.is_connected())
                .map(|(_, g)| map_raw(&snapshot(&g), self.deadzone))
                .collect();
            merge(&pads)
        }

        pub fn list(&self) -> Vec<PadInfo> {
            self.gilrs
                .gamepads()
                .map(|(id, g)| {
                    let name = g.name().to_string();
                    let lower = name.to_ascii_lowercase();
                    PadInfo {
                        id: usize::from(id),
                        is_virtual: lower.contains("parsec") || lower.contains("virtual") || lower.contains("vigem"),
                        name,
                        connected: g.is_connected(),
                    }
                })
                .collect()
        }
    }

    fn snapshot(g: &gilrs::Gamepad<'_>) -> RawPad {
        const MAP: [(Button, RawButton); 16] = [
            (Button::South, RawButton::South), (Button::East, RawButton::East),
            (Button::West, RawButton::West), (Button::North, RawButton::North),
            (Button::DPadUp, RawButton::DPadUp), (Button::DPadDown, RawButton::DPadDown),
            (Button::DPadLeft, RawButton::DPadLeft), (Button::DPadRight, RawButton::DPadRight),
            (Button::LeftTrigger, RawButton::LeftBumper), (Button::RightTrigger, RawButton::RightBumper),
            (Button::LeftThumb, RawButton::LeftThumb), (Button::RightThumb, RawButton::RightThumb),
            (Button::Start, RawButton::Start), (Button::Select, RawButton::Select),
            (Button::Mode, RawButton::Mode), (Button::C, RawButton::Touchpad),
        ];
        let trig = |b: Button| g.button_data(b).map(|d| d.value()).unwrap_or(0.0);
        RawPad {
            pressed: MAP.iter().filter(|(b, _)| g.is_pressed(*b)).map(|(_, r)| *r).collect(),
            lt: trig(Button::LeftTrigger2),
            rt: trig(Button::RightTrigger2),
            lx: g.value(Axis::LeftStickX),
            ly: g.value(Axis::LeftStickY),
            rx: g.value(Axis::RightStickX),
            ry: g.value(Axis::RightStickY),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> RawPad { RawPad::default() }

    #[test]
    fn merge_or_buttons() {
        let a = PadState { buttons: PadButton::CROSS, ..PadState::IDLE };
        let b = PadState { buttons: PadButton::R1, ..PadState::IDLE };
        assert_eq!(merge(&[a, b]).buttons, PadButton::CROSS | PadButton::R1);
        assert_eq!(merge(&[]), PadState::IDLE);
    }

    #[test]
    fn merge_stick_largest() {
        let a = PadState { lx: 1000, ly: -20000, l2: 10, ..PadState::IDLE };
        let b = PadState { lx: -30000, ly: 5, l2: 200, ..PadState::IDLE };
        let m = merge(&[a, b]);
        assert_eq!((m.lx, m.ly, m.l2), (-30000, -20000, 200));
    }

    #[test]
    fn deadzone_zeroes() {
        let r = RawPad { lx: 0.05, ly: -0.05, rx: 0.5, ..raw() };
        let p = map_raw(&r, 0.08);
        assert_eq!((p.lx, p.ly), (0, 0));
        assert!(p.rx > 0);
    }

    #[test]
    fn stick_up_is_negative_and_full_scale() {
        // gilrs: up is +1; the PS5: up is negative.
        let r = RawPad { ly: 1.0, lx: 1.0, ry: -1.0, ..raw() };
        let p = map_raw(&r, 0.0);
        assert_eq!(p.ly, -32767);
        assert_eq!(p.lx, 32767);
        assert_eq!(p.ry, 32767);
    }

    #[test]
    fn trigger_scales_to_255() {
        let p = map_raw(&RawPad { lt: 1.0, rt: 0.5, ..raw() }, 0.08);
        assert_eq!(p.l2, 255);
        assert_eq!(p.r2, 128);
    }

    #[test]
    fn buttons_map_to_ps_layout() {
        let r = RawPad { pressed: vec![RawButton::South, RawButton::East, RawButton::Start, RawButton::Select, RawButton::Mode, RawButton::DPadUp], ..raw() };
        let p = map_raw(&r, 0.08);
        assert_eq!(p.buttons, PadButton::CROSS | PadButton::CIRCLE | PadButton::OPTIONS | PadButton::SHARE | PadButton::PS | PadButton::UP);
    }

    #[test]
    fn parse_button_names() {
        assert_eq!(parse_button("cross"), Some(1));
        assert_eq!(parse_button("Create"), Some(8192));
        assert_eq!(parse_button("share"), Some(8192));
        assert_eq!(parse_button("ps"), Some(32768));
        assert_eq!(parse_button("x"), Some(1));
        assert_eq!(parse_button("nope"), None);
        assert_eq!(BUTTON_NAMES.len(), 16);
    }

    #[test]
    fn pad_json_matches_engine_shape() {
        let p = PadState { buttons: 3, l2: 1, r2: 2, lx: -1, ly: 2, rx: 3, ry: 4 };
        assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!({"buttons":3,"l2":1,"r2":2,"lx":-1,"ly":2,"rx":3,"ry":4}));
    }
}

