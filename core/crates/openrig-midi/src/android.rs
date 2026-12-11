//! Android's MIDI API (`android.media.midi`) as an OpenRig port [`Backend`].
//!
//! midir has no Android backend. This one reaches Android's MIDI service through JNI and the small
//! Java helper `fun.askit.openrig.midi.OpenRigMidi` (`android/java/` next to this crate), which the
//! app's APK must carry (compile it with the app's other Java and dex it in). USB MIDI class
//! devices appear there on their own: no USB permission prompt, no driver.
//!
//! - Ports are keyed `"<device id>:<port number>"` and named after the device (plus the port name
//!   when it has several), so a name match like `"ToneX One"` works as it does with midir.
//! - Incoming bytes arrive in whatever pieces Android delivers; a [`MidiFramer`] per port turns
//!   them back into whole messages before the [`InputSink`] sees them.
//! - Every call can block (opening waits for the system, up to 4 s): call it from a worker
//!   thread, never the UI thread, like every other backend.
//!
//! Needs the app's `Context`, which `ndk-context` holds once the activity has started
//! (android-activity sets it up).
//!
//! Bluetooth LE MIDI controllers: [`bluetooth`] scans for and connects them (Java helper
//! `OpenRigBluetooth`); a connected one is then on Android's MIDI list and its ports open here
//! like a USB device's. The app needs the `BLUETOOTH_SCAN` / `BLUETOOTH_CONNECT` permissions
//! (`ACCESS_FINE_LOCATION` before Android 12) in its manifest. Apps normally use the
//! cross-platform [`crate::bluetooth::Bluetooth`] instead, which runs on top of this.

use crate::backend::{Backend, InputConnection, InputSink, OutputPort};
use crate::framer::MidiFramer;
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jint, jlong};
use jni::{JNIEnv, JavaVM, NativeMethod};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// The Java helper's class name, as `ClassLoader.loadClass` takes it.
pub const JAVA_CLASS: &str = "fun.askit.openrig.midi.OpenRigMidi";
/// The Bluetooth helper's class name.
pub const JAVA_BLUETOOTH_CLASS: &str = "fun.askit.openrig.midi.OpenRigBluetooth";

struct Java {
    vm: JavaVM,
    /// `OpenRigMidi`, loaded through the app's class loader (a native thread's `FindClass` only
    /// sees system classes).
    class: GlobalRef,
    /// `OpenRigBluetooth`, same loader.
    bluetooth: GlobalRef,
    /// The app `Context`.
    context: GlobalRef,
}

static JAVA: OnceLock<Result<Java, String>> = OnceLock::new();

fn java() -> Result<&'static Java, String> {
    JAVA.get_or_init(init_java).as_ref().map_err(Clone::clone)
}

/// Turns a JNI error into a message, clearing a pending Java exception (logged by the VM first).
fn jerr(env: &mut JNIEnv, e: jni::errors::Error) -> String {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    e.to_string()
}

fn init_java() -> Result<Java, String> {
    let ctx = ndk_context::android_context();
    // SAFETY: ndk-context holds the process's JavaVM and the activity Context, both valid for the
    // life of the process once android-activity has started.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let (class, bluetooth, context) = {
        let mut env = vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
        let context = unsafe { JObject::from_raw(ctx.context().cast()) };
        let r = (|| {
            let loader = env.call_method(&context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
            let mut load = |name: &str| -> Result<JClass, jni::errors::Error> {
                let name = env.new_string(name)?;
                let class = env
                    .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?
                    .l()?;
                Ok(JClass::from(class))
            };
            let class = load(JAVA_CLASS)?;
            let bluetooth = load(JAVA_BLUETOOTH_CLASS)?;
            env.register_native_methods(
                &class,
                &[NativeMethod { name: "nativeBytes".into(), sig: "(J[BII)V".into(), fn_ptr: native_bytes as *mut std::ffi::c_void }],
            )?;
            Ok::<_, jni::errors::Error>((env.new_global_ref(&class)?, env.new_global_ref(&bluetooth)?, env.new_global_ref(&context)?))
        })();
        r.map_err(|e| format!("Android MIDI helper {JAVA_CLASS}: {}", jerr(&mut env, e)))?
    };
    Ok(Java { vm, class, bluetooth, context })
}

/// One open receive port's way to the app: the framer and the app's sink.
struct Receiver {
    framer: MidiFramer,
    sink: InputSink,
}

/// Receive ports by the id their Java side was given. A late delivery after a close finds nothing
/// here and is dropped: no pointer ever crosses into Java.
fn receivers() -> &'static Mutex<HashMap<i64, Arc<Mutex<Receiver>>>> {
    static R: OnceLock<Mutex<HashMap<i64, Arc<Mutex<Receiver>>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

static NEXT_ID: AtomicI64 = AtomicI64::new(1);

/// `OpenRigMidi.nativeBytes`: bytes from a receive port, on a system binder thread.
extern "system" fn native_bytes<'l>(env: JNIEnv<'l>, _class: JClass<'l>, sink: jlong, data: JByteArray<'l>, offset: jint, count: jint) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(rx) = receivers().lock().ok().and_then(|m| m.get(&sink).cloned()) else { return };
        let mut buf = vec![0i8; count.max(0) as usize];
        if env.get_byte_array_region(&data, offset, &mut buf).is_err() {
            return;
        }
        // SAFETY: i8 and u8 have the same size and layout.
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), buf.len()) };
        if let Ok(mut guard) = rx.lock() {
            let Receiver { framer, sink } = &mut *guard;
            framer.push(bytes, |m| sink(m));
        };
    }));
}

/// Splits a port key into `(device id, port number)`.
fn parse_key(key: &str) -> Result<(i32, i32), String> {
    let (d, p) = key.split_once(':').ok_or_else(|| format!("not an Android MIDI port key: {key}"))?;
    Ok((d.parse().map_err(|_| format!("bad device id in {key}"))?, p.parse().map_err(|_| format!("bad port in {key}"))?))
}

/// `(key, name)` of every port of one direction.
fn list(receive: bool) -> Result<Vec<(String, String)>, String> {
    let j = java()?;
    let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    env.with_local_frame(32, |env| {
        let arr = env
                .call_static_method(
                    <&JClass>::from(j.class.as_obj()),
                    "ports",
                    "(Landroid/content/Context;Z)[Ljava/lang/String;",
                    &[JValue::Object(j.context.as_obj()), JValue::Bool(receive as u8)],
                )?
            .l()?;
        let arr = JObjectArray::from(arr);
        let n = env.get_array_length(&arr)?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let s = JString::from(env.get_object_array_element(&arr, i)?);
            let line: String = env.get_string(&s)?.into();
            env.delete_local_ref(s)?;
            if let Some((key, name)) = line.split_once('\t') {
                out.push((key.to_string(), name.to_string()));
            }
        }
        Ok::<_, jni::errors::Error>(out)
    })
    .map_err(|e| jerr(&mut env, e))
}

/// An open port: the Java `OpenRigMidi` object. Closing it (on drop) stops deliveries.
struct AndroidPort {
    obj: GlobalRef,
    /// Its receiver's id, for a receive port.
    receiver: Option<i64>,
}

impl OutputPort for AndroidPort {
    fn send(&mut self, bytes: &[u8]) -> bool {
        let Ok(j) = java() else { return false };
        let Ok(mut env) = j.vm.attach_current_thread_permanently() else { return false };
        // A local frame per message: the TX thread stays attached and sends thousands of them.
        env.with_local_frame(4, |env| {
            let arr = env.byte_array_from_slice(bytes)?;
            env.call_method(self.obj.as_obj(), "send", "([B)Z", &[JValue::Object(&arr)])?.z()
        })
        .unwrap_or_else(|e| {
            jerr(&mut env, e);
            false
        })
    }
}

impl Drop for AndroidPort {
    fn drop(&mut self) {
        if let Some(id) = self.receiver.take() {
            if let Ok(mut m) = receivers().lock() {
                m.remove(&id);
            }
        }
        let Ok(j) = java() else { return };
        let Ok(mut env) = j.vm.attach_current_thread_permanently() else { return };
        if let Err(e) = env.call_method(self.obj.as_obj(), "close", "()V", &[]) {
            jerr(&mut env, e);
        }
    }
}

/// Android's MIDI API. See the [module docs](self).
pub struct AndroidMidi {
    _client: String,
}

impl AndroidMidi {
    /// `client` is kept for symmetry with midir (Android shows no client names).
    pub fn new(client: &str) -> Self {
        AndroidMidi { _client: client.to_string() }
    }

    /// Opens port `key` through the Java helper's `method`, `receiver` for a receive port.
    fn open(&self, key: &str, method: &str, receiver: Option<i64>) -> Result<AndroidPort, String> {
        let (dev, port) = parse_key(key)?;
        let j = java()?;
        let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
        let ctx = JValue::Object(j.context.as_obj());
        let class = <&JClass>::from(j.class.as_obj());
        let r = env.with_local_frame(8, |env| {
            let obj = match receiver {
                Some(id) => env.call_static_method(
                    class,
                    method,
                    "(Landroid/content/Context;IIJ)Lfun/askit/openrig/midi/OpenRigMidi;",
                    &[ctx, JValue::Int(dev), JValue::Int(port), JValue::Long(id)],
                ),
                None => env.call_static_method(
                    class,
                    method,
                    "(Landroid/content/Context;II)Lfun/askit/openrig/midi/OpenRigMidi;",
                    &[ctx, JValue::Int(dev), JValue::Int(port)],
                ),
            }?
            .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            Ok(Some(env.new_global_ref(&obj)?))
        });
        match r {
            Ok(Some(obj)) => Ok(AndroidPort { obj, receiver }),
            Ok(None) => Err("Android could not open the port (gone, or open in another app)".to_string()),
            Err(e) => Err(jerr(&mut env, e)),
        }
    }
}

impl Backend for AndroidMidi {
    fn inputs(&mut self) -> Vec<(String, String)> {
        list(true).unwrap_or_default()
    }

    fn outputs(&mut self) -> Vec<(String, String)> {
        list(false).unwrap_or_default()
    }

    fn open_input(&mut self, key: &str, sink: InputSink) -> Result<InputConnection, String> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        receivers()
            .lock()
            .map_err(|_| "receiver table poisoned".to_string())?
            .insert(id, Arc::new(Mutex::new(Receiver { framer: MidiFramer::new(), sink })));
        match self.open(key, "openReceive", Some(id)) {
            Ok(port) => Ok(Box::new(port)),
            Err(e) => {
                if let Ok(mut m) = receivers().lock() {
                    m.remove(&id);
                }
                Err(e)
            }
        }
    }

    fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String> {
        Ok(Box::new(self.open(key, "openSend", None)?))
    }
}

/// The app's activity, for what needs one rather than a plain context (permission prompts).
static ACTIVITY: OnceLock<GlobalRef> = OnceLock::new();

/// Hands the app's `Activity` to the port layer, once at start (android-activity:
/// `AndroidApp::activity_as_ptr()`). Needed for [`bluetooth::request_permissions`]: the context
/// `ndk-context` holds isn't an activity.
///
/// # Safety
/// `activity` must be a valid JNI reference to the app's `android.app.Activity`, alive while
/// this call runs.
pub unsafe fn set_activity(activity: *mut std::ffi::c_void) -> Result<(), String> {
    let j = java()?;
    let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    let obj = JObject::from_raw(activity.cast());
    let global = env.new_global_ref(&obj).map_err(|e| jerr(&mut env, e))?;
    let _ = ACTIVITY.set(global);
    Ok(())
}

/// Whether Android's MIDI helper is reachable (the class is in the APK and loads). The reason
/// when it isn't.
pub fn check() -> Result<(), String> {
    java().map(|_| ())
}

pub mod peripheral;

/// Bluetooth LE MIDI controllers (footswitches such as an M-VAVE Chocolate, pads, keyboards).
///
/// Android lists a Bluetooth MIDI device only while an app holds it open, so: [`start_scan`] for
/// devices advertising the BLE MIDI service, [`connect`] one by address, and while its
/// [`Link`] is [`LinkState::Connected`] its ports are in [`AndroidMidi`]'s lists under
/// [`Link::device_id`] (keys `"<device id>:<port>"`), named after the device. Remember the address
/// to reconnect later: [`connect`] works on an address not scanned this run.
///
/// Every function returns at once (no waiting on Bluetooth); call from any thread but the UI's
/// to keep JNI off it.
pub mod bluetooth {
    use super::{java, jerr};
    use jni::objects::{JClass, JObjectArray, JString, JValue};
    use jni::JNIEnv;

    /// What Bluetooth is available.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Adapter {
        /// No Bluetooth LE on this device.
        Missing,
        Off,
        On,
    }

    /// A device advertising BLE MIDI, seen while scanning.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Found {
        pub address: String,
        /// Empty when it didn't send one.
        pub name: String,
        pub rssi: i32,
        /// Since it was last heard.
        pub age_ms: u64,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LinkState {
        Connecting,
        Connected,
        /// Was connected; Android no longer lists it (out of range, switched off).
        Lost,
        /// Android couldn't open it.
        Failed,
    }

    /// A connection this app made.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Link {
        pub address: String,
        pub name: String,
        pub state: LinkState,
        /// Android's MIDI device id while connected (`-1` before): its port keys start `"<id>:"`.
        pub device_id: i32,
        /// Since [`connect`] was called for it.
        pub age_ms: u64,
        /// Last measured BLE RSSI in dBm while connected, if known.
        pub rssi: Option<i16>,
    }

    impl Link {
        /// Whether `port_key` (an [`AndroidMidi`](super::AndroidMidi) port key) is one of this device's ports.
        pub fn owns_port(&self, port_key: &str) -> bool {
            self.state == LinkState::Connected && port_key.split_once(':').is_some_and(|(d, _)| d == self.device_id.to_string())
        }
    }

    /// Calls static `OpenRigBluetooth.<name>`, with the app context first when `with_context`.
    fn call<T>(
        name: &str,
        sig: &str,
        with_context: bool,
        args: &[JValue],
        read: impl FnOnce(&mut JNIEnv, jni::objects::JValueOwned) -> Result<T, jni::errors::Error>,
    ) -> Result<T, String> {
        let j = java()?;
        let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
        let class = <&JClass>::from(j.bluetooth.as_obj());
        env.with_local_frame(32, |env| {
            let mut all = Vec::with_capacity(args.len() + 1);
            if with_context {
                all.push(JValue::Object(j.context.as_obj()));
            }
            all.extend_from_slice(args);
            let v = env.call_static_method(class, name, sig, &all)?;
            read(env, v)
        })
        .map_err(|e| jerr(&mut env, e))
    }

    /// A `String[]` result as lines.
    fn lines(env: &mut JNIEnv, v: jni::objects::JValueOwned) -> Result<Vec<String>, jni::errors::Error> {
        let arr = JObjectArray::from(v.l()?);
        let n = env.get_array_length(&arr)?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let s = JString::from(env.get_object_array_element(&arr, i)?);
            out.push(env.get_string(&s)?.into());
            env.delete_local_ref(s)?;
        }
        Ok(out)
    }

    /// A `String` result.
    fn string(env: &mut JNIEnv, v: jni::objects::JValueOwned) -> Result<String, jni::errors::Error> {
        let s = JString::from(v.l()?);
        let out: String = env.get_string(&s)?.into();
        Ok(out)
    }

    pub fn adapter() -> Adapter {
        match call("adapterState", "(Landroid/content/Context;)I", true, &[], |_, v| v.i()) {
            Ok(2) => Adapter::On,
            Ok(1) => Adapter::Off,
            _ => Adapter::Missing,
        }
    }

    /// Runtime permissions not granted yet (Android names). Empty when scanning and connecting may go ahead.
    pub fn missing_permissions() -> Vec<String> {
        call("missingPermissions", "(Landroid/content/Context;)[Ljava/lang/String;", true, &[], lines).unwrap_or_default()
    }

    /// Shows Android's permission prompt. Needs the app's activity ([`set_activity`](super::set_activity)).
    /// Poll [`missing_permissions`] for the answer.
    pub fn request_permissions() -> Result<(), String> {
        let activity = super::ACTIVITY.get().ok_or("no activity: call openrig_midi::android::set_activity at start")?;
        let asked = call(
            "requestPermissions",
            "(Landroid/content/Context;)Z",
            false,
            &[JValue::Object(activity.as_obj())],
            |_, v| v.z(),
        )?;
        if asked {
            Ok(())
        } else {
            Err("the activity given isn't an android.app.Activity".into())
        }
    }

    /// Shows Android's "turn Bluetooth on?" prompt. Needs the app's activity ([`set_activity`](super::set_activity)).
    /// Poll [`adapter`] for the answer.
    pub fn request_enable() -> Result<(), String> {
        let activity = super::ACTIVITY.get().ok_or("no activity: call openrig_midi::android::set_activity at start")?;
        let asked = call("requestEnable", "(Landroid/content/Context;)Z", false, &[JValue::Object(activity.as_obj())], |_, v| v.z())?;
        if asked {
            Ok(())
        } else {
            Err("the activity given isn't an android.app.Activity".into())
        }
    }

    /// Scans for BLE MIDI devices for `ms`; results build up in [`found`].
    pub fn start_scan(ms: u32) -> Result<(), String> {
        if call("startScan", "(Landroid/content/Context;I)Z", true, &[JValue::Int(ms as i32)], |_, v| v.z())? {
            return Ok(());
        }
        let why = call("scanError", "()Ljava/lang/String;", false, &[], string).unwrap_or_default();
        Err(if why.is_empty() { "can't scan".into() } else { why })
    }

    pub fn stop_scan() {
        let _ = call("stopScan", "()V", false, &[], |_, _| Ok(()));
    }

    pub fn scanning() -> bool {
        call("scanning", "()Z", false, &[], |_, v| v.z()).unwrap_or(false)
    }

    /// Devices seen while scanning (this app run), in the order first seen.
    pub fn found() -> Vec<Found> {
        let rows = call("found", "()[Ljava/lang/String;", false, &[], lines).unwrap_or_default();
        rows.iter()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                (f.len() == 4).then(|| Found {
                    address: f[0].to_string(),
                    name: f[1].to_string(),
                    rssi: f[2].parse().unwrap_or(0),
                    age_ms: f[3].parse().unwrap_or(0),
                })
            })
            .collect()
    }

    /// Starts connecting to `address` (`name` is shown until the device gives its own). Watch
    /// [`links`] for the outcome. Connecting again to a lost or failed device starts over.
    pub fn connect(address: &str, name: &str) -> Result<(), String> {
        let ok = {
            let j = java()?;
            let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
            let class = <&JClass>::from(j.bluetooth.as_obj());
            env.with_local_frame(8, |env| {
                let a = env.new_string(address)?;
                let n = env.new_string(name)?;
                env.call_static_method(
                    class,
                    "connect",
                    "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Z",
                    &[JValue::Object(j.context.as_obj()), JValue::Object(&a), JValue::Object(&n)],
                )?
                .z()
            })
            .map_err(|e| jerr(&mut env, e))?
        };
        if ok {
            Ok(())
        } else {
            Err("can't connect (Bluetooth off, permission missing or a bad address)".into())
        }
    }

    pub fn disconnect(address: &str) {
        let Ok(j) = java() else { return };
        let Ok(mut env) = j.vm.attach_current_thread_permanently() else { return };
        let class = <&JClass>::from(j.bluetooth.as_obj());
        let r = env.with_local_frame(4, |env| {
            let a = env.new_string(address)?;
            env.call_static_method(class, "disconnect", "(Ljava/lang/String;)V", &[JValue::Object(&a)]).map(|_| ())
        });
        if let Err(e) = r {
            jerr(&mut env, e);
        }
    }

    /// Every connection this app made.
    pub fn links() -> Vec<Link> {
        let rows = call("links", "(Landroid/content/Context;)[Ljava/lang/String;", true, &[], lines).unwrap_or_default();
        rows.iter()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                (f.len() >= 5).then(|| Link {
                    address: f[0].to_string(),
                    name: f[1].to_string(),
                    state: match f[2] {
                        "connected" => LinkState::Connected,
                        "lost" => LinkState::Lost,
                        "failed" => LinkState::Failed,
                        _ => LinkState::Connecting,
                    },
                    device_id: f[3].parse().unwrap_or(-1),
                    age_ms: f[4].parse().unwrap_or(0),
                    rssi: f.get(5).and_then(|s| s.parse::<i16>().ok()).filter(|&r| r < 0),
                })
            })
            .collect()
    }
}
