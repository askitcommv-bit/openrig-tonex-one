//! Single-instance guard for OpenRig desktop applications.
//!
//! Prevents multiple instances of the same OpenRig app from locking each other out of
//! USB MIDI or WASAPI Exclusive endpoints. On Windows, uses a named mutex and focuses
//! the existing window matching `window_title_match` if an instance is already running.

/// RAII guard holding the OS single-instance lock for the lifetime of `main()`.
#[cfg(windows)]
pub struct SingleInstanceGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Valid handle created by `CreateMutexW` and owned exclusively here.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Acquires a single-instance mutex; returns `None` (and focuses the existing window) if already running.
#[cfg(windows)]
pub fn acquire(mutex_name: &str, window_title_match: &str) -> Option<SingleInstanceGuard> {
    win::acquire_impl(mutex_name, window_title_match)
}

#[cfg(unix)]
pub struct SingleInstanceGuard(#[allow(dead_code)] std::fs::File);

#[cfg(unix)]
pub fn acquire(mutex_name: &str, _window_title_match: &str) -> Option<SingleInstanceGuard> {
    use std::os::unix::io::AsRawFd;

    let safe = crate::store::safe_file_name(mutex_name);
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = base.join(format!("{safe}.lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .ok()?;
    // SAFETY: `file` owns a valid file descriptor; non-blocking exclusive flock is released on drop.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Some(SingleInstanceGuard(file))
    } else {
        None
    }
}

#[cfg(all(not(windows), not(unix)))]
pub struct SingleInstanceGuard;

#[cfg(all(not(windows), not(unix)))]
pub fn acquire(_mutex_name: &str, _window_title_match: &str) -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard)
}

#[cfg(windows)]
mod win {
    use super::SingleInstanceGuard;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    fn wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn acquire_impl(mutex_name: &str, window_title_match: &str) -> Option<SingleInstanceGuard> {
        let name = wide_nul(mutex_name);
        // SAFETY: NUL-terminated UTF-16 string valid across the call.
        let h = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        if h.is_null() {
            return None;
        }
        // SAFETY: Reads thread-local Win32 last error set by `CreateMutexW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(h);
                focus_existing_window(window_title_match);
            }
            return None;
        }
        Some(SingleInstanceGuard(h))
    }

    unsafe extern "system" fn enum_wnd_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let needle = &*(lparam as *const String);
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if !needle.is_empty() && title.contains(needle.as_str()) {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
                return 0; // stop enumerating
            }
        }
        1
    }

    unsafe fn focus_existing_window(title_match: &str) {
        let needle = title_match.to_string();
        EnumWindows(Some(enum_wnd_cb), (&needle as *const String) as LPARAM);
    }
}
