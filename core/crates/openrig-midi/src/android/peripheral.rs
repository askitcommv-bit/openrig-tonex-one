//! This device as a Bluetooth LE MIDI peripheral (a BLE MIDI controller other devices connect to).
//!
//! The Java helper `fun.askit.openrig.midi.OpenRigBlePeripheral` (in the app's APK) runs the GATT
//! server and the advertising; this side builds the BLE MIDI packets ([`crate::bluetooth::packet`]), keeps
//! the flow control and hands the app what hosts send back.
//!
//! - [`start`] / [`stop`]: advertise as a BLE MIDI device; any BLE MIDI host (Android, macOS,
//!   iOS, Windows, Linux) can then connect and subscribe. It shows under the device's Bluetooth
//!   name. Needs `BLUETOOTH_ADVERTISE` + `BLUETOOTH_CONNECT` (Android 12+; [`request_permissions`]).
//! - [`send`] puts one MIDI message on the air. Called from the UI thread straight from a touch:
//!   when the link is idle it notifies at once (one JNI call, no waiting); while the last packet
//!   is unconfirmed, messages queue and go out together as soon as it is. A continuous control
//!   passes `coalesce = true` so only its newest value waits.
//! - [`set_listener`]: messages hosts write back (lights, values) as whole MIDI messages, on a
//!   Bluetooth binder thread; and a nudge whenever connections change ([`status`]).
//! - [`set_echo`]: a latency test. Every packet a host writes goes straight back to the
//!   subscribed hosts as a notification, unchanged, from the Bluetooth write callback (no UI on
//!   the way), so a host times the round trip on its own clock (`tools/ble-midi-probe`).
//! - The app's manifest can declare `fun.askit.openrig.midi.OpenRigBleService` (see its Javadoc)
//!   so the link survives the app going to the background.

use crate::bluetooth::packet::{self, Decoder, OutQueue};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::jlong;
use jni::{JNIEnv, JavaVM, NativeMethod};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The Java helper's class name.
pub const JAVA_CLASS: &str = "fun.askit.openrig.midi.OpenRigBlePeripheral";

/// A confirmation that hasn't come after this long is given up on (a host left mid-send).
const CONFIRM_TIMEOUT_MS: u64 = 250;

struct Java {
    vm: JavaVM,
    class: GlobalRef,
    context: GlobalRef,
}

static JAVA: OnceLock<Result<Java, String>> = OnceLock::new();

fn java() -> Result<&'static Java, String> {
    JAVA.get_or_init(init).as_ref().map_err(Clone::clone)
}

fn init() -> Result<Java, String> {
    let ctx = ndk_context::android_context();
    // SAFETY: ndk-context holds the process's JavaVM and Context for the life of the process.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    let r = (|| {
        let class = load_app_class(&mut env, &context, JAVA_CLASS)?;
        env.register_native_methods(
            &class,
            &[
                NativeMethod { name: "nativeReceived".into(), sig: "([BJ)V".into(), fn_ptr: native_received as *mut std::ffi::c_void },
                NativeMethod { name: "nativeSent".into(), sig: "()V".into(), fn_ptr: native_sent as *mut std::ffi::c_void },
                NativeMethod { name: "nativeChanged".into(), sig: "()V".into(), fn_ptr: native_changed as *mut std::ffi::c_void },
            ],
        )?;
        Ok::<_, jni::errors::Error>((env.new_global_ref(&class)?, env.new_global_ref(&context)?))
    })();
    let (class, context) = r.map_err(|e| format!("Bluetooth peripheral helper {JAVA_CLASS}: {}", super::jerr(&mut env, e)))?;
    drop(env);
    Ok(Java { vm, class, context })
}

/// Loads one of the app's own classes: a native thread's `FindClass` only sees system classes.
fn load_app_class<'l>(env: &mut JNIEnv<'l>, context: &JObject, name: &str) -> Result<JClass<'l>, jni::errors::Error> {
    let loader = env.call_method(context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let jname = env.new_string(name)?;
    let class = env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&jname)])?.l()?;
    Ok(JClass::from(class))
}

fn call<T>(
    name: &str,
    sig: &str,
    with_context: bool,
    args: &[JValue],
    read: impl FnOnce(&mut JNIEnv, jni::objects::JValueOwned) -> Result<T, jni::errors::Error>,
) -> Result<T, String> {
    let j = java()?;
    let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    let class = <&JClass>::from(j.class.as_obj());
    env.with_local_frame(16, |env| {
        let mut all = Vec::with_capacity(args.len() + 1);
        if with_context {
            all.push(JValue::Object(j.context.as_obj()));
        }
        all.extend_from_slice(args);
        let v = env.call_static_method(class, name, sig, &all)?;
        read(env, v)
    })
    .map_err(|e| super::jerr(&mut env, e))
}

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

// --- State ----------------------------------------------------------------------------------------

/// What Bluetooth can do here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    /// No Bluetooth LE.
    Missing,
    Off,
    On,
    /// Bluetooth LE without peripheral mode: it can't advertise (rare since about 2017).
    NoPeripheral,
}

/// A host connected to us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub address: String,
    pub name: String,
    /// It subscribed to notifications: it receives what we send.
    pub subscribed: bool,
    /// ATT MTU (23 until the host negotiates more).
    pub mtu: u16,
    pub connected_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// [`start`] was called and [`stop`] wasn't.
    pub started: bool,
    pub advertising: bool,
    /// Why it isn't running (empty when fine).
    pub error: String,
    /// The Bluetooth name is too long for the scan reply (over 29 bytes): hosts list this device
    /// without a name until it's renamed shorter ([`set_device_name`]).
    pub name_hidden: bool,
    pub hosts: Vec<Host>,
}

impl Status {
    /// Hosts that receive what we send.
    pub fn listening(&self) -> impl Iterator<Item = &Host> {
        self.hosts.iter().filter(|h| h.subscribed)
    }
}

/// Send timing, for the app's latency readout and logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SendStats {
    /// Packets notified.
    pub packets: u64,
    /// Messages waiting for the link right now.
    pub queued_now: usize,
    /// How long the last notify call took (JNI + Android), microseconds.
    pub last_notify_us: u64,
    /// Longest wait from [`send`] to the notify call of the packet carrying it, microseconds
    /// (0 when the link was idle every time).
    pub max_queue_wait_us: u64,
}

type ReceiveFn = Box<dyn Fn(&[u8], u64) + Send + Sync>;
type ChangeFn = Box<dyn Fn() + Send + Sync>;

struct Listener {
    on_message: ReceiveFn,
    on_change: ChangeFn,
}

struct Flow {
    queue: OutQueue,
    /// Encoded packets waiting their turn: one notification is in flight at a time.
    packets: VecDeque<Vec<u8>>,
    /// Packets to send back as they came ([`set_echo`]); they go before [`Self::packets`].
    echo: VecDeque<Vec<u8>>,
    /// When the unconfirmed packet went out (`None`: idle).
    busy_since: Option<Instant>,
    /// When the oldest queued message was queued.
    queued_at: Option<Instant>,
    payload: usize,
    stats: SendStats,
}

fn flow() -> &'static Mutex<Flow> {
    static F: OnceLock<Mutex<Flow>> = OnceLock::new();
    F.get_or_init(|| {
        Mutex::new(Flow { queue: OutQueue::new(), packets: VecDeque::new(), echo: VecDeque::new(), busy_since: None, queued_at: None, payload: packet::MIN_PAYLOAD, stats: SendStats::default() })
    })
}

fn listener() -> &'static Mutex<Option<Listener>> {
    static L: OnceLock<Mutex<Option<Listener>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

fn decoder() -> &'static Mutex<Decoder> {
    static D: OnceLock<Mutex<Decoder>> = OnceLock::new();
    D.get_or_init(Default::default)
}

fn status_cache() -> &'static Mutex<Status> {
    static S: OnceLock<Mutex<Status>> = OnceLock::new();
    S.get_or_init(Default::default)
}

static ANY_LISTENING: AtomicBool = AtomicBool::new(false);
static ECHO: AtomicBool = AtomicBool::new(false);
/// More echo packets than this waiting means the link can't keep up: the oldest are dropped.
const ECHO_MAX: usize = 64;
static CLOCK_ORIGIN: OnceLock<Instant> = OnceLock::new();
/// Microseconds of the last packet's notify call on the monotonic clock (for latency logs).
static LAST_NOTIFY_AT_US: AtomicU64 = AtomicU64::new(0);
/// The same moment on the wall clock (`CLOCK_REALTIME`), microseconds since the Unix epoch.
static LAST_NOTIFY_WALL_US: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    CLOCK_ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The monotonic clock (`CLOCK_MONOTONIC`, as `SystemClock.uptimeMillis` and input events use),
/// microseconds.
pub fn monotonic_us() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes the struct it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
}

/// When the last packet's notify call returned, on [`monotonic_us`]'s clock.
pub fn last_notify_at_us() -> u64 {
    LAST_NOTIFY_AT_US.load(Ordering::Relaxed)
}

/// When the last packet's notify call returned, on the wall clock (µs since the Unix epoch): to
/// line up with timestamps from tools that use it (`getevent -t`).
pub fn last_notify_wall_us() -> u64 {
    LAST_NOTIFY_WALL_US.load(Ordering::Relaxed)
}

// --- Natives (binder threads) ---------------------------------------------------------------------

extern "system" fn native_received<'l>(env: JNIEnv<'l>, _c: JClass<'l>, data: JByteArray<'l>, nanos: jlong) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Ok(bytes) = env.convert_byte_array(&data) else { return };
        if ECHO.load(Ordering::Relaxed) && any_listening() {
            if let Ok(mut f) = flow().lock() {
                if f.echo.len() >= ECHO_MAX {
                    f.echo.pop_front();
                }
                f.echo.push_back(bytes.clone());
                pump(&mut f);
            }
        }
        let l = listener().lock();
        let Ok(l) = l else { return };
        let Some(l) = l.as_ref() else { return };
        if let Ok(mut d) = decoder().lock() {
            d.push(&bytes, |m| (l.on_message)(m, nanos as u64));
        }
    }));
}

extern "system" fn native_sent<'l>(_env: JNIEnv<'l>, _c: JClass<'l>) {
    let _ = std::panic::catch_unwind(|| {
        if let Ok(mut f) = flow().lock() {
            f.busy_since = None;
            pump(&mut f);
        }
    });
}

extern "system" fn native_changed<'l>(_env: JNIEnv<'l>, _c: JClass<'l>) {
    let _ = std::panic::catch_unwind(|| {
        refresh_status();
        if let Ok(l) = listener().lock() {
            if let Some(l) = l.as_ref() {
                (l.on_change)();
            }
        }
    });
}

fn refresh_status() {
    let rows = call("status", "()[Ljava/lang/String;", false, &[], lines).unwrap_or_default();
    let mut st = Status::default();
    for row in rows {
        let f: Vec<&str> = row.split('\t').collect();
        match f.first() {
            Some(&"state") if f.len() >= 4 => {
                st.started = f[1] == "1";
                st.advertising = f[2] == "1";
                st.error = f[3].to_string();
                st.name_hidden = f.get(4) == Some(&"1");
            }
            Some(&"host") if f.len() >= 6 => st.hosts.push(Host {
                address: f[1].to_string(),
                name: f[2].to_string(),
                subscribed: f[3] == "1",
                mtu: f[4].parse().unwrap_or(23),
                connected_ms: f[5].parse().unwrap_or(0),
            }),
            _ => {}
        }
    }
    let payload = st.listening().map(|h| usize::from(h.mtu).saturating_sub(3)).min().unwrap_or(packet::MIN_PAYLOAD);
    ANY_LISTENING.store(st.listening().next().is_some(), Ordering::Relaxed);
    if let Ok(mut f) = flow().lock() {
        f.payload = payload.max(packet::MIN_PAYLOAD);
        if !ANY_LISTENING.load(Ordering::Relaxed) {
            f.queue.clear();
            f.packets.clear();
            f.echo.clear();
            f.queued_at = None;
            f.busy_since = None;
        }
    }
    if let Ok(mut s) = status_cache().lock() {
        *s = st;
    }
}

/// Sends what's queued if the link is idle. Called with the flow lock held.
fn pump(f: &mut Flow) {
    if let Some(since) = f.busy_since {
        if since.elapsed().as_millis() as u64 <= CONFIRM_TIMEOUT_MS {
            return;
        }
        let _ = call("resetFlow", "()V", false, &[], |_, _| Ok(()));
        f.busy_since = None;
    }
    let next = match f.echo.pop_front().or_else(|| f.packets.pop_front()) {
        Some(p) => p,
        None => {
            if f.queue.is_empty() {
                return;
            }
            let waited = f.queued_at.take().map_or(0, |t| t.elapsed().as_micros() as u64);
            f.stats.max_queue_wait_us = f.stats.max_queue_wait_us.max(waited);
            let payload = f.payload;
            f.packets.extend(f.queue.take_packets(payload));
            if !f.queue.is_empty() {
                f.queued_at = Some(Instant::now());
            }
            match f.packets.pop_front() {
                Some(p) => p,
                None => return,
            }
        }
    };
    let t0 = Instant::now();
    let delivered = notify(&next);
    f.stats.last_notify_us = t0.elapsed().as_micros() as u64;
    LAST_NOTIFY_AT_US.store(monotonic_us(), Ordering::Relaxed);
    let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
    LAST_NOTIFY_WALL_US.store(wall, Ordering::Relaxed);
    f.stats.packets += 1;
    if delivered > 0 {
        f.busy_since = Some(Instant::now());
    }
}

fn notify(packet: &[u8]) -> i32 {
    let Ok(j) = java() else { return 0 };
    let Ok(mut env) = j.vm.attach_current_thread_permanently() else { return 0 };
    let class = <&JClass>::from(j.class.as_obj());
    let r = env.with_local_frame(4, |env| {
        let arr = env.byte_array_from_slice(packet)?;
        env.call_static_method(class, "send", "([B)I", &[JValue::Object(&arr)])?.i()
    });
    match r {
        Ok(n) => n,
        Err(e) => {
            super::jerr(&mut env, e);
            0
        }
    }
}

// --- API ------------------------------------------------------------------------------------------

pub fn adapter() -> Adapter {
    match call("adapterState", "(Landroid/content/Context;)I", true, &[], |_, v| v.i()) {
        Ok(2) => Adapter::On,
        Ok(1) => Adapter::Off,
        Ok(3) => Adapter::NoPeripheral,
        _ => Adapter::Missing,
    }
}

/// Runtime permissions not granted yet (Android names). Empty when [`start`] may go ahead.
pub fn missing_permissions() -> Vec<String> {
    call("missingPermissions", "(Landroid/content/Context;)[Ljava/lang/String;", true, &[], lines).unwrap_or_default()
}

/// The name hosts see this device as (its Bluetooth name); empty before the permission.
pub fn device_name() -> String {
    call("deviceName", "(Landroid/content/Context;)Ljava/lang/String;", true, &[], |env, v| {
        let s = JString::from(v.l()?);
        let out: String = env.get_string(&s)?.into();
        Ok(out)
    })
    .unwrap_or_default()
}

/// Shows Android's permission prompt ("Nearby devices", and notifications for the background
/// notice). Needs the activity ([`super::set_activity`]). Poll [`missing_permissions`].
pub fn request_permissions() -> Result<(), String> {
    let activity = super::ACTIVITY.get().ok_or("no activity: call openrig_midi::android::set_activity at start")?;
    let ok = call("requestPermissions", "(Landroid/content/Context;)Z", false, &[JValue::Object(activity.as_obj())], |_, v| v.z())?;
    if ok {
        Ok(())
    } else {
        Err("the activity given isn't an android.app.Activity".into())
    }
}

/// Renames this device's Bluetooth name: the name hosts list it under, and remember it by
/// (phones change their Bluetooth address, so hosts match the name). Android has no per-app
/// advertised name: this is the phone's name for every Bluetooth device. Hosts see at most 29
/// bytes of it ([`NAME_MAX_BYTES`]). Advertises again under the new name.
pub fn set_device_name(name: &str) -> Result<(), String> {
    let j = java()?;
    let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    let class = <&JClass>::from(j.class.as_obj());
    let ok = env
        .with_local_frame(4, |env| {
            let jname = env.new_string(name)?;
            env.call_static_method(
                class,
                "setDeviceName",
                "(Landroid/content/Context;Ljava/lang/String;)Z",
                &[JValue::Object(j.context.as_obj()), JValue::Object(&jname)],
            )?
            .z()
        })
        .map_err(|e| super::jerr(&mut env, e))?;
    if ok {
        Ok(())
    } else {
        Err("Android didn't accept the name".into())
    }
}

/// The longest Bluetooth name (UTF-8 bytes) hosts see whole: a scan reply holds 31 bytes.
pub const NAME_MAX_BYTES: usize = 29;

/// Asks Android to turn Bluetooth on (its own dialog).
pub fn request_enable() -> Result<(), String> {
    let activity = super::ACTIVITY.get().ok_or("no activity: call openrig_midi::android::set_activity at start")?;
    call("requestEnable", "(Landroid/content/Context;)Z", false, &[JValue::Object(activity.as_obj())], |_, v| v.z()).map(|_| ())
}

/// Where messages hosts send arrive (whole MIDI messages, with when Android received them on
/// `SystemClock.elapsedRealtimeNanos`), and a nudge when [`status`] changed. Both run on
/// Bluetooth binder threads: keep them short (queue and wake the UI).
pub fn set_listener(on_message: impl Fn(&[u8], u64) + Send + Sync + 'static, on_change: impl Fn() + Send + Sync + 'static) {
    if let Ok(mut l) = listener().lock() {
        *l = Some(Listener { on_message: Box::new(on_message), on_change: Box::new(on_change) });
    }
}

/// Starts the GATT server and advertising (returns at once; watch [`status`]).
pub fn start() -> Result<(), String> {
    java()?;
    let ok = call("start", "(Landroid/content/Context;)Z", true, &[], |_, v| v.z())?;
    refresh_status();
    if ok {
        Ok(())
    } else {
        Err(status().error)
    }
}

/// Stops advertising and drops every host.
pub fn stop() {
    let _ = call("stop", "()V", false, &[], |_, _| Ok(()));
    refresh_status();
}

/// Ask hosts for a short connection interval (7.5-15 ms) when they subscribe. On by default.
pub fn set_low_latency(on: bool) {
    let _ = call("setLowLatency", "(Z)V", false, &[JValue::Bool(on.into())], |_, _| Ok(()));
}

pub fn status() -> Status {
    status_cache().lock().map(|s| s.clone()).unwrap_or_default()
}

/// Whether a host receives what [`send`] sends.
pub fn any_listening() -> bool {
    ANY_LISTENING.load(Ordering::Relaxed)
}

/// Sends one whole MIDI message to every subscribed host. Returns at once: when the link is
/// idle the packet is notified here and now; else it queues (with `coalesce`, replacing a queued
/// value of the same control) and goes out the moment the link confirms the last packet. Nothing
/// is queued while no host listens.
pub fn send(msg: &[u8], coalesce: bool) {
    if !any_listening() || msg.is_empty() {
        return;
    }
    let ts = packet::timestamp(now_ms());
    if let Ok(mut f) = flow().lock() {
        if f.queue.is_empty() {
            f.queued_at = Some(Instant::now());
        }
        f.queue.push(ts, msg, coalesce);
        pump(&mut f);
    }
}

/// Echo mode (a latency test, off at start): every packet a host writes is sent back to the
/// subscribed hosts unchanged, from the Bluetooth write callback, ahead of anything queued.
/// Don't leave it on with a host that echoes too: the two would bounce packets forever.
pub fn set_echo(on: bool) {
    ECHO.store(on, Ordering::Relaxed);
    if !on {
        if let Ok(mut f) = flow().lock() {
            f.echo.clear();
        }
    }
}

pub fn echo() -> bool {
    ECHO.load(Ordering::Relaxed)
}

/// Retries a queue whose confirmation never came; call now and then (e.g. each frame).
pub fn tick() {
    if let Ok(mut f) = flow().try_lock() {
        if f.busy_since.is_some_and(|t| t.elapsed().as_millis() as u64 > CONFIRM_TIMEOUT_MS) {
            pump(&mut f);
        }
    }
}

pub fn stats() -> SendStats {
    flow().lock().map(|f| SendStats { queued_now: f.queue.len() + f.packets.len(), ..f.stats }).unwrap_or_default()
}
