//! The few Win32 calls the app needs: work area, window shape, topmost, beep, autostart.
//!
//! Each `unsafe` call is a plain FFI call with owned, valid arguments; nothing here keeps
//! pointers past the call.

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HWND_NOTOPMOST,
    HWND_TOPMOST, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsIconic, IsWindowVisible, LoadImageW,
    MB_ICONASTERISK, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SPI_GETWORKAREA, SW_HIDE,
    SW_SHOWNA, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SendMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, WM_SETICON,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The app's first name. Kept so an entry made by an older version can still be turned off.
const RUN_VALUE: &str = "TimeLog";

/// Only look for DLLs in System32 (`LOAD_LIBRARY_SEARCH_SYSTEM32`).
#[cfg(target_env = "gnu")]
const SYSTEM32_ONLY: u16 = 0x800;

/// The start of Windows' `IMAGE_LOAD_CONFIG_DIRECTORY64`, zero except for its size and the
/// DLL search rule.
#[cfg(target_env = "gnu")]
#[repr(C)]
struct LoadConfig {
    size: u32,
    unused: [u32; 18],
    csd_version: u16,
    dependent_load_flags: u16,
    rest: [u64; 30],
}

/// Tells Windows to load the DLLs this exe is linked to from System32 only, so a file with
/// the same name beside the exe is ignored. The linker finds this table by its name.
/// Microsoft's linker makes its own; `build.rs` gives it the same rule.
#[cfg(target_env = "gnu")]
#[used]
#[unsafe(no_mangle)]
static _load_config_used: LoadConfig = LoadConfig {
    size: size_of::<LoadConfig>() as u32,
    unused: [0; 18],
    csd_version: 0,
    dependent_load_flags: SYSTEM32_ONLY,
    rest: [0; 30],
};

/// Applies the same rule to DLLs that libraries load later, by name. Call first in `main`.
pub fn restrict_dll_search() {
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: takes a flag only.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Makes Windows report real screen pixels from the start, as it does once the window
/// exists, so positions agree at every display scale.
pub fn use_real_pixels() {
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    // SAFETY: takes a predefined constant; fails harmlessly on versions without it.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Native window handle, kept as an integer so the app struct stays `Send`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hwnd(isize);

impl Hwnd {
    pub fn from_raw(raw: isize) -> Self {
        Self(raw)
    }

    pub fn get(self) -> HWND {
        self.0 as HWND
    }

    /// Clips the window (drawing and clicks) to a rounded rect in physical pixels,
    /// relative to the window's top-left. Everything outside lets clicks fall through
    /// to whatever is underneath.
    pub fn set_shape(self, left: i32, top: i32, right: i32, bottom: i32, radius: i32) {
        // SAFETY: plain GDI calls; on success the system owns the region, so it is
        // neither used nor freed afterwards.
        unsafe {
            let rgn = CreateRoundRectRgn(left, top, right + 1, bottom + 1, radius * 2, radius * 2);
            if !rgn.is_null() {
                SetWindowRgn(self.get(), rgn, 1);
            }
        }
    }

    /// Outer window rectangle in physical screen pixels: (left, top, right, bottom).
    pub fn rect(self) -> Option<(i32, i32, i32, i32)> {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: `r` is a valid, writable RECT for the duration of the call.
        let ok = unsafe { GetWindowRect(self.get(), &raw mut r) };
        (ok != 0).then_some((r.left, r.top, r.right, r.bottom))
    }

    /// Moves the window's top-left to (x, y) physical pixels, keeping size, z-order and focus.
    pub fn move_to(self, x: i32, y: i32) {
        // SAFETY: valid window handle owned by this process.
        unsafe {
            SetWindowPos(
                self.get(),
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Hides the 1px border Windows 11 draws around frameless windows.
    pub fn hide_dwm_border(self) {
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DwmSetWindowAttribute,
        };
        let none: u32 = DWMWA_COLOR_NONE;
        // SAFETY: passes a pointer to a local u32 and its exact size; DWM copies it.
        unsafe {
            DwmSetWindowAttribute(
                self.get(),
                DWMWA_BORDER_COLOR as u32,
                (&raw const none).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    /// Hides the window without closing, minimising or unfocusing it, or shows it again. It
    /// can still be drawn to while hidden.
    pub fn set_hidden(self, hidden: bool) {
        use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
        let value = i32::from(hidden);
        // SAFETY: passes a pointer to a local BOOL and its exact size; DWM copies it.
        unsafe {
            DwmSetWindowAttribute(
                self.get(),
                DWMWA_CLOAK as u32,
                (&raw const value).cast(),
                size_of::<i32>() as u32,
            );
        }
    }

    /// Keeps the window above all others, or lets them cover it. Never activates it.
    pub fn set_on_top(self, on: bool) {
        // Held throughout, so `raise_if_on_top` can't undo this from its own thread.
        let mut on_top = ON_TOP.lock().expect("no panic while held");
        *on_top = on;
        self.stack(if on { HWND_TOPMOST } else { HWND_NOTOPMOST });
    }

    /// Lifts the window back above other always-on-top windows, if it should be on top.
    pub fn raise_if_on_top(self) {
        let on_top = ON_TOP.lock().expect("no panic while held");
        if *on_top {
            self.stack(HWND_TOPMOST);
        }
    }

    fn stack(self, after: HWND) {
        // SAFETY: valid window handle owned by this process; flags keep position, size and
        // focus. Asynchronous, so it can't wait on the window's thread while `ON_TOP` is held.
        unsafe {
            SetWindowPos(
                self.get(),
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    pub fn is_visible(self) -> bool {
        // SAFETY: only reads the state of our own window.
        unsafe { IsWindowVisible(self.get()) != 0 }
    }

    pub fn is_minimized(self) -> bool {
        // SAFETY: only reads the state of our own window.
        unsafe { IsIconic(self.get()) != 0 }
    }

    /// Sets how the window behaves among others; see [`Role`].
    pub fn set_role(self, role: Role) {
        *ROLE.lock().expect("no panic while held") = role;
        // SAFETY: reads and writes this window's own extended style bits, and hides and shows
        // it without activating.
        unsafe {
            let old = GetWindowLongPtrW(self.get(), GWL_EXSTYLE) as u32;
            let new = role.apply(old);
            // The taskbar only looks at these again when a window is shown.
            let listed = |style: u32| style & WS_EX_APPWINDOW != 0;
            let reshow = listed(old) != listed(new) && self.is_visible();
            if reshow {
                ShowWindow(self.get(), SW_HIDE);
            }
            SetWindowLongPtrW(self.get(), GWL_EXSTYLE, new as isize);
            if reshow {
                ShowWindow(self.get(), SW_SHOWNA);
            }
        }
    }

    /// Uses the exe's own icon for the taskbar and Alt-Tab, at the sizes Windows wants.
    pub fn set_icon_from_exe(self) {
        /// The id `build.rs` gives the icon.
        const ICON: usize = 1;
        for (kind, width, height) in [
            (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
            (ICON_BIG, SM_CXICON, SM_CYICON),
        ] {
            // SAFETY: `ICON` is a resource id, which this call accepts in place of a name; a
            // missing icon gives null, which is skipped. The icon lives as long as the app.
            unsafe {
                let icon = LoadImageW(
                    GetModuleHandleW(std::ptr::null()),
                    ICON as *const u16,
                    IMAGE_ICON,
                    GetSystemMetrics(width),
                    GetSystemMetrics(height),
                    0,
                );
                if !icon.is_null() {
                    SendMessageW(self.get(), WM_SETICON, kind as usize, icon as isize);
                }
            }
        }
    }
}

/// How the window behaves among others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Not in the taskbar or Alt-Tab, and clicks on it don't take focus from your work.
    Pill,
    /// Like the pill, but can take focus, for typing.
    Panel,
    /// A normal app window, in the taskbar and Alt-Tab.
    App,
}

impl Role {
    /// The extended window style for this role, keeping unrelated bits of `style`.
    fn apply(self, style: u32) -> u32 {
        let own = match self {
            Self::Pill => WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            Self::Panel => WS_EX_TOOLWINDOW,
            Self::App => WS_EX_APPWINDOW,
        };
        style & !(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_APPWINDOW) | own
    }
}

static ROLE: Mutex<Role> = Mutex::new(Role::Pill);

/// Puts the current role into a style about to be set. The window library sets its own idea
/// of the style now and then, for one when the window first appears.
pub fn keep_role(style: u32) -> u32 {
    ROLE.lock().expect("no panic while held").apply(style)
}

/// Whether the window should stay above all others.
static ON_TOP: Mutex<bool> = Mutex::new(true);

/// The primary monitor's work area (screen minus taskbar) in physical pixels.
pub fn work_area() -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `r` is a valid, writable RECT for the duration of the call.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut r).cast::<c_void>(), 0) };
    (ok != 0).then_some((r.left, r.top, r.right, r.bottom))
}

/// The work area of the display at, or nearest to, a point in physical pixels.
pub fn work_area_at((x, y): (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    let zero = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: zero,
        rcWork: zero,
        dwFlags: 0,
    };
    let point = windows_sys::Win32::Foundation::POINT { x, y };
    // SAFETY: the point is passed by value, and `info` is writable with its size filled in.
    let ok = unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &raw mut info)
    };
    let r = info.rcWork;
    (ok != 0).then_some((r.left, r.top, r.right, r.bottom))
}

/// Physical pixels per point for the primary monitor, before any window exists.
pub fn system_scale() -> f32 {
    // SAFETY: no arguments; returns the system DPI.
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// Holds the single-instance mutex for the life of the process.
pub struct Instance(windows_sys::Win32::Foundation::HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: closes the valid handle created in `claim`.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Claims the single-instance name. `Ok(None)` when another copy already has it.
///
/// # Errors
///
/// Fails when Windows can't create the mutex, so nothing is known about other copies.
pub fn single_instance() -> std::io::Result<Option<Instance>> {
    // The first name again, so an older copy and this one don't both write the log.
    claim("Local\\TimeLog.single-instance")
}

fn claim(name: &str) -> std::io::Result<Option<Instance>> {
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
    let name = wide(name);
    // SAFETY: valid NUL-terminated name; default security; the handle is owned by `Instance`.
    let handle = unsafe {
        windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr())
    };
    // SAFETY: reads the calling thread's last error right after the call.
    let error = unsafe { GetLastError() };
    if handle.is_null() {
        // Denied: the name exists but belongs to a copy running with other rights.
        return if error == ERROR_ACCESS_DENIED {
            Ok(None)
        } else {
            Err(std::io::Error::from_raw_os_error(error as i32))
        };
    }
    let instance = Instance(handle);
    Ok((error != ERROR_ALREADY_EXISTS).then_some(instance))
}

/// Shows a plain message box and waits for OK.
pub fn message(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONINFORMATION, MB_SETFOREGROUND, MessageBoxW,
    };
    let (text, title) = (wide(text), wide("LOG"));
    // SAFETY: both strings are NUL-terminated and outlive the call; no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

/// Local year, month, day, hour, minute, second.
pub fn local_time() -> [u16; 6] {
    // SAFETY: `SYSTEMTIME` is plain integers, for which zero is valid; the call fills it in.
    let t = unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&raw mut t);
        t
    };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond]
}

/// Time since start-up, leaving out time the PC was asleep.
pub fn awake_time() -> Option<Duration> {
    let mut ticks = 0u64;
    // SAFETY: `ticks` is a valid, writable u64 for the duration of the call.
    let ok = unsafe {
        windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&raw mut ticks)
    };
    // One tick is 100 ns.
    (ok != 0).then(|| Duration::from_micros(ticks / 10))
}

/// The Windows folder, from the system itself and not from an environment variable.
pub fn windows_dir() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: the pointer and length describe `buf`, which the call fills in.
    let len = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    // Zero means failure; more than the buffer means it didn't fit.
    (1..buf.len())
        .contains(&len)
        .then(|| PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// Opens a file or folder through Windows Explorer, by its full path so that another
/// `explorer.exe` can't be picked up instead.
pub fn open_in_explorer(path: &Path) -> std::io::Result<()> {
    let dir = windows_dir().ok_or_else(std::io::Error::last_os_error)?;
    std::process::Command::new(dir.join("explorer.exe"))
        .arg(path)
        .spawn()
        .map(drop)
}

/// Whether the drive holding `path` can restrict who changes its files (exFAT and FAT
/// can't). `None` when Windows doesn't say.
pub fn drive_has_permissions(path: &Path) -> Option<bool> {
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = [0u16; 261];
    let mut flags = 0u32;
    // SAFETY: `path` is NUL-terminated; `root` and `flags` are writable and their sizes are
    // passed along; unused outputs are null with zero length, as documented.
    let ok = unsafe {
        GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
            && GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut flags,
                std::ptr::null_mut(),
                0,
            ) != 0
    };
    ok.then_some(flags & FILE_PERSISTENT_ACLS != 0)
}

/// Mouse position in physical screen pixels.
pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: `p` is a valid, writable POINT for the duration of the call.
    let ok = unsafe { GetCursorPos(&raw mut p) };
    (ok != 0).then_some((p.x, p.y))
}

/// The system "done" chime.
pub fn beep() {
    // SAFETY: no pointers involved.
    unsafe {
        MessageBeep(MB_ICONASTERISK);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// An open registry key, closed when dropped.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: closes the key this value owns, once.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

/// Turns "start with Windows" on (pointing at this exe) or off.
pub fn set_autostart(on: bool) -> std::io::Result<()> {
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    let check = |status: u32| match status {
        0 => Ok(()),
        s => Err(std::io::Error::from_raw_os_error(s as i32)),
    };
    let key_path = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: valid NUL-terminated strings and an out-pointer to a local handle.
    check(unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_path.as_ptr(),
            0,
            KEY_SET_VALUE,
            &raw mut key,
        )
    })?;
    let key = Key(key);
    if on {
        let exe = std::env::current_exe()?;
        let quote = u16::from(b'"');
        let value: Vec<u16> = std::iter::once(quote)
            .chain(exe.as_os_str().encode_wide())
            .chain([quote, 0])
            .collect();
        let bytes = u32::try_from(value.len() * 2).map_err(std::io::Error::other)?;
        // SAFETY: `value` outlives the call and `bytes` is its exact size in bytes.
        check(unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                bytes,
            )
        })
    } else {
        // SAFETY: valid open key and NUL-terminated value name.
        match unsafe { RegDeleteValueW(key.0, name.as_ptr()) } {
            ERROR_FILE_NOT_FOUND => Ok(()), // already off
            s => check(s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_is_found_by_full_path_in_the_windows_folder() {
        let dir = windows_dir().expect("windows folder");
        assert!(dir.is_absolute());
        assert!(dir.join("explorer.exe").is_file());
        assert!(dir.join("System32").is_dir());
    }

    #[test]
    fn a_second_claim_on_the_name_is_refused_until_the_first_ends() {
        let name = format!("Local\\TimeLog.test-{}", std::process::id());
        let first = claim(&name).expect("create").expect("free");
        assert!(claim(&name).expect("create").is_none());
        drop(first);
        assert!(claim(&name).expect("create").is_some());
    }

    #[test]
    fn a_name_windows_rejects_is_an_error_not_a_go_ahead() {
        assert!(claim("Local\\bad\\name").is_err());
    }

    #[test]
    fn only_the_full_view_is_in_the_taskbar_and_other_styles_survive() {
        const TOPMOST: u32 = 8;
        for (role, listed, focusable) in [
            (Role::Pill, false, false),
            (Role::Panel, false, true),
            (Role::App, true, true),
        ] {
            for before in [TOPMOST, u32::MAX] {
                let style = role.apply(before);
                assert_eq!(style & WS_EX_APPWINDOW != 0, listed);
                assert_eq!(style & WS_EX_TOOLWINDOW == 0, listed);
                assert_eq!(style & WS_EX_NOACTIVATE == 0, focusable);
                assert_ne!(style & TOPMOST, 0);
            }
        }
    }

    #[test]
    fn system_drive_has_permissions() {
        let dir = windows_dir().expect("windows folder");
        assert_eq!(drive_has_permissions(&dir), Some(true));
    }

    #[test]
    fn awake_clock_moves_forward() {
        let a = awake_time().expect("clock");
        std::thread::sleep(Duration::from_millis(40));
        assert!(awake_time().expect("clock") > a);
    }
}
