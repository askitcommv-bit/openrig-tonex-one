//! Windows HID transport for the SDP loader: SetupDi enumeration, hid.dll caps, and
//! overlapped `WriteFile` / `ReadFile` with bounded waits (reports padded to the device's caps).

use super::HidReports;
use crate::sdp::{SDP_PID, SDP_VID};
use anyhow::{bail, Result};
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

fn find_sdp_device_path() -> Option<Vec<u16>> {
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
    fn open(path: &[u16]) -> Result<Self> {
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

}

impl HidReports for HidSdp {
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
}

/// Whether a ToneX One in SDP loader mode is plugged in.
pub fn is_present() -> bool {
    find_sdp_device_path().is_some()
}

/// `None` while no loader is plugged in; otherwise the result of opening it.
pub fn open() -> Option<Result<HidSdp>> {
    find_sdp_device_path().map(|path| HidSdp::open(&path))
}
