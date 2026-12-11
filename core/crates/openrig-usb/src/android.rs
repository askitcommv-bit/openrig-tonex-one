//! Android's USB host API (`android.hardware.usb`) through JNI and the small Java helper
//! `fun.askit.openrig.usb.OpenRigUsb` (`android/java/` next to this crate), which the app's APK
//! must carry (compile it with the app's other Java and dex it in).
//!
//! - Devices are keyed by `UsbDevice.getDeviceName()` (`/dev/bus/usb/BBB/DDD`).
//! - The permission prompt is Android's own dialog (`UsbManager.requestPermission`); the answer
//!   is read back with `hasPermission`, so no broadcast receiver is registered.
//! - An app whose manifest has a `USB_DEVICE_ATTACHED` intent filter with a device filter for the
//!   device gets Android's "Open <app> when this device is connected?" dialog on plug-in instead;
//!   ticking "always" there grants permission for every later plug-in of that device.
//!
//! Needs the app's `Context`, which `ndk-context` holds once the activity has started
//! (android-activity sets it up). Every call can block (transfers up to their timeout): call from
//! a worker thread, never the UI thread.

use crate::{parse_interface_line, ControlData, DeviceInfo, Interface, Result, TransferData, UsbError};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::{JNIEnv, JavaVM};
use std::sync::OnceLock;
use std::time::Instant;

/// The Java helper's class name, as `ClassLoader.loadClass` takes it.
pub const JAVA_CLASS: &str = "fun.askit.openrig.usb.OpenRigUsb";

struct Java {
    vm: JavaVM,
    /// `OpenRigUsb`, loaded through the app's class loader (a native thread's `FindClass` only
    /// sees system classes).
    class: GlobalRef,
    /// The app `Context`.
    context: GlobalRef,
}

static JAVA: OnceLock<std::result::Result<Java, String>> = OnceLock::new();

fn java() -> Result<&'static Java> {
    JAVA.get_or_init(init_java).as_ref().map_err(|e| UsbError::Io(e.clone()))
}

/// Turns a JNI error into a message, clearing a pending Java exception (logged by the VM first).
fn jerr(env: &mut JNIEnv, e: jni::errors::Error) -> UsbError {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    UsbError::Io(e.to_string())
}

fn init_java() -> std::result::Result<Java, String> {
    let ctx = ndk_context::android_context();
    // SAFETY: ndk-context holds the process's JavaVM and the activity Context, both valid for the
    // life of the process once android-activity has started.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let (class, context) = {
        let mut env = vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
        let context = unsafe { JObject::from_raw(ctx.context().cast()) };
        let r = (|| {
            let loader = env.call_method(&context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
            let name = env.new_string(JAVA_CLASS)?;
            let class = env
                .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?
                .l()?;
            Ok::<_, jni::errors::Error>((env.new_global_ref(&class)?, env.new_global_ref(&context)?))
        })();
        r.map_err(|e| format!("Android USB helper {JAVA_CLASS}: {}", jerr(&mut env, e)))?
    };
    Ok(Java { vm, class, context })
}

/// The calling thread's JNI env. Attached permanently: worker threads make hundreds of calls
/// (one per transfer), and attaching once is cheaper than attaching per call.
fn env(j: &'static Java) -> Result<JNIEnv<'static>> {
    j.vm.attach_current_thread_permanently().map_err(|e| UsbError::Io(e.to_string()))
}

/// The app's activity, when the app handed it over: the permission prompt is started from it
/// (any context works on stock Android; some vendor builds treat an activity's request better).
static ACTIVITY: OnceLock<GlobalRef> = OnceLock::new();

/// Hands the app's `Activity` to the USB layer, once at start (android-activity:
/// `AndroidApp::activity_as_ptr()`). Optional: without it the prompt starts from the app context.
///
/// # Safety
/// `activity` must be a valid JNI reference to the app's `android.app.Activity`, alive while
/// this call runs.
pub unsafe fn set_activity(activity: *mut std::ffi::c_void) -> Result<()> {
    let j = java()?;
    let mut env = env(j)?;
    let obj = JObject::from_raw(activity.cast());
    let global = env.new_global_ref(&obj).map_err(|e| jerr(&mut env, e))?;
    let _ = ACTIVITY.set(global);
    Ok(())
}

/// Whether the Java helper is reachable (the class is in the APK and loads). The reason when it
/// isn't.
pub fn check() -> Result<()> {
    java().map(|_| ())
}

fn lines(env: &mut JNIEnv, v: jni::objects::JValueOwned) -> std::result::Result<Vec<String>, jni::errors::Error> {
    let arr = JObjectArray::from(v.l()?);
    if arr.is_null() {
        return Ok(Vec::new());
    }
    let n = env.get_array_length(&arr)?;
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let s = JString::from(env.get_object_array_element(&arr, i)?);
        out.push(env.get_string(&s)?.into());
    }
    Ok(out)
}

pub(crate) fn devices() -> Result<Vec<DeviceInfo>> {
    let j = java()?;
    let mut env = env(j)?;
    let r = env.with_local_frame(64, |env| {
        let v = env.call_static_method(
            <&JClass>::from(j.class.as_obj()),
            "devices",
            "(Landroid/content/Context;)[Ljava/lang/String;",
            &[JValue::Object(j.context.as_obj())],
        )?;
        lines(env, v)
    });
    let lines = r.map_err(|e| jerr(&mut env, e))?;
    Ok(lines.iter().filter_map(|l| parse_device_line(l)).collect())
}

/// `key\tvid\tpid\tmanufacturer\tproduct`.
fn parse_device_line(line: &str) -> Option<DeviceInfo> {
    let mut f = line.split('\t');
    let key = f.next()?.to_string();
    let vendor_id = f.next()?.parse::<u16>().ok()?;
    let product_id = f.next()?.parse::<u16>().ok()?;
    Some(DeviceInfo {
        key,
        vendor_id,
        product_id,
        manufacturer: f.next().unwrap_or("").to_string(),
        product: f.next().unwrap_or("").to_string(),
    })
}

/// Calls static `OpenRigUsb.<name>(Context, String)` returning a boolean.
fn static_bool(name: &str, context: &JObject, key: &str) -> Result<bool> {
    let j = java()?;
    let mut env = env(j)?;
    let r = env.with_local_frame(8, |env| {
        let k = env.new_string(key)?;
        env.call_static_method(
            <&JClass>::from(j.class.as_obj()),
            name,
            "(Landroid/content/Context;Ljava/lang/String;)Z",
            &[JValue::Object(context), JValue::Object(&k)],
        )?
        .z()
    });
    r.map_err(|e| jerr(&mut env, e))
}

pub(crate) fn has_permission(key: &str) -> bool {
    let Ok(j) = java() else { return false };
    static_bool("hasPermission", j.context.as_obj(), key).unwrap_or(false)
}

pub(crate) fn request_permission(key: &str) -> Result<()> {
    let j = java()?;
    let context = ACTIVITY.get().map(|a| a.as_obj()).unwrap_or(j.context.as_obj());
    if static_bool("requestPermission", context, key)? {
        Ok(())
    } else {
        Err(UsbError::NotFound)
    }
}

pub(crate) fn open(key: &str) -> Result<Connection> {
    let j = java()?;
    let mut env = env(j)?;
    let r = env.with_local_frame(8, |env| {
        let k = env.new_string(key)?;
        let obj = env
            .call_static_method(
                <&JClass>::from(j.class.as_obj()),
                "open",
                "(Landroid/content/Context;Ljava/lang/String;)Lfun/askit/openrig/usb/OpenRigUsb;",
                &[JValue::Object(j.context.as_obj()), JValue::Object(&k)],
            )?
            .l()?;
        if obj.is_null() {
            return Ok(None);
        }
        Ok(Some(env.new_global_ref(&obj)?))
    });
    match r.map_err(|e| jerr(&mut env, e))? {
        Some(obj) => Ok(Connection { obj, open: true }),
        None if !has_permission(key) => Err(UsbError::NoPermission),
        None => Err(UsbError::NotFound),
    }
}

/// An open `UsbDeviceConnection` (the Java `OpenRigUsb` object holding it).
pub(crate) struct Connection {
    obj: GlobalRef,
    open: bool,
}

impl Connection {
    fn call<T>(
        &self,
        frame: i32,
        f: impl FnOnce(&mut JNIEnv, &JObject) -> std::result::Result<T, jni::errors::Error>,
    ) -> Result<T> {
        let j = java()?;
        let mut env = env(j)?;
        let r = env.with_local_frame(frame, |env| f(env, self.obj.as_obj()));
        r.map_err(|e| jerr(&mut env, e))
    }

    pub fn interfaces(&self) -> Result<Vec<Interface>> {
        let lines = self.call(32, |env, obj| {
            let v = env.call_method(obj, "interfaces", "()[Ljava/lang/String;", &[])?;
            lines(env, v)
        })?;
        Ok(lines.iter().filter_map(|l| parse_interface_line(l)).collect())
    }

    pub fn raw_descriptors(&self) -> Result<Vec<u8>> {
        self.call(4, |env, obj| {
            let arr = JByteArray::from(env.call_method(obj, "rawDescriptors", "()[B", &[])?.l()?);
            if arr.is_null() {
                return Ok(Vec::new());
            }
            env.convert_byte_array(&arr)
        })
    }

    pub fn claim(&mut self, number: u8, force: bool) -> Result<()> {
        let ok = self.call(4, |env, obj| {
            env.call_method(obj, "claim", "(IZ)Z", &[JValue::Int(number as i32), JValue::Bool(force.into())])?.z()
        })?;
        if ok {
            Ok(())
        } else {
            Err(UsbError::Io(format!("Android refused to claim interface {number} (in use by another app?)")))
        }
    }

    pub fn release(&mut self, number: u8) {
        let _ = self.call(4, |env, obj| env.call_method(obj, "release", "(I)Z", &[JValue::Int(number as i32)]).map(|_| ()));
    }

    pub fn control(&mut self, request_type: u8, request: u8, value: u16, index: u16, data: ControlData, timeout_ms: u32) -> Result<usize> {
        let started = Instant::now();
        let (len, out) = match &data {
            ControlData::In(buf) => (buf.len(), None),
            ControlData::Out(d) => (d.len(), Some(*d)),
        };
        let (n, back) = self.call(4, |env, obj| {
            let arr = env.new_byte_array(len as i32)?;
            if let Some(d) = out {
                // SAFETY: u8 and i8 have the same size and layout.
                let s: &[i8] = unsafe { std::slice::from_raw_parts(d.as_ptr().cast(), d.len()) };
                env.set_byte_array_region(&arr, 0, s)?;
            }
            let n = env
                .call_method(
                    obj,
                    "control",
                    "(IIII[BII)I",
                    &[
                        JValue::Int(request_type as i32),
                        JValue::Int(request as i32),
                        JValue::Int(value as i32),
                        JValue::Int(index as i32),
                        JValue::Object(&arr),
                        JValue::Int(len as i32),
                        JValue::Int(timeout_ms as i32),
                    ],
                )?
                .i()?;
            let back = if out.is_none() && n > 0 { Some(env.convert_byte_array(&arr)?) } else { None };
            Ok((n, back))
        })?;
        finish(n, back, data_in(data), started, timeout_ms, "control transfer")
    }

    pub fn transfer(&mut self, endpoint: u8, data: TransferData, timeout_ms: u32) -> Result<usize> {
        let started = Instant::now();
        let (len, out) = match &data {
            TransferData::In(buf) => (buf.len(), None),
            TransferData::Out(d) => (d.len(), Some(*d)),
        };
        let (n, back) = self.call(4, |env, obj| {
            let arr = env.new_byte_array(len as i32)?;
            if let Some(d) = out {
                // SAFETY: u8 and i8 have the same size and layout.
                let s: &[i8] = unsafe { std::slice::from_raw_parts(d.as_ptr().cast(), d.len()) };
                env.set_byte_array_region(&arr, 0, s)?;
            }
            let n = env
                .call_method(
                    obj,
                    "transfer",
                    "(I[BII)I",
                    &[JValue::Int(endpoint as i32), JValue::Object(&arr), JValue::Int(len as i32), JValue::Int(timeout_ms as i32)],
                )?
                .i()?;
            let back = if out.is_none() && n > 0 { Some(env.convert_byte_array(&arr)?) } else { None };
            Ok((n, back))
        })?;
        let buf = match data {
            TransferData::In(b) => Some(b),
            TransferData::Out(_) => None,
        };
        finish(n, back, buf, started, timeout_ms, &format!("transfer on endpoint 0x{endpoint:02X}"))
    }

    pub fn close(&mut self) {
        if std::mem::take(&mut self.open) {
            let _ = self.call(2, |env, obj| env.call_method(obj, "close", "()V", &[]).map(|_| ()));
        }
    }
}

fn data_in(d: ControlData<'_>) -> Option<&mut [u8]> {
    match d {
        ControlData::In(b) => Some(b),
        ControlData::Out(_) => None,
    }
}

/// Android returns -1 for both a timeout and an error: a call that used up its timeout is taken
/// for a timeout.
fn finish(n: i32, back: Option<Vec<u8>>, buf: Option<&mut [u8]>, started: Instant, timeout_ms: u32, what: &str) -> Result<usize> {
    if n < 0 {
        let waited = started.elapsed().as_millis() as u64;
        return Err(if timeout_ms > 0 && waited + 20 >= timeout_ms as u64 {
            UsbError::Timeout
        } else {
            UsbError::Io(format!("{what} failed after {waited} ms (device gone or stalled)"))
        });
    }
    if let (Some(buf), Some(back)) = (buf, back) {
        let k = (n as usize).min(buf.len()).min(back.len());
        buf[..k].copy_from_slice(&back[..k]);
    }
    Ok(n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_lines() {
        let d = parse_device_line("/dev/bus/usb/001/004\t8137\t309\tNXP\tSE Blank RT Family").unwrap();
        assert_eq!((d.vendor_id, d.product_id), (0x1FC9, 0x0135));
        assert_eq!(d.product, "SE Blank RT Family");
        assert!(parse_device_line("/dev/x\tnope").is_none());
    }
}
