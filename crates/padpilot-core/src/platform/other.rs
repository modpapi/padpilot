//! Non-Windows: no virtual display driver; the rest answers sensibly.

use super::{DisplayInfo, VddStatus};
use std::path::Path;

pub fn vdd_status() -> VddStatus { VddStatus::Unsupported }

pub struct Vdd;
impl Vdd {
    pub fn open() -> anyhow::Result<Vdd> { anyhow::bail!(crate::unattended::VDD_NOT_INSTALLED) }
    pub fn version(&self) -> Option<u32> { None }
    pub fn add(&self) -> anyhow::Result<u32> { anyhow::bail!("unsupported") }
    pub fn remove(&self, _index: u32) {}
    pub fn added(&self) -> Vec<u32> { Vec::new() }
}

pub fn list_displays() -> Vec<DisplayInfo> { Vec::new() }
pub fn set_mode(_name: &str, _w: u32, _h: u32, _hz: u32) -> anyhow::Result<()> { anyhow::bail!("unsupported") }
pub fn keep_awake(_on: bool) {}
pub fn keep_awake_on() -> bool { false }
pub fn autostart_command(exe: &Path) -> String { format!("\"{}\" --unattended", exe.display()) }
pub fn autostart_set(_on: bool, _exe: &Path) -> anyhow::Result<()> { anyhow::bail!("unsupported") }
pub fn autostart_get() -> bool { false }
