//! Minimal hand-written bindings to the stable C APIs this backend needs: the Core Audio HAL
//! (`AudioHardware.h`), Core Foundation strings, libdispatch semaphores, and Mach thread policy.
//! Declared here rather than pulled from a bindings crate so the backend builds with no C
//! toolchain or bindgen and can be type-checked from any host.

#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::c_void;

pub type OSStatus = i32;
pub type AudioObjectID = u32;
pub type Boolean = u8;

/// Four-character code, as Core Audio spells its selectors.
pub const fn fourcc(s: &[u8; 4]) -> u32 {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | (s[3] as u32)
}

pub const kAudioObjectSystemObject: AudioObjectID = 1;
pub const kAudioObjectUnknown: AudioObjectID = 0;

pub const kAudioObjectPropertyScopeGlobal: u32 = fourcc(b"glob");
pub const kAudioObjectPropertyScopeInput: u32 = fourcc(b"inpt");
pub const kAudioObjectPropertyScopeOutput: u32 = fourcc(b"outp");
pub const kAudioObjectPropertyElementMain: u32 = 0;

pub const kAudioObjectPropertyName: u32 = fourcc(b"lnam");
pub const kAudioHardwarePropertyDevices: u32 = fourcc(b"dev#");
pub const kAudioHardwarePropertyDefaultInputDevice: u32 = fourcc(b"dIn ");
pub const kAudioHardwarePropertyDefaultOutputDevice: u32 = fourcc(b"dOut");

pub const kAudioDevicePropertyDeviceUID: u32 = fourcc(b"uid ");
pub const kAudioDevicePropertyStreamConfiguration: u32 = fourcc(b"slay");
pub const kAudioDevicePropertyStreams: u32 = fourcc(b"stm#");
pub const kAudioDevicePropertyNominalSampleRate: u32 = fourcc(b"nsrt");
pub const kAudioDevicePropertyBufferFrameSize: u32 = fourcc(b"fsiz");
pub const kAudioDevicePropertyBufferFrameSizeRange: u32 = fourcc(b"fsz#");
pub const kAudioDevicePropertyDeviceIsAlive: u32 = fourcc(b"livn");
pub const kAudioDevicePropertyTransportType: u32 = fourcc(b"tran");
pub const kAudioDevicePropertyVolumeScalar: u32 = fourcc(b"volm");
pub const kAudioDevicePropertyVolumeDecibels: u32 = fourcc(b"vold");
pub const kAudioDevicePropertyMute: u32 = fourcc(b"mute");
pub const kAudioStreamPropertyVirtualFormat: u32 = fourcc(b"sfmt");
pub const kAudioDevicePropertyIOProcStreamUsage: u32 = fourcc(b"suse");
pub const kAudioDevicePropertyIOStoppedAbnormally: u32 = fourcc(b"stpd");
pub const kAudioDevicePropertyHogMode: u32 = fourcc(b"oink");
pub const kAudioDevicePropertyIOThreadOSWorkgroup: u32 = fourcc(b"oswg");

pub const kAudioDeviceTransportTypeBluetooth: u32 = fourcc(b"blue");
pub const kAudioDeviceTransportTypeBluetoothLE: u32 = fourcc(b"blea");

pub const kAudioFormatLinearPCM: u32 = fourcc(b"lpcm");
pub const kAudioFormatFlagIsFloat: u32 = 1 << 0;
pub const kAudioFormatFlagIsNonInterleaved: u32 = 1 << 5;

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AudioObjectPropertyAddress {
    pub mSelector: u32,
    pub mScope: u32,
    pub mElement: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AudioBuffer {
    pub mNumberChannels: u32,
    pub mDataByteSize: u32,
    pub mData: *mut c_void,
}

/// Variable-length in C: `mBuffers` really holds `mNumberBuffers` entries.
#[repr(C)]
pub struct AudioBufferList {
    pub mNumberBuffers: u32,
    pub mBuffers: [AudioBuffer; 1],
}

impl AudioBufferList {
    /// # Safety
    /// `list` must point at a valid `AudioBufferList` with `mNumberBuffers` trailing entries.
    pub unsafe fn buffers<'a>(list: *const AudioBufferList) -> &'a [AudioBuffer] {
        if list.is_null() {
            return &[];
        }
        let n = (*list).mNumberBuffers as usize;
        std::slice::from_raw_parts((*list).mBuffers.as_ptr(), n)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioValueRange {
    pub mMinimum: f64,
    pub mMaximum: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioStreamBasicDescription {
    pub mSampleRate: f64,
    pub mFormatID: u32,
    pub mFormatFlags: u32,
    pub mBytesPerPacket: u32,
    pub mFramesPerPacket: u32,
    pub mBytesPerFrame: u32,
    pub mChannelsPerFrame: u32,
    pub mBitsPerChannel: u32,
    pub mReserved: u32,
}

/// Opaque here: only ever passed through.
#[repr(C)]
pub struct AudioTimeStamp {
    _private: [u8; 0],
}

pub type AudioDeviceIOProc = unsafe extern "C" fn(
    device: AudioObjectID,
    now: *const AudioTimeStamp,
    input_data: *const AudioBufferList,
    input_time: *const AudioTimeStamp,
    output_data: *mut AudioBufferList,
    output_time: *const AudioTimeStamp,
    client_data: *mut c_void,
) -> OSStatus;

/// `AudioDeviceIOProcID` is a nullable function pointer in C.
pub type AudioDeviceIOProcID = Option<AudioDeviceIOProc>;

pub type AudioObjectPropertyListenerProc = unsafe extern "C" fn(
    object: AudioObjectID,
    number_addresses: u32,
    addresses: *const AudioObjectPropertyAddress,
    client_data: *mut c_void,
) -> OSStatus;

pub type CFStringRef = *const c_void;
pub type CFIndex = isize;

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    pub fn AudioObjectHasProperty(id: AudioObjectID, address: *const AudioObjectPropertyAddress) -> Boolean;
    pub fn AudioObjectIsPropertySettable(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        out_is_settable: *mut Boolean,
    ) -> OSStatus;
    pub fn AudioObjectGetPropertyDataSize(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        out_size: *mut u32,
    ) -> OSStatus;
    pub fn AudioObjectGetPropertyData(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        io_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
    pub fn AudioObjectSetPropertyData(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> OSStatus;
    pub fn AudioObjectAddPropertyListener(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        listener: AudioObjectPropertyListenerProc,
        client_data: *mut c_void,
    ) -> OSStatus;
    pub fn AudioObjectRemovePropertyListener(
        id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        listener: AudioObjectPropertyListenerProc,
        client_data: *mut c_void,
    ) -> OSStatus;
    pub fn AudioDeviceCreateIOProcID(
        device: AudioObjectID,
        proc_: AudioDeviceIOProc,
        client_data: *mut c_void,
        out_id: *mut AudioDeviceIOProcID,
    ) -> OSStatus;
    pub fn AudioDeviceDestroyIOProcID(device: AudioObjectID, id: AudioDeviceIOProcID) -> OSStatus;
    pub fn AudioDeviceStart(device: AudioObjectID, id: AudioDeviceIOProcID) -> OSStatus;
    pub fn AudioDeviceStop(device: AudioObjectID, id: AudioDeviceIOProcID) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    pub fn CFStringGetCString(s: CFStringRef, buffer: *mut u8, buffer_size: CFIndex, encoding: u32) -> Boolean;
    pub fn CFRelease(cf: *const c_void);
}

// libdispatch and Mach live in libSystem, which every macOS binary links.
pub type DispatchSemaphore = *mut c_void;
pub const DISPATCH_TIME_NOW: u64 = 0;

extern "C" {
    pub fn dispatch_semaphore_create(value: isize) -> DispatchSemaphore;
    pub fn dispatch_semaphore_signal(sema: DispatchSemaphore) -> isize;
    pub fn dispatch_semaphore_wait(sema: DispatchSemaphore, timeout: u64) -> isize;
    pub fn dispatch_time(when: u64, delta_ns: i64) -> u64;
    pub fn dispatch_release(object: *mut c_void);
}

pub const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
pub const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;

#[repr(C)]
pub struct ThreadTimeConstraintPolicy {
    pub period: u32,
    pub computation: u32,
    pub constraint: u32,
    pub preemptible: i32,
}

#[repr(C)]
#[derive(Default)]
pub struct MachTimebaseInfo {
    pub numer: u32,
    pub denom: u32,
}

extern "C" {
    pub static mach_task_self_: u32;
    pub fn mach_thread_self() -> u32;
    pub fn mach_port_deallocate(task: u32, name: u32) -> i32;
    pub fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    pub fn thread_policy_set(thread: u32, flavor: u32, policy_info: *const i32, count: u32) -> i32;
}

// os_workgroup (macOS 11+): lets a worker thread share the audio device's real-time deadline.
pub type OsWorkgroup = *mut c_void;

/// `os_workgroup_join_token_s`: a 4-byte signature plus 36 opaque bytes.
#[repr(C)]
pub struct OsWorkgroupJoinToken {
    pub sig: u32,
    pub opaque: [u8; 36],
}

extern "C" {
    pub fn os_workgroup_join(wg: OsWorkgroup, token: *mut OsWorkgroupJoinToken) -> i32;
    pub fn os_workgroup_leave(wg: OsWorkgroup, token: *mut OsWorkgroupJoinToken);
    pub fn os_release(object: *mut c_void);
}
