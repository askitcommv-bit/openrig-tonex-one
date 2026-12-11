//! Cross-process per-device claim locks for multi-window Unified OpenRig.
//!
//! Each physical device (`Candidate::claim_key()`, e.g. `"tonex-one:SN123"` or
//! `"pod-hd-pro:usb-1"`) can be held by at most one OpenRig window at a time, while several
//! OpenRig windows can run side by side for different devices (ToneX One in window 1, POD HD Pro
//! in window 2, Standalone in window 3).
//!
//! On Windows this uses a lightweight named kernel mutex (`Local\OpenRigDev_<hash>`) that the OS
//! releases automatically even if a process crashes; on Unix it uses a non-blocking `flock` file
//! in `$XDG_RUNTIME_DIR` / `$TMPDIR`.

use std::collections::HashSet;
use std::sync::Mutex;

static IN_PROCESS_CLAIMS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn lock_name_for(claim_key: &str) -> String {
    let digest = crate::store::sha256_bytes(claim_key.as_bytes());
    let hash = crate::store::sha256_hex(&digest);
    format!("Local\\OpenRigDev_{}", &hash[..24])
}

fn with_local_claims<R>(f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
    let mut g = IN_PROCESS_CLAIMS.lock().unwrap_or_else(|e| e.into_inner());
    let set = g.get_or_insert_with(HashSet::new);
    f(set)
}

/// RAII handle representing exclusive ownership of one physical device across OpenRig windows.
pub struct DeviceClaimGuard {
    claim_key: String,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(all(unix, not(target_os = "android")))]
    _file: std::fs::File,
}

// SAFETY: The underlying Windows mutex handle / Unix lockfile FD is only closed on `Drop` and
// never dereferenced across threads concurrently.
unsafe impl Send for DeviceClaimGuard {}

impl DeviceClaimGuard {
    pub fn claim_key(&self) -> &str {
        &self.claim_key
    }
}

impl Drop for DeviceClaimGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
        with_local_claims(|set| {
            set.remove(&self.claim_key);
        });
    }
}

/// Attempt to claim `claim_key` exclusively across all running OpenRig processes.
/// Returns `None` if another window (or this process) already owns that device.
pub fn try_claim(claim_key: &str) -> Option<DeviceClaimGuard> {
    let already_local = with_local_claims(|set| set.contains(claim_key));
    if already_local {
        return None;
    }

    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null;
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let wide: Vec<u16> = OsStr::new(&lock_name_for(claim_key))
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Valid NUL-terminated UTF-16 buffer for the duration of the call.
        let h = unsafe { CreateMutexW(null(), 0, wide.as_ptr()) };
        if h.is_null() {
            return None;
        }
        // SAFETY: Thread-local Win32 last error immediately following `CreateMutexW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(h) };
            return None;
        }
        with_local_claims(|set| {
            set.insert(claim_key.to_string());
        });
        Some(DeviceClaimGuard {
            claim_key: claim_key.to_string(),
            handle: h,
        })
    }

    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::os::unix::io::AsRawFd;
        let safe = crate::store::safe_file_name(&lock_name_for(claim_key));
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
        // SAFETY: Valid open FD; exclusive non-blocking flock released automatically on drop.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return None;
        }
        with_local_claims(|set| {
            set.insert(claim_key.to_string());
        });
        Some(DeviceClaimGuard {
            claim_key: claim_key.to_string(),
            _file: file,
        })
    }

    #[cfg(any(target_os = "android", all(not(windows), not(unix))))]
    {
        with_local_claims(|set| {
            set.insert(claim_key.to_string());
        });
        Some(DeviceClaimGuard {
            claim_key: claim_key.to_string(),
        })
    }
}

/// Non-blocking probe: returns `true` if `claim_key` is currently claimed by another OpenRig window.
/// Never returns `true` for a device claimed by *this* process (`own_claim_key`).
pub fn is_claimed_elsewhere(claim_key: &str, own_claim_key: Option<&str>) -> bool {
    if own_claim_key == Some(claim_key) {
        return false;
    }
    if with_local_claims(|set| set.contains(claim_key)) {
        return true;
    }
    // Probe by trying to acquire and immediately releasing.
    match try_claim(claim_key) {
        Some(guard) => {
            drop(guard);
            false
        }
        None => true,
    }
}

/// Bring an existing OpenRig window whose title contains `label` to the foreground (Windows).
pub fn focus_device_window(label: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
        };

        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
            let needle = &*(lparam as *const String);
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title.contains("OpenRig") && title.contains(needle.as_str()) {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    SetForegroundWindow(hwnd);
                    return 0;
                }
            }
            1
        }

        let needle = label.to_string();
        unsafe {
            EnumWindows(Some(cb), (&needle as *const String) as LPARAM);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = label;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_guard_prevents_duplicate_and_releases_on_drop() {
        let key = "test-driver:unit-claim-1";
        assert!(!is_claimed_elsewhere(key, None));
        let guard = try_claim(key).expect("first claim succeeds");
        assert!(try_claim(key).is_none(), "second claim must fail");
        assert!(is_claimed_elsewhere(key, None));
        assert!(!is_claimed_elsewhere(key, Some(key)));
        drop(guard);
        assert!(!is_claimed_elsewhere(key, None));
        let guard2 = try_claim(key).expect("re-claim after drop succeeds");
        drop(guard2);
    }
}
