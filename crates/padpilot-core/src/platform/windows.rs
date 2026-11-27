//! Windows: the Parsec VDD over IOCTL, GDI monitors and modes, keep-awake, autostart.

use super::{vdd_consts as k, remove_index_bytes, DisplayInfo, VddStatus};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, CDS_UPDATEREGISTRY, DEVMODEW,
    DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_PRIMARY_DEVICE, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED, FILE_FLAG_WRITE_THROUGH,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResultEx, OVERLAPPED};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(w: &[u16]) -> String {
    let n = w.iter().position(|c| *c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..n])
}

const ADAPTER_GUID: GUID = GUID::from_u128(k::ADAPTER_GUID_U128);

/// The VDD's device path, when its control interface is present.
fn vdd_device_path() -> Option<Vec<u16>> {
    unsafe {
        let set = SetupDiGetClassDevsW(&ADAPTER_GUID, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set == INVALID_HANDLE_VALUE as isize || set == 0 {
            return None;
        }
        let mut found = None;
        let mut i = 0;
        loop {
            let mut iface: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            iface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &ADAPTER_GUID, i, &mut iface) == 0 {
                break;
            }
            i += 1;
            let mut need = 0u32;
            SetupDiGetDeviceInterfaceDetailW(set, &iface, std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut());
            if need == 0 {
                continue;
            }
            // u64 storage keeps the struct aligned.
            let mut buf = vec![0u64; (need as usize + 7) / 8];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &iface, detail, need, &mut need, std::ptr::null_mut()) != 0 {
                let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
                let max = (need as usize - 4) / 2;
                let path = std::slice::from_raw_parts(path_ptr, max);
                let n = path.iter().position(|c| *c == 0).unwrap_or(max);
                let mut v = path[..n].to_vec();
                v.push(0);
                found = Some(v);
                break;
            }
        }
        SetupDiDestroyDeviceInfoList(set);
        found
    }
}

pub fn vdd_status() -> VddStatus {
    if vdd_device_path().is_some() { VddStatus::Ok } else { VddStatus::NotInstalled }
}

/// A raw handle that may cross threads (the driver handle is used by the keep-alive thread).
#[derive(Clone, Copy)]
struct RawHandle(usize);
unsafe impl Send for RawHandle {}
unsafe impl Sync for RawHandle {}
impl RawHandle {
    fn h(self) -> HANDLE { self.0 as HANDLE }
}

fn ioctl(h: RawHandle, code: u32, data: &[u8]) -> Option<u32> {
    unsafe {
        let mut inb = [0u8; 32];
        let n = data.len().min(32);
        inb[..n].copy_from_slice(&data[..n]);
        let mut out: u32 = 0;
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        if ov.hEvent.is_null() {
            return None;
        }
        DeviceIoControl(h.h(), code, inb.as_ptr() as _, 32, &mut out as *mut u32 as _, 4, std::ptr::null_mut(), &mut ov);
        let mut got = 0u32;
        let ok = GetOverlappedResultEx(h.h(), &ov, &mut got, 5000, 0) != 0;
        CloseHandle(ov.hEvent);
        ok.then_some(out)
    }
}

/// An open Parsec VDD. Displays it adds live while it is open: a thread keeps them alive.
pub struct Vdd {
    handle: RawHandle,
    alive: Arc<AtomicBool>,
    added: Mutex<Vec<u32>>,
}

impl Vdd {
    pub fn open() -> anyhow::Result<Vdd> {
        let path = vdd_device_path().ok_or_else(|| anyhow::anyhow!(crate::unattended::VDD_NOT_INSTALLED))?;
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED | FILE_FLAG_WRITE_THROUGH,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            anyhow::bail!("vdd_open_failed: {}", std::io::Error::last_os_error());
        }
        let handle = RawHandle(h as usize);
        let alive = Arc::new(AtomicBool::new(true));
        let a = alive.clone();
        std::thread::Builder::new()
            .name("vdd-keepalive".into())
            .spawn(move || {
                while a.load(Ordering::Relaxed) {
                    ioctl(handle, k::IOCTL_UPDATE, &[]);
                    std::thread::sleep(Duration::from_millis(k::KEEPALIVE_MS));
                }
            })?;
        Ok(Vdd { handle, alive, added: Mutex::new(Vec::new()) })
    }

    pub fn version(&self) -> Option<u32> {
        ioctl(self.handle, k::IOCTL_VERSION, &[]).filter(|v| *v != u32::MAX)
    }

    /// Add a display; its index.
    pub fn add(&self) -> anyhow::Result<u32> {
        let idx = ioctl(self.handle, k::IOCTL_ADD, &[]).filter(|v| *v != u32::MAX).ok_or_else(|| anyhow::anyhow!("vdd_add_failed"))?;
        ioctl(self.handle, k::IOCTL_UPDATE, &[]);
        self.added.lock().unwrap().push(idx);
        Ok(idx)
    }

    pub fn remove(&self, index: u32) {
        ioctl(self.handle, k::IOCTL_REMOVE, &remove_index_bytes(index));
        ioctl(self.handle, k::IOCTL_UPDATE, &[]);
        self.added.lock().unwrap().retain(|i| *i != index);
    }

    /// The displays this handle added (and keeps alive).
    pub fn added(&self) -> Vec<u32> { self.added.lock().unwrap().clone() }
}

impl Drop for Vdd {
    fn drop(&mut self) {
        for i in self.added() {
            self.remove(i);
        }
        self.alive.store(false, Ordering::Relaxed);
        unsafe { CloseHandle(self.handle.h()) };
    }
}

/// Monitors attached to the desktop, with their current mode.
pub fn list_displays() -> Vec<DisplayInfo> {
    let mut out = Vec::new();
    unsafe {
        let mut i = 0;
        loop {
            let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
            dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) == 0 {
                break;
            }
            i += 1;
            if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 {
                continue;
            }
            let mut dm: DEVMODEW = std::mem::zeroed();
            dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(dd.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) == 0 {
                continue;
            }
            let pos = dm.Anonymous1.Anonymous2.dmPosition;
            // The monitor under the adapter carries the PSCCDD id for Parsec's displays.
            let mut mon: DISPLAY_DEVICEW = std::mem::zeroed();
            mon.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            let mon_id = if EnumDisplayDevicesW(dd.DeviceName.as_ptr(), 0, &mut mon, 0) != 0 { from_wide(&mon.DeviceID) } else { String::new() };
            let adapter = from_wide(&dd.DeviceString);
            out.push(DisplayInfo {
                name: from_wide(&dd.DeviceName),
                virtual_vdd: adapter.to_ascii_lowercase().contains("parsec") || mon_id.to_ascii_uppercase().contains("PSCCDD"),
                adapter,
                width: dm.dmPelsWidth,
                height: dm.dmPelsHeight,
                hz: dm.dmDisplayFrequency,
                x: pos.x,
                y: pos.y,
                primary: dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
            });
        }
    }
    out
}

/// Set a monitor's mode (saved, so it survives a reconnect).
pub fn set_mode(name: &str, width: u32, height: u32, hz: u32) -> anyhow::Result<()> {
    unsafe {
        let n = wide(name);
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        dm.dmPelsWidth = width;
        dm.dmPelsHeight = height;
        dm.dmDisplayFrequency = hz;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | if hz > 0 { DM_DISPLAYFREQUENCY } else { 0 };
        let r = ChangeDisplaySettingsExW(n.as_ptr(), &dm, std::ptr::null_mut(), CDS_UPDATEREGISTRY, std::ptr::null());
        if r != DISP_CHANGE_SUCCESSFUL {
            anyhow::bail!("mode_refused: {name} {width}x{height}@{hz} (code {r})");
        }
    }
    Ok(())
}

static AWAKE: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Keep the PC and its display from sleeping (a thread holds the request).
pub fn keep_awake(on: bool) {
    let mut g = AWAKE.lock().unwrap();
    if let Some(flag) = g.take() {
        flag.store(false, Ordering::Relaxed);
    }
    if on {
        let flag = Arc::new(AtomicBool::new(true));
        let f = flag.clone();
        let _ = std::thread::Builder::new().name("keep-awake".into()).spawn(move || {
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
            while f.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
            }
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        });
        *g = Some(flag);
    }
}

pub fn keep_awake_on() -> bool { AWAKE.lock().unwrap().is_some() }

/// HKCU\Software\Microsoft\Windows\CurrentVersion\Run, through the registry API: spawning
/// reg.exe from a windowless app pops up a console window on every call.
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Padpilot";
const LEGACY_RUN_VALUE: &str = "PS5RemoteHost";

/// Set (Some) or delete (None) a value of the user's Run key.
pub fn run_value_set(name: &str, data: Option<&str>) -> anyhow::Result<()> {
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let key = wide(RUN_SUBKEY);
    let n = wide(name);
    let r = unsafe {
        match data {
            Some(d) => {
                let v = wide(d);
                RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32)
            }
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), n.as_ptr()),
        }
    };
    // Deleting a value that is not there is fine.
    if r != 0 && !(data.is_none() && r == 2) {
        anyhow::bail!("registry: error {r}");
    }
    Ok(())
}

/// A value of the user's Run key, if set.
pub fn run_value_get(name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key = wide(RUN_SUBKEY);
    let n = wide(name);
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut len) };
    (r == 0).then(|| from_wide(&buf))
}

pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\" --unattended", exe.display())
}

/// Start at logon (the user's Run key: no admin needed).
pub fn autostart_set(on: bool, exe: &Path) -> anyhow::Result<()> {
    // The entry from before the rename would start the old executable.
    if run_value_get(LEGACY_RUN_VALUE).is_some() {
        let _ = run_value_set(LEGACY_RUN_VALUE, None);
    }
    run_value_set(RUN_VALUE, on.then(|| autostart_command(exe)).as_deref())
}

pub fn autostart_get() -> bool {
    run_value_get(RUN_VALUE).is_some()
}
