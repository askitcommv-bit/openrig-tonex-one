//! Native Windows HID FastSDP bootloader + single-instance guard for ToneX One Software.
//!
//! Speaks NXP i.MX RT106x Serial Download Protocol (VID 0x1FC9, PID 0x0135) directly over
//! Windows Win32 HID (`SetupDi` + `hid.dll` + overlapped `WriteFile`/`ReadFile`) with zero
//! external dependencies or Python scripts.
//!
//! SAFETY: Only ever uploads to volatile OCRAM (`0x2022_0000` & `0x2027_D000`) and jumps.
//! Zero QSPI flash or OTP fuse writes!

use anyhow::{anyhow, bail, Result};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SDP_VID: u16 = 0x1FC9;
pub const SDP_PID: u16 = 0x0135;

pub const FW_BASE_ADDR: u32 = 0x2022_0000;
pub const NAMB_ADDR: u32 = 0x2027_D000;
pub const BUNDLED_FW_VER: (u8, u8, u8) = (1, 2, 14);
pub const BUNDLED_FW_VERSION: &str = "v1.2.14";

/// Compiled ToneX One Open Firmware binary (`nam-a2/fw/build/tonex_nam_a2.bin`) bundled in RAM.
pub const BUNDLED_FW_BIN: &[u8] = include_bytes!("../../assets/firmware/tonex_nam_a2.bin");
/// Default NAM A2-Lite capture weights loaded into OCRAM alongside the firmware.
pub const BUNDLED_NAMB_BIN: &[u8] = include_bytes!("../../assets/firmware/a2lite.namb");
/// NXP i.MX RT1061 XIP ARM Thumb RAM-copy boot stub (`nam-a2/fw/build/boot_stub.bin`).
pub const BUNDLED_BOOT_STUB: &[u8] = include_bytes!("../../assets/firmware/boot_stub.bin");

#[derive(Debug, Clone)]
pub struct BootProgress {
    pub running: bool,
    pub fraction: f32,
    pub message: String,
    pub last_ok: Option<String>,
    pub last_err: Option<String>,
    pub finished_ok_at: Option<Instant>,
}

impl Default for BootProgress {
    fn default() -> Self {
        Self {
            running: false,
            fraction: 0.0,
            message: String::new(),
            last_ok: None,
            last_err: None,
            finished_ok_at: None,
        }
    }
}

pub struct FirmwareBootState {
    pub open: bool,
    pub sdp_present: bool,
    pub last_sdp_check: Instant,
    pub progress: Arc<Mutex<BootProgress>>,
    pub verified_backup_path: Option<std::path::PathBuf>,
    pub backup_notice: Option<String>,
    pub confirm_install: bool,
    pub confirm_restore: bool,
    pub risk_accepted: bool,
    /// "Upgrade" was clicked: once the new firmware runs from RAM (Step 1), open the install
    /// confirmation (Step 3).
    pub pending_upgrade: bool,
}

impl FirmwareBootState {
    pub fn new() -> Self {
        let mut s = Self {
            open: false,
            sdp_present: false,
            last_sdp_check: Instant::now() - Duration::from_secs(10),
            progress: Arc::new(Mutex::new(BootProgress::default())),
            verified_backup_path: None,
            backup_notice: None,
            confirm_install: false,
            confirm_restore: false,
            risk_accepted: false,
            pending_upgrade: false,
        };
        s.refresh_backup_status();
        s
    }

    pub fn refresh_backup_status(&mut self) {
        let dir = pod_store::data_dir().join("backups");
        let found = std::fs::read_dir(&dir).ok().and_then(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .find(|p| {
                    p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))
                        && std::fs::metadata(p).is_ok_and(|m| m.len() >= 1024 * 1024)
                        && p.with_extension("sha256").exists()
                })
        });
        self.verified_backup_path = found;
    }

    pub fn poll_sdp(&mut self, connected_open_fw: bool) {
        let interval = if self.open {
            Duration::from_millis(600)
        } else if !connected_open_fw {
            Duration::from_millis(1200)
        } else {
            Duration::from_secs(4)
        };
        if self.last_sdp_check.elapsed() >= interval {
            self.last_sdp_check = Instant::now();
            self.sdp_present = is_sdp_present();
        }
    }

    pub fn snapshot(&self) -> BootProgress {
        self.progress.lock().map(|p| p.clone()).unwrap_or_default()
    }

    pub fn start_ram_boot(&mut self, ctx: eframe::egui::Context, already_running_open_fw: bool) {
        {
            let Ok(mut p) = self.progress.lock() else { return };
            if p.running {
                return;
            }
            p.running = true;
            p.fraction = 0.02;
            p.message = if already_running_open_fw {
                "Rebooting ToneX One into SDP loader mode…".into()
            } else {
                "Looking for ToneX One in NXP SDP mode (1FC9:0135)…".into()
            };
            p.last_ok = None;
            p.last_err = None;
            p.finished_ok_at = None;
        }
        let shared = Arc::clone(&self.progress);
        std::thread::spawn(move || {
            let update = |frac: f32, msg: &str| {
                if let Ok(mut p) = shared.lock() {
                    p.fraction = frac;
                    p.message = msg.to_string();
                }
                ctx.request_repaint();
            };
            let timeout = if already_running_open_fw {
                Duration::from_secs(6)
            } else {
                Duration::from_secs(3)
            };
            let res = boot_ram_firmware_with_timeout(BUNDLED_FW_BIN, BUNDLED_NAMB_BIN, timeout, &update);
            if let Ok(mut p) = shared.lock() {
                p.running = false;
                match res {
                    Ok(hab) => {
                        p.fraction = 1.0;
                        p.message = "Booted into RAM! Waiting for USB Audio + MIDI…".into();
                        p.last_ok = Some(format!(
                            "Open Firmware {BUNDLED_FW_VERSION} booted to RAM (HAB 0x{hab:08X}, zero flash writes)."
                        ));
                        p.finished_ok_at = Some(Instant::now());
                    }
                    Err(e) => {
                        p.fraction = 0.0;
                        p.message.clear();
                        p.last_err = Some(format!("{e}"));
                        p.finished_ok_at = None;
                    }
                }
            }
            ctx.request_repaint();
        });
    }
}

/// Builds the 256-byte-aligned NXP i.MX RT IVT + Boot Data + firmware image (identical to `build_and_boot.py`).
fn build_ivt(code: &[u8]) -> Vec<u8> {
    let sz = ((0x40 + code.len() + 0xFF) / 0x100) * 0x100;
    let mut img = vec![0u8; sz];
    let ivt: [u32; 8] = [
        0x4020_00D1,
        FW_BASE_ADDR + 0x41,
        0,
        0,
        FW_BASE_ADDR + 0x20,
        FW_BASE_ADDR,
        0,
        0,
    ];
    for (i, &w) in ivt.iter().enumerate() {
        img[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let boot_data: [u32; 3] = [FW_BASE_ADDR, sz as u32, 0];
    for (i, &w) in boot_data.iter().enumerate() {
        let off = 0x20 + i * 4;
        img[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }
    img[0x40..0x40 + code.len()].copy_from_slice(code);
    img
}

/// Checks if a ToneX One in NXP SDP Loader Mode (`VID 1FC9:PID 0135`) is currently plugged in.
#[cfg(windows)]
pub fn is_sdp_present() -> bool {
    win::find_sdp_device_path().is_some()
}

#[cfg(target_os = "linux")]
pub fn is_sdp_present() -> bool {
    linux_hidraw::find_sdp_device_path().is_some()
}

#[cfg(target_os = "macos")]
pub fn is_sdp_present() -> bool {
    macos_hid::is_sdp_present_cached()
}

#[cfg(all(not(windows), not(target_os = "linux"), not(target_os = "macos")))]
pub fn is_sdp_present() -> bool {
    false
}

/// Opens SDP (waiting up to `timeout`), uploads `a2lite.namb` + IVT-wrapped `fw_bin` to OCRAM,
/// and jumps to `FW_BASE_ADDR`. Returns the HAB status word (`0x56787856` on open chips).
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn boot_ram_firmware_with_timeout(
    fw_bin: &[u8],
    namb_bin: &[u8],
    timeout: Duration,
    on_progress: &dyn Fn(f32, &str),
) -> Result<u32> {
    #[cfg(windows)]
    use win as platform_sdp;
    #[cfg(target_os = "linux")]
    use linux_hidraw as platform_sdp;
    #[cfg(target_os = "macos")]
    use macos_hid as platform_sdp;

    let deadline = Instant::now() + timeout;
    let mut dev = loop {
        if let Some(path) = platform_sdp::find_sdp_device_path() {
            match platform_sdp::HidSdp::open(&path) {
                Ok(d) => break d,
                Err(_) if Instant::now() < deadline => {}
                Err(e) => return Err(e),
            }
        }
        if Instant::now() >= deadline {
            bail!(
                "ToneX One not detected in SDP Loader mode (VID 1FC9:0135).\n\
                 Unplug USB-C, press and hold the stomp footswitch, plug USB-C back in, then try again."
            );
        }
        std::thread::sleep(Duration::from_millis(120));
    };

    on_progress(0.08, "Connected to NXP SDP loader — reading HAB status…");
    let hab = dev.read_status()?;

    let img = build_ivt(fw_bin);
    let total_bytes = (namb_bin.len() + img.len()).max(1) as f32;

    on_progress(0.12, &format!("Uploading default NAM weights ({} B) to RAM…", namb_bin.len()));
    dev.write_file(NAMB_ADDR, namb_bin, |sent| {
        let frac = 0.12 + 0.10 * (sent as f32 / namb_bin.len().max(1) as f32);
        on_progress(frac, "Uploading default NAM weights to RAM…");
    })?;

    on_progress(
        0.22,
        &format!("Uploading Open Firmware {BUNDLED_FW_VERSION} ({} KB) to RAM…", img.len() / 1024),
    );
    dev.write_file(FW_BASE_ADDR, &img, |sent| {
        let frac = 0.22 + 0.72 * ((namb_bin.len() + sent) as f32 / total_bytes);
        on_progress(
            frac.min(0.95),
            &format!("Uploading Open Firmware {BUNDLED_FW_VERSION} to RAM ({}/{} KB)…", sent / 1024, img.len() / 1024),
        );
    })?;

    on_progress(0.97, "Jumping to Open Firmware in RAM (zero flash writes)…");
    dev.jump_and_run(FW_BASE_ADDR)?;
    drop(dev);
    std::thread::sleep(Duration::from_millis(600));
    Ok(hab)
}

#[cfg(all(not(windows), not(target_os = "linux"), not(target_os = "macos")))]
pub fn boot_ram_firmware_with_timeout(
    _fw_bin: &[u8],
    _namb_bin: &[u8],
    _timeout: Duration,
    _on_progress: &dyn Fn(f32, &str),
) -> Result<u32> {
    bail!("Built-in USB HID SDP loader is currently supported on Windows, Linux, and macOS only")
}

#[cfg(target_os = "macos")]
mod macos_hid {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;

    struct PollerState {
        present: AtomicBool,
        path: Mutex<Option<CString>>,
    }

    static POLLER: OnceLock<Arc<PollerState>> = OnceLock::new();

    fn poller() -> &'static Arc<PollerState> {
        POLLER.get_or_init(|| {
            let state = Arc::new(PollerState {
                present: AtomicBool::new(false),
                path: Mutex::new(None),
            });
            let bg = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name("openrig-macos-sdp-poll".into())
                .spawn(move || {
                    // Keep HidApi (and macOS IOHIDManager) bound to this single background
                    // thread's private CFRunLoop, using full enumeration (0, 0) so
                    // IOHIDManagerSetDeviceMatching stays NULL across polls.
                    let mut api = match hidapi::HidApi::new() {
                        Ok(a) => Some(a),
                        Err(e) => {
                            eprintln!("[openrig-sdp] macOS HidApi::new() failed: {e}");
                            None
                        }
                    };
                    loop {
                        if api.is_none() {
                            api = hidapi::HidApi::new().ok();
                        }
                        let found = if let Some(ref mut a) = api {
                            let _ = a.refresh_devices();
                            let p = a
                                .device_list()
                                .find(|info| {
                                    info.vendor_id() == SDP_VID && info.product_id() == SDP_PID
                                })
                                .map(|info| info.path().to_owned());
                            p
                        } else {
                            None
                        };
                        let is_present = found.is_some();
                        if let Ok(mut guard) = bg.path.lock() {
                            *guard = found;
                        }
                        bg.present.store(is_present, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(600));
                    }
                });
            state
        })
    }

    /// Non-blocking SDP presence check safe to call from the macOS UI main thread.
    pub fn is_sdp_present_cached() -> bool {
        poller().present.load(Ordering::Relaxed)
    }

    pub fn find_sdp_device_path() -> Option<CString> {
        poller().path.lock().ok().and_then(|g| g.clone())
    }

    pub struct HidSdp {
        dev: hidapi::HidDevice,
    }

    impl HidSdp {
        pub fn open(path: &CStr) -> Result<Self> {
            let api = hidapi::HidApi::new().map_err(|e| {
                anyhow!(
                    "Failed to initialize macOS HID API for ToneX One SDP loader: {e}\n\
                     Check System Settings -> Privacy & Security -> Input Monitoring / USB Access \
                     (Systemeinstellungen -> Datenschutz & Sicherheit -> Eingabeueberwachung / USB-Zugriff)."
                )
            })?;
            let dev = api.open_path(path).map_err(|e| {
                anyhow!(
                    "Failed to open ToneX One SDP HID device on macOS: {e}\n\
                     If access was denied, allow this app under System Settings -> Privacy & Security -> \
                     Input Monitoring / USB Access (Systemeinstellungen -> Datenschutz & Sicherheit -> \
                     Eingabeueberwachung / USB-Zugriff) and reconnect USB-C."
                )
            })?;
            Ok(Self { dev })
        }

        fn write_report(&mut self, payload: &[u8]) -> Result<()> {
            let written = self
                .dev
                .write(payload)
                .map_err(|e| anyhow!("SDP macOS HID write failed: {e}"))?;
            if written < payload.len() {
                bail!(
                    "SDP macOS HID short write ({written} of {} bytes)",
                    payload.len()
                );
            }
            Ok(())
        }

        fn read_report(&mut self, timeout_ms: i32) -> Result<Vec<u8>> {
            let mut buf = vec![0u8; 65];
            let n = self
                .dev
                .read_timeout(&mut buf, timeout_ms)
                .map_err(|e| anyhow!("SDP macOS HID read failed: {e}"))?;
            if n == 0 {
                bail!("SDP macOS HID read timeout");
            }
            buf.truncate(n);
            Ok(buf)
        }

        fn send_cmd(&mut self, cmd16: [u8; 16]) -> Result<()> {
            let mut rep = [0u8; 17];
            rep[0] = 0x01;
            rep[1..17].copy_from_slice(&cmd16);
            self.write_report(&rep)
        }

        pub fn read_status(&mut self) -> Result<u32> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x05;
            cmd[1] = 0x05;
            self.send_cmd(cmd)?;
            let hab = self.read_report(2000)?;
            let _st = self.read_report(2000)?;
            if hab.len() < 5 {
                return Err(anyhow!("Short HAB response from SDP ({} bytes)", hab.len()));
            }
            Ok(u32::from_le_bytes([hab[1], hab[2], hab[3], hab[4]]))
        }

        pub fn write_file(
            &mut self,
            addr: u32,
            data: &[u8],
            on_sent: impl Fn(usize),
        ) -> Result<()> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x04;
            cmd[1] = 0x04;
            cmd[2..6].copy_from_slice(&addr.to_be_bytes());
            cmd[6] = 0; // format = 0
            cmd[7..11].copy_from_slice(&(data.len() as u32).to_be_bytes());
            self.send_cmd(cmd)?;

            let mut rep = [0u8; 1025];
            rep[0] = 0x02;
            let mut sent = 0usize;
            for chunk in data.chunks(1024) {
                rep[1..1 + chunk.len()].copy_from_slice(chunk);
                if chunk.len() < 1024 {
                    rep[1 + chunk.len()..].fill(0);
                }
                self.write_report(&rep)?;
                sent += chunk.len();
                if sent % (8 * 1024) == 0 || sent == data.len() {
                    on_sent(sent);
                }
            }
            let _hab = self.read_report(3000)?;
            let _st = self.read_report(3000)?;
            Ok(())
        }

        pub fn jump_and_run(&mut self, addr: u32) -> Result<()> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x0B;
            cmd[1] = 0x0B;
            cmd[2..6].copy_from_slice(&addr.to_be_bytes());
            self.send_cmd(cmd)?;
            // NXP SDP JUMP_ADDRESS immediately jumps to the IVT entry and disconnects USB HID
            // with no reply; never issue a post-jump read that can hang on HID teardown.
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_hidraw {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::io::AsRawFd;
    use std::path::{Path, PathBuf};

    pub fn find_sdp_device_path() -> Option<PathBuf> {
        let entries = std::fs::read_dir("/sys/class/hidraw").ok()?;
        let target = format!("{:08X}:{:08X}", SDP_VID as u32, SDP_PID as u32);
        for entry in entries.flatten() {
            let name = entry.file_name();
            let uevent_path = entry.path().join("device").join("uevent");
            let Ok(text) = std::fs::read_to_string(uevent_path) else {
                continue;
            };
            let matches = text.lines().any(|line| {
                line.strip_prefix("HID_ID=")
                    .map(|val| val.to_ascii_uppercase().ends_with(&target))
                    .unwrap_or(false)
            });
            if matches {
                return Some(PathBuf::from("/dev").join(name));
            }
        }
        None
    }

    pub struct HidSdp {
        file: File,
    }

    impl HidSdp {
        pub fn open(path: &Path) -> Result<Self> {
            let file = OpenOptions::new().read(true).write(true).open(path).map_err(|e| {
                if e.kind() == ErrorKind::PermissionDenied {
                    anyhow!(
                        "Permission denied opening {} for ToneX One SDP loader.\n\
                         Install the udev rule in README.md (VID 1fc9 / PID 0135, MODE=\"0666\"), \
                         reload udev, and reconnect USB-C.",
                        path.display()
                    )
                } else {
                    anyhow!("Failed to open ToneX One SDP HID device {}: {e}", path.display())
                }
            })?;
            Ok(Self { file })
        }

        fn write_report(&mut self, payload: &[u8]) -> Result<()> {
            self.file
                .write_all(payload)
                .map_err(|e| anyhow!("SDP hidraw write failed: {e}"))
        }

        fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
            let mut pfd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: valid pollfd pointer referencing our open hidraw descriptor.
            let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms as libc::c_int) };
            if ready < 0 {
                bail!("SDP hidraw poll failed: {}", std::io::Error::last_os_error());
            }
            if ready == 0 {
                bail!("SDP hidraw read timeout");
            }
            let mut buf = vec![0u8; 65];
            let n = self
                .file
                .read(&mut buf)
                .map_err(|e| anyhow!("SDP hidraw read failed: {e}"))?;
            buf.truncate(n);
            Ok(buf)
        }

        fn send_cmd(&mut self, cmd16: [u8; 16]) -> Result<()> {
            let mut rep = [0u8; 17];
            rep[0] = 0x01;
            rep[1..17].copy_from_slice(&cmd16);
            self.write_report(&rep)
        }

        pub fn read_status(&mut self) -> Result<u32> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x05;
            cmd[1] = 0x05;
            self.send_cmd(cmd)?;
            let hab = self.read_report(2000)?;
            let _st = self.read_report(2000)?;
            if hab.len() < 5 {
                return Err(anyhow!("Short HAB response from SDP ({} bytes)", hab.len()));
            }
            Ok(u32::from_le_bytes([hab[1], hab[2], hab[3], hab[4]]))
        }

        pub fn write_file(
            &mut self,
            addr: u32,
            data: &[u8],
            on_sent: impl Fn(usize),
        ) -> Result<()> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x04;
            cmd[1] = 0x04;
            cmd[2..6].copy_from_slice(&addr.to_be_bytes());
            cmd[6] = 0;
            cmd[7..11].copy_from_slice(&(data.len() as u32).to_be_bytes());
            self.send_cmd(cmd)?;

            let mut rep = [0u8; 1025];
            rep[0] = 0x02;
            let mut sent = 0usize;
            for chunk in data.chunks(1024) {
                rep[1..1 + chunk.len()].copy_from_slice(chunk);
                if chunk.len() < 1024 {
                    rep[1 + chunk.len()..].fill(0);
                }
                self.write_report(&rep)?;
                sent += chunk.len();
                if sent % (8 * 1024) == 0 || sent == data.len() {
                    on_sent(sent);
                }
            }
            let _hab = self.read_report(3000)?;
            let _st = self.read_report(3000)?;
            Ok(())
        }

        pub fn jump_and_run(&mut self, addr: u32) -> Result<()> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x0B;
            cmd[1] = 0x0B;
            cmd[2..6].copy_from_slice(&addr.to_be_bytes());
            self.send_cmd(cmd)?;
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        }
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{
        HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
        HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    pub fn find_sdp_device_path() -> Option<Vec<u16>> {
        unsafe {
            let mut hid_guid: GUID = std::mem::zeroed();
            HidD_GetHidGuid(&mut hid_guid);

            let dev_info = SetupDiGetClassDevsW(
                &hid_guid,
                null(),
                null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if dev_info == INVALID_HANDLE_VALUE as isize {
                return None;
            }

            let mut found = None;
            let mut idx: u32 = 0;
            loop {
                let mut if_data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
                if_data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                if SetupDiEnumDeviceInterfaces(dev_info, null(), &hid_guid, idx, &mut if_data) == 0 {
                    break;
                }
                idx += 1;

                let mut req_size: u32 = 0;
                SetupDiGetDeviceInterfaceDetailW(
                    dev_info,
                    &if_data,
                    null_mut(),
                    0,
                    &mut req_size,
                    null_mut(),
                );
                if req_size == 0 {
                    continue;
                }

                let mut detail_buf = vec![0u8; req_size as usize];
                let detail = detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(
                    dev_info,
                    &if_data,
                    detail,
                    req_size,
                    null_mut(),
                    null_mut(),
                ) == 0
                {
                    continue;
                }

                let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
                let mut path_len = 0usize;
                while *path_ptr.add(path_len) != 0 {
                    path_len += 1;
                }
                let path: Vec<u16> =
                    std::slice::from_raw_parts(path_ptr, path_len + 1).to_vec();

                // Query attributes with desired_access = 0 so we never contend with other openers
                let h = CreateFileW(
                    path.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                );
                if h == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut attrs: HIDD_ATTRIBUTES = std::mem::zeroed();
                attrs.Size = std::mem::size_of::<HIDD_ATTRIBUTES>() as u32;
                let ok = HidD_GetAttributes(h, &mut attrs) != 0;
                CloseHandle(h);

                if ok && attrs.VendorID == SDP_VID && attrs.ProductID == SDP_PID {
                    found = Some(path);
                    break;
                }
            }

            SetupDiDestroyDeviceInfoList(dev_info);
            found
        }
    }

    pub struct HidSdp {
        handle: HANDLE,
        ev_read: HANDLE,
        ev_write: HANDLE,
        in_len: usize,
        out_len: usize,
    }

    impl Drop for HidSdp {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.ev_read);
                CloseHandle(self.ev_write);
                CloseHandle(self.handle);
            }
        }
    }

    impl HidSdp {
        pub fn open(path: &[u16]) -> Result<Self> {
            unsafe {
                let handle = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    let err = GetLastError();
                    bail!("Failed to open ToneX One SDP HID device (Win32 error {err})");
                }

                let mut ppd: isize = 0;
                if HidD_GetPreparsedData(handle, &mut ppd) == 0 {
                    CloseHandle(handle);
                    bail!("HidD_GetPreparsedData failed on SDP device");
                }
                let mut caps: HIDP_CAPS = std::mem::zeroed();
                let st = HidP_GetCaps(ppd, &mut caps);
                HidD_FreePreparsedData(ppd);
                if st != HIDP_STATUS_SUCCESS {
                    CloseHandle(handle);
                    bail!("HidP_GetCaps failed on SDP device (0x{st:08X})");
                }

                let ev_read = CreateEventW(null(), 1, 0, null());
                let ev_write = CreateEventW(null(), 1, 0, null());
                if ev_read.is_null() || ev_write.is_null() {
                    if !ev_read.is_null() {
                        CloseHandle(ev_read);
                    }
                    if !ev_write.is_null() {
                        CloseHandle(ev_write);
                    }
                    CloseHandle(handle);
                    bail!("CreateEventW failed");
                }

                Ok(Self {
                    handle,
                    ev_read,
                    ev_write,
                    in_len: (caps.InputReportByteLength as usize).max(65),
                    out_len: (caps.OutputReportByteLength as usize).max(1025),
                })
            }
        }

        fn write_report(&mut self, payload: &[u8]) -> Result<()> {
            let mut buf = vec![0u8; self.out_len];
            let n = payload.len().min(buf.len());
            buf[..n].copy_from_slice(&payload[..n]);

            unsafe {
                let mut ov: OVERLAPPED = std::mem::zeroed();
                ov.hEvent = self.ev_write;
                let mut written: u32 = 0;
                let ok = WriteFile(
                    self.handle,
                    buf.as_ptr(),
                    buf.len() as u32,
                    &mut written,
                    &mut ov,
                );
                if ok == 0 {
                    let err = GetLastError();
                    if err != ERROR_IO_PENDING {
                        bail!("SDP HID write failed (Win32 error {err})");
                    }
                    let wait = WaitForSingleObject(self.ev_write, 2000);
                    if wait != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &ov);
                        let _ = WaitForSingleObject(self.ev_write, 100);
                        let _ = GetOverlappedResult(self.handle, &ov, &mut written, 0);
                        bail!("SDP HID write timeout");
                    }
                    if GetOverlappedResult(self.handle, &ov, &mut written, 1) == 0 {
                        bail!("SDP HID write GetOverlappedResult failed ({})", GetLastError());
                    }
                }
            }
            Ok(())
        }

        fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
            let mut buf = vec![0u8; self.in_len];
            unsafe {
                let mut ov: OVERLAPPED = std::mem::zeroed();
                ov.hEvent = self.ev_read;
                let mut read_bytes: u32 = 0;
                let ok = ReadFile(
                    self.handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut read_bytes,
                    &mut ov,
                );
                if ok == 0 {
                    let err = GetLastError();
                    if err != ERROR_IO_PENDING {
                        bail!("SDP HID read failed (Win32 error {err})");
                    }
                    let wait = WaitForSingleObject(self.ev_read, timeout_ms);
                    if wait == WAIT_TIMEOUT {
                        CancelIoEx(self.handle, &ov);
                        let _ = WaitForSingleObject(self.ev_read, 100);
                        let _ = GetOverlappedResult(self.handle, &ov, &mut read_bytes, 0);
                        bail!("SDP HID read timeout");
                    }
                    if wait != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &ov);
                        let _ = WaitForSingleObject(self.ev_read, 100);
                        bail!("SDP HID wait failed ({wait})");
                    }
                    if GetOverlappedResult(self.handle, &ov, &mut read_bytes, 1) == 0 {
                        bail!("SDP HID read GetOverlappedResult failed ({})", GetLastError());
                    }
                }
                buf.truncate(read_bytes as usize);
            }
            Ok(buf)
        }

        fn send_cmd(&mut self, cmd16: [u8; 16]) -> Result<()> {
            let mut rep = [0u8; 17];
            rep[0] = 0x01;
            rep[1..17].copy_from_slice(&cmd16);
            self.write_report(&rep)
        }

        pub fn read_status(&mut self) -> Result<u32> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x05;
            cmd[1] = 0x05;
            self.send_cmd(cmd)?;
            let hab = self.read_report(2000)?;
            let _st = self.read_report(2000)?;
            if hab.len() < 5 {
                return Err(anyhow!("Short HAB response from SDP ({} bytes)", hab.len()));
            }
            Ok(u32::from_le_bytes([hab[1], hab[2], hab[3], hab[4]]))
        }

        pub fn write_file(
            &mut self,
            addr: u32,
            data: &[u8],
            on_sent: impl Fn(usize),
        ) -> Result<()> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x04;
            cmd[1] = 0x04;
            cmd[2..6].copy_from_slice(&addr.to_be_bytes());
            cmd[6] = 0; // format = 0
            cmd[7..11].copy_from_slice(&(data.len() as u32).to_be_bytes());
            self.send_cmd(cmd)?;

            let mut rep = [0u8; 1025];
            rep[0] = 0x02;
            let mut sent = 0usize;
            for chunk in data.chunks(1024) {
                rep[1..1 + chunk.len()].copy_from_slice(chunk);
                if chunk.len() < 1024 {
                    rep[1 + chunk.len()..].fill(0);
                }
                self.write_report(&rep)?;
                sent += chunk.len();
                if sent % (8 * 1024) == 0 || sent == data.len() {
                    on_sent(sent);
                }
            }
            let _hab = self.read_report(3000)?;
            let _st = self.read_report(3000)?;
            Ok(())
        }

        pub fn jump_and_run(&mut self, addr: u32) -> Result<()> {
            let mut cmd = [0u8; 16];
            cmd[0] = 0x0B;
            cmd[1] = 0x0B;
            cmd[2..6].copy_from_slice(&addr.to_be_bytes());
            self.send_cmd(cmd)?;
            // NXP SDP JUMP_ADDRESS immediately jumps to the IVT entry and disconnects USB HID
            // with no reply; never issue a post-jump ReadFile that can wedge on HID teardown.
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        }
    }
}
