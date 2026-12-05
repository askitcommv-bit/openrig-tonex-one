//! macOS HID transport for the SDP loader over IOKit's `IOHIDDevice`.
//!
//! Matching is limited to VID 1FC9 / PID 0135, so no keyboard or mouse is ever touched (those
//! are what macOS guards behind Input Monitoring; a vendor-page HID device needs no prompt).
//! Output reports go out synchronously with `IOHIDDeviceSetReport` (report ID first, as on the
//! other platforms). Input reports arrive through a callback on the run loop of the thread that
//! opened the device; `read_report` runs that run loop until one arrives or the timeout passes.

#![allow(non_upper_case_globals, non_snake_case)]

use super::HidReports;
use crate::sdp::{SDP_PID, SDP_VID};
use anyhow::{anyhow, bail, Result};
use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::time::{Duration, Instant};

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFSetRef = *const c_void;
type CFRunLoopRef = *const c_void;
type CFIndex = isize;
type IOHIDManagerRef = *mut c_void;
type IOHIDDeviceRef = *mut c_void;
type IOReturn = i32;

const kCFNumberSInt32Type: CFIndex = 3;
const kCFStringEncodingUTF8: u32 = 0x0800_0100;
const kIOHIDOptionsTypeNone: u32 = 0;
const kIOHIDReportTypeOutput: u32 = 1;
const kCFRunLoopRunFinished: i32 = 1;
/// Room for the largest SDP input report (65 bytes) with margin.
const INPUT_BUFFER_BYTES: usize = 1088;

type IOHIDReportCallback = unsafe extern "C" fn(
    context: *mut c_void,
    result: IOReturn,
    sender: *mut c_void,
    report_type: u32,
    report_id: u32,
    report: *mut u8,
    report_length: CFIndex,
);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFRunLoopDefaultMode: CFStringRef;
    fn CFStringCreateWithCString(alloc: CFAllocatorRef, s: *const c_char, encoding: u32) -> CFStringRef;
    fn CFNumberCreate(alloc: CFAllocatorRef, number_type: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFSetGetCount(set: CFSetRef) -> CFIndex;
    fn CFSetGetValues(set: CFSetRef, values: *mut CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source_handled: u8) -> i32;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOHIDManagerCreate(alloc: CFAllocatorRef, options: u32) -> IOHIDManagerRef;
    fn IOHIDManagerSetDeviceMatching(manager: IOHIDManagerRef, matching: CFDictionaryRef);
    fn IOHIDManagerCopyDevices(manager: IOHIDManagerRef) -> CFSetRef;
    fn IOHIDDeviceOpen(device: IOHIDDeviceRef, options: u32) -> IOReturn;
    fn IOHIDDeviceClose(device: IOHIDDeviceRef, options: u32) -> IOReturn;
    fn IOHIDDeviceSetReport(
        device: IOHIDDeviceRef,
        report_type: u32,
        report_id: CFIndex,
        report: *const u8,
        report_length: CFIndex,
    ) -> IOReturn;
    fn IOHIDDeviceRegisterInputReportCallback(
        device: IOHIDDeviceRef,
        report: *mut u8,
        report_length: CFIndex,
        callback: Option<IOHIDReportCallback>,
        context: *mut c_void,
    );
    fn IOHIDDeviceScheduleWithRunLoop(device: IOHIDDeviceRef, run_loop: CFRunLoopRef, mode: CFStringRef);
    fn IOHIDDeviceUnscheduleFromRunLoop(device: IOHIDDeviceRef, run_loop: CFRunLoopRef, mode: CFStringRef);
}

/// Owns one Core Foundation reference.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we hold exactly one reference to this object.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_string(s: &str) -> Cf {
    let c = std::ffi::CString::new(s).expect("no NUL in key");
    // SAFETY: NUL-terminated UTF-8 input; result owned by `Cf`.
    Cf(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8) })
}

fn cf_i32(v: i32) -> Cf {
    // SAFETY: reads one i32 from `v`; result owned by `Cf`.
    Cf(unsafe { CFNumberCreate(std::ptr::null(), kCFNumberSInt32Type, (&v as *const i32).cast()) })
}

/// The first present HID device matching the SDP loader's VID/PID, retained for the caller.
fn find_device() -> Option<Cf> {
    // SAFETY: Core Foundation / IOKit calls on objects created and released here; the device
    // returned is retained before the set holding it is released.
    unsafe {
        let manager = Cf(IOHIDManagerCreate(std::ptr::null(), kIOHIDOptionsTypeNone) as CFTypeRef);
        if manager.0.is_null() {
            return None;
        }
        let (k_vid, k_pid) = (cf_string("VendorID"), cf_string("ProductID"));
        let (v_vid, v_pid) = (cf_i32(SDP_VID as i32), cf_i32(SDP_PID as i32));
        let keys = [k_vid.0, k_pid.0];
        let values = [v_vid.0, v_pid.0];
        let matching = Cf(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            2,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        ));
        IOHIDManagerSetDeviceMatching(manager.0 as IOHIDManagerRef, matching.0);
        let set = Cf(IOHIDManagerCopyDevices(manager.0 as IOHIDManagerRef));
        if set.0.is_null() || CFSetGetCount(set.0) < 1 {
            return None;
        }
        let mut devices = vec![std::ptr::null(); CFSetGetCount(set.0) as usize];
        CFSetGetValues(set.0, devices.as_mut_ptr());
        devices.first().filter(|d| !d.is_null()).map(|&d| Cf(CFRetain(d)))
    }
}

/// Whether a ToneX One in SDP loader mode is plugged in.
pub fn is_present() -> bool {
    find_device().is_some()
}

/// `None` while no loader is plugged in; otherwise the result of opening it.
pub fn open() -> Option<Result<HidSdp>> {
    find_device().map(HidSdp::open)
}

/// Input reports collected by the IOKit callback until `read_report` takes them.
struct Inbox {
    reports: VecDeque<Vec<u8>>,
    buffer: Vec<u8>,
}

unsafe extern "C" fn on_input_report(
    context: *mut c_void,
    result: IOReturn,
    _sender: *mut c_void,
    _report_type: u32,
    _report_id: u32,
    report: *mut u8,
    report_length: CFIndex,
) {
    if result != 0 || report.is_null() || report_length <= 0 {
        return;
    }
    let inbox = &mut *(context as *mut Inbox);
    inbox.reports.push_back(std::slice::from_raw_parts(report, report_length as usize).to_vec());
}

/// An opened SDP loader. Must stay on the thread that opened it (its run loop delivers input).
pub struct HidSdp {
    device: Cf,
    run_loop: CFRunLoopRef,
    /// Boxed so the callback's context pointer stays put.
    inbox: Box<Inbox>,
}

impl HidSdp {
    fn open(device: Cf) -> Result<Self> {
        let dev = device.0 as IOHIDDeviceRef;
        // SAFETY: `dev` is retained by `device`; the callback context and buffer live in the
        // boxed inbox, which outlives the registration (cleared in `Drop` before it is freed).
        unsafe {
            let status = IOHIDDeviceOpen(dev, kIOHIDOptionsTypeNone);
            if status != 0 {
                bail!("Failed to open the ToneX One SDP HID device (IOKit error 0x{:08X})", status as u32);
            }
            let mut inbox = Box::new(Inbox { reports: VecDeque::new(), buffer: vec![0u8; INPUT_BUFFER_BYTES] });
            let run_loop = CFRunLoopGetCurrent();
            let ctx = (&mut *inbox as *mut Inbox).cast::<c_void>();
            let buf = inbox.buffer.as_mut_ptr();
            IOHIDDeviceRegisterInputReportCallback(dev, buf, INPUT_BUFFER_BYTES as CFIndex, Some(on_input_report), ctx);
            IOHIDDeviceScheduleWithRunLoop(dev, run_loop, kCFRunLoopDefaultMode);
            Ok(Self { device, run_loop, inbox })
        }
    }

    fn dev(&self) -> IOHIDDeviceRef {
        self.device.0 as IOHIDDeviceRef
    }
}

impl Drop for HidSdp {
    fn drop(&mut self) {
        // SAFETY: undoes `open` in reverse order on the same thread.
        unsafe {
            IOHIDDeviceRegisterInputReportCallback(
                self.dev(),
                self.inbox.buffer.as_mut_ptr(),
                INPUT_BUFFER_BYTES as CFIndex,
                None,
                std::ptr::null_mut(),
            );
            IOHIDDeviceUnscheduleFromRunLoop(self.dev(), self.run_loop, kCFRunLoopDefaultMode);
            IOHIDDeviceClose(self.dev(), kIOHIDOptionsTypeNone);
        }
    }
}

impl HidReports for HidSdp {
    fn write_report(&mut self, payload: &[u8]) -> Result<()> {
        let Some(&report_id) = payload.first() else { bail!("empty SDP report") };
        // SAFETY: `payload` is valid for its length; the call copies it synchronously.
        let status = unsafe {
            IOHIDDeviceSetReport(
                self.dev(),
                kIOHIDReportTypeOutput,
                report_id as CFIndex,
                payload.as_ptr(),
                payload.len() as CFIndex,
            )
        };
        if status != 0 {
            bail!("SDP HID write failed (IOKit error 0x{:08X})", status as u32);
        }
        Ok(())
    }

    fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        loop {
            if let Some(r) = self.inbox.reports.pop_front() {
                return Ok(r);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(anyhow!("SDP HID read timeout"));
            }
            // SAFETY: runs this thread's run loop, where the device's input source is scheduled.
            let why = unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, left.as_secs_f64(), 1) };
            if why == kCFRunLoopRunFinished {
                // No source on this run loop (device gone): don't spin.
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}
