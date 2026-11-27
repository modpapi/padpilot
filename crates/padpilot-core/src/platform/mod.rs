//! What the host OS gives: virtual displays (Parsec VDD), monitors, keep-awake, autostart.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(not(windows))]
mod other;
#[cfg(not(windows))]
pub use self::other::*;

use serde::Serialize;

/// The Parsec Virtual Display Adapter's control interface.
pub mod vdd_consts {
    /// Device interface GUID `{00b41627-04c4-429e-a26e-0265cf50c8fa}`.
    pub const ADAPTER_GUID_U128: u128 = 0x00b41627_04c4_429e_a26e_0265cf50c8fa;
    pub const HARDWARE_ID: &str = "Root\\Parsec\\VDA";
    pub const DISPLAY_ID: &str = "PSCCDD0";
    pub const IOCTL_ADD: u32 = 0x0022e004;
    pub const IOCTL_REMOVE: u32 = 0x0022a008;
    pub const IOCTL_UPDATE: u32 = 0x0022a00c;
    pub const IOCTL_VERSION: u32 = 0x0022e010;
    /// The driver drops displays not kept alive within 100 ms.
    pub const KEEPALIVE_MS: u64 = 50;
    pub const MAX_DISPLAYS: usize = 8;
}

/// REMOVE takes the display index as a big-endian u16.
pub fn remove_index_bytes(index: u32) -> [u8; 2] {
    (index as u16).to_be_bytes()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum VddStatus {
    Ok,
    NotInstalled,
    Unsupported,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DisplayInfo {
    /// GDI device name, `\\.\DISPLAY1`.
    pub name: String,
    /// The adapter's description ("Parsec Virtual Display Adapter", "NVIDIA …").
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub x: i32,
    pub y: i32,
    pub primary: bool,
    /// A Parsec virtual display.
    pub virtual_vdd: bool,
}

/// Pick the display a preference names, among those attached.
pub fn pick_display<'a>(displays: &'a [DisplayInfo], pref: &crate::config::DisplayPref) -> Option<&'a DisplayInfo> {
    use crate::config::DisplayPref::*;
    match pref {
        Current => displays.iter().find(|d| d.primary).or(displays.first()),
        Named { name } => displays.iter().find(|d| d.name.eq_ignore_ascii_case(name)),
        Virtual { .. } => displays.iter().find(|d| d.virtual_vdd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DisplayPref;

    #[test]
    fn remove_index_is_big_endian() {
        assert_eq!(remove_index_bytes(1), [0x00, 0x01]);
        assert_eq!(remove_index_bytes(0x0102), [0x01, 0x02]);
    }

    #[test]
    fn ioctl_codes_match_spec() {
        // CTL_CODE(FILE_DEVICE_UNKNOWN=0x22, 0x800+n, METHOD_BUFFERED, access)
        let ctl = |func: u32, access: u32| (0x22 << 16) | (access << 14) | (func << 2);
        assert_eq!(vdd_consts::IOCTL_ADD, ctl(0x801, 3));
        assert_eq!(vdd_consts::IOCTL_REMOVE, ctl(0x802, 2));
        assert_eq!(vdd_consts::IOCTL_UPDATE, ctl(0x803, 2));
        assert_eq!(vdd_consts::IOCTL_VERSION, ctl(0x804, 3));
    }

    fn d(name: &str, primary: bool, v: bool) -> DisplayInfo {
        DisplayInfo { name: name.into(), adapter: String::new(), width: 1920, height: 1080, hz: 60, x: 0, y: 0, primary, virtual_vdd: v }
    }

    #[test]
    fn pick_display_by_pref() {
        let ds = vec![d(r"\\.\DISPLAY1", false, false), d(r"\\.\DISPLAY2", true, false), d(r"\\.\DISPLAY5", false, true)];
        assert_eq!(pick_display(&ds, &DisplayPref::Current).unwrap().name, r"\\.\DISPLAY2");
        assert_eq!(pick_display(&ds, &DisplayPref::Named { name: r"\\.\display1".into() }).unwrap().name, r"\\.\DISPLAY1");
        assert_eq!(pick_display(&ds, &DisplayPref::Virtual { width: 1, height: 1, hz: 60 }).unwrap().name, r"\\.\DISPLAY5");
        assert!(pick_display(&ds[..2], &DisplayPref::Virtual { width: 1, height: 1, hz: 60 }).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn list_displays_nonempty() {
        let ds = list_displays();
        assert!(!ds.is_empty(), "this machine has a monitor");
        assert!(ds.iter().all(|d| d.width > 0 && d.height > 0));
        assert_eq!(ds.iter().filter(|d| d.primary).count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn vdd_status_answers() {
        // Not installed on the dev machine; the call must still answer, not crash.
        let s = vdd_status();
        assert!(matches!(s, VddStatus::Ok | VddStatus::NotInstalled));
    }

    #[cfg(windows)]
    #[test]
    fn run_key_value_roundtrip_without_reg_exe() {
        let name = "PadpilotTest";
        run_value_set(name, Some("\"C:\\x.exe\" --unattended")).unwrap();
        assert_eq!(run_value_get(name).as_deref(), Some("\"C:\\x.exe\" --unattended"));
        run_value_set(name, None).unwrap();
        assert_eq!(run_value_get(name), None);
    }

    #[cfg(windows)]
    #[test]
    fn autostart_command_line() {
        let c = autostart_command(std::path::Path::new(r"C:\Apps\Padpilot\app.exe"));
        assert_eq!(c, r#""C:\Apps\Padpilot\app.exe" --unattended"#);
    }
}
