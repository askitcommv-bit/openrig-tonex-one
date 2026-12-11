//! Android's audio devices and the microphone permission, through JNI on system classes only
//! (`AudioManager.getDevices`, `Context.checkSelfPermission`, `Activity.requestPermissions`): no
//! Java helper has to ship in the APK.
//!
//! AAudio itself has no device list; it opens a device by the id `AudioDeviceInfo.getId()` gives.
//! That id changes every time a USB device is plugged in, so endpoints carry a stable key instead
//! (`usb:ToneX One`, `speaker`, `mic:back`) and are matched to the current id at open.

use super::names::{self, Device, Raw};
use crate::types::Flow;
use jni::objects::{GlobalRef, JIntArray, JObject, JObjectArray, JString, JValue};
use jni::{JNIEnv, JavaVM};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

const GET_DEVICES_INPUTS: i32 = 1;
const GET_DEVICES_OUTPUTS: i32 = 2;
const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";

struct Java {
    vm: JavaVM,
    context: GlobalRef,
    /// `AudioManager`, from `context.getSystemService("audio")`.
    audio: GlobalRef,
}

#[derive(Clone, Copy)]
struct PermissionHandlers {
    request: fn() -> anyhow::Result<()>,
    open_settings: fn() -> anyhow::Result<()>,
}

static JAVA: OnceLock<Result<Java, String>> = OnceLock::new();
static ACTIVITY: RwLock<Option<GlobalRef>> = RwLock::new(None);
static PERM_HANDLERS: RwLock<Option<PermissionHandlers>> = RwLock::new(None);
/// Whether this run has shown Android's recording prompt.
static ASKED: AtomicBool = AtomicBool::new(false);

fn java() -> anyhow::Result<&'static Java> {
    JAVA.get_or_init(init_java).as_ref().map_err(|e| anyhow::anyhow!("{e}"))
}

/// A JNI error as text, clearing a pending Java exception (the VM logs it first).
fn jerr(env: &mut JNIEnv, e: jni::errors::Error) -> String {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    e.to_string()
}

fn init_java() -> Result<Java, String> {
    let ctx = ndk_context::android_context();
    if ctx.vm().is_null() || ctx.context().is_null() {
        return Err("Android audio needs the app's context (android-activity sets it up at start)".into());
    }
    // SAFETY: ndk-context holds the process's JavaVM and the app Context, valid for the life of
    // the process once android-activity has started.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let (context, audio) = {
        let mut env = vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
        let context = unsafe { JObject::from_raw(ctx.context().cast()) };
        let r = (|| {
            let name = env.new_string("audio")?;
            let audio = env
                .call_method(&context, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&name)])?
                .l()?;
            Ok::<_, jni::errors::Error>((env.new_global_ref(&context)?, env.new_global_ref(&audio)?))
        })();
        r.map_err(|e| format!("Android AudioManager: {}", jerr(&mut env, e)))?
    };
    Ok(Java { vm, context, audio })
}

/// Runs `f` with this thread attached to the VM inside a local reference frame.
fn with_env<T>(f: impl FnOnce(&mut JNIEnv, &Java) -> Result<T, jni::errors::Error>) -> anyhow::Result<T> {
    let j = java()?;
    let mut env = j.vm.attach_current_thread_permanently()?;
    let r = env.with_local_frame(64, |env| f(env, j));
    r.map_err(|e| anyhow::anyhow!(jerr(&mut env, e)))
}

/// Registers the app's activity, which the permission prompt needs. Optional under
/// android-activity, whose `ndk-context` context is the activity already; call it once at start
/// with `AndroidApp::activity_as_ptr()` when the context may be something else.
///
/// # Safety
/// `activity` must be a valid JNI reference to the app's `android.app.Activity`.
pub unsafe fn set_activity(activity: *mut std::ffi::c_void) -> anyhow::Result<()> {
    if activity.is_null() {
        anyhow::bail!("null activity");
    }
    let j = java()?;
    let mut env = j.vm.attach_current_thread_permanently()?;
    let obj = JObject::from_raw(activity.cast());
    let global = env.new_global_ref(&obj).map_err(|e| anyhow::anyhow!(jerr(&mut env, e)))?;
    *ACTIVITY.write().unwrap_or_else(|e| e.into_inner()) = Some(global);
    Ok(())
}

/// Registers UI-thread-safe handlers for requesting `RECORD_AUDIO` and opening App Info settings
/// (used by `openrig-core` so prompts always run on Android's main thread even when triggered from
/// a Rust worker thread).
pub fn set_permission_handlers(
    request: fn() -> anyhow::Result<()>,
    open_settings: fn() -> anyhow::Result<()>,
) {
    *PERM_HANDLERS.write().unwrap_or_else(|e| e.into_inner()) =
        Some(PermissionHandlers { request, open_settings });
}

/// Whether the app may record (Android's "Microphone" permission, `RECORD_AUDIO`). Every capture
/// stream needs it, also from a USB interface. The manifest must declare it.
pub fn record_permission_granted() -> bool {
    with_env(|env, j| {
        let p = env.new_string(RECORD_AUDIO)?;
        env.call_method(j.context.as_obj(), "checkSelfPermission", "(Ljava/lang/String;)I", &[JValue::Object(&p)])?.i()
    })
    .map(|r| r == 0)
    .unwrap_or(false)
}

/// Shows Android's permission prompt for recording, if it isn't granted yet. Returns at once;
/// poll [`record_permission_granted`] for the answer. Prompts through the UI-thread bridge from
/// [`set_permission_handlers`] when set, else the activity from [`set_activity`], else the app
/// context when that is an activity.
pub fn request_record_permission() -> anyhow::Result<()> {
    if record_permission_granted() {
        return Ok(());
    }
    if let Some(h) = *PERM_HANDLERS.read().unwrap_or_else(|e| e.into_inner()) {
        (h.request)()?;
        ASKED.store(true, Ordering::Relaxed);
        return Ok(());
    }
    let act_ref = ACTIVITY.read().unwrap_or_else(|e| e.into_inner()).clone();
    with_env(|env, j| {
        let target = match act_ref.as_ref() {
            Some(a) => a.as_obj(),
            None if env.is_instance_of(j.context.as_obj(), "android/app/Activity")? => j.context.as_obj(),
            None => return Ok(false),
        };
        let p = env.new_string(RECORD_AUDIO)?;
        let arr = env.new_object_array(1, "java/lang/String", &p)?;
        env.call_method(target, "requestPermissions", "([Ljava/lang/String;I)V", &[JValue::Object(&arr), JValue::Int(0x0A5D)])?;
        ASKED.store(true, Ordering::Relaxed);
        Ok(true)
    })
    .and_then(|asked| if asked { Ok(()) } else { anyhow::bail!("no activity to ask from: call openrig_audio::android::set_activity at start") })
}

/// Asks for the recording permission the first time a capture finds it missing, once per run,
/// so an app that never asks itself still gets Android's prompt when it first needs the input.
pub(super) fn ask_record_permission_once() {
    static AUTO_ASKED: AtomicBool = AtomicBool::new(false);
    if !ASKED.load(Ordering::Relaxed) && !AUTO_ASKED.swap(true, Ordering::Relaxed) {
        // A failure leaves the stream's own error to explain what's missing.
        let _ = request_record_permission();
    }
}

/// Where the recording permission stands, for an app's note next to its audio features.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPermission {
    Granted,
    /// Not granted, and not asked for in this run yet.
    NotAsked,
    /// Asked for in this run and not granted (declined, or the prompt is still up). Once the
    /// user has declined twice Android stops showing the prompt: send them to
    /// [`open_app_settings`].
    Declined,
}

pub fn record_permission() -> RecordPermission {
    if record_permission_granted() {
        RecordPermission::Granted
    } else if ASKED.load(Ordering::Relaxed) {
        RecordPermission::Declined
    } else {
        RecordPermission::NotAsked
    }
}

/// Opens Android's settings page for this app (Permissions is one tap from there). Returns at once.
pub fn open_app_settings() -> anyhow::Result<()> {
    if let Some(h) = *PERM_HANDLERS.read().unwrap_or_else(|e| e.into_inner()) {
        return (h.open_settings)();
    }
    let act_ref = ACTIVITY.read().unwrap_or_else(|e| e.into_inner()).clone();
    with_env(|env, j| {
        let ctx = match act_ref.as_ref() {
            Some(a) => a.as_obj(),
            None => j.context.as_obj(),
        };
        let package = env.call_method(ctx, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
        let scheme = env.new_string("package")?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "fromParts",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&scheme), JValue::Object(&package), JValue::Object(&JObject::null())],
            )?
            .l()?;
        let action = env.new_string("android.settings.APPLICATION_DETAILS_SETTINGS")?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;Landroid/net/Uri;)V",
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        if !env.is_instance_of(ctx, "android/app/Activity")? {
            const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
            env.call_method(&intent, "addFlags", "(I)Landroid/content/Intent;", &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)])?;
        }
        env.call_method(ctx, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
        Ok(())
    })
}

fn int_array(env: &mut JNIEnv, obj: JObject) -> Result<Vec<i32>, jni::errors::Error> {
    if obj.is_null() {
        return Ok(Vec::new());
    }
    let arr = JIntArray::from(obj);
    let n = env.get_array_length(&arr)? as usize;
    let mut v = vec![0i32; n];
    env.get_int_array_region(&arr, 0, &mut v)?;
    Ok(v)
}

fn string_of(env: &mut JNIEnv, obj: JObject) -> Result<String, jni::errors::Error> {
    if obj.is_null() {
        return Ok(String::new());
    }
    let s = env.call_method(&obj, "toString", "()Ljava/lang/String;", &[])?.l()?;
    let s = JString::from(s);
    let text: String = env.get_string(&s)?.into();
    Ok(text)
}

fn read_raw(flow: Flow) -> anyhow::Result<Vec<Raw>> {
    let flags = match flow {
        Flow::Playback => GET_DEVICES_OUTPUTS,
        Flow::Recording => GET_DEVICES_INPUTS,
    };
    with_env(|env, j| {
        let arr = env
            .call_method(j.audio.as_obj(), "getDevices", "(I)[Landroid/media/AudioDeviceInfo;", &[JValue::Int(flags)])?
            .l()?;
        let arr = JObjectArray::from(arr);
        let n = env.get_array_length(&arr)?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let d = env.get_object_array_element(&arr, i)?;
            let id = env.call_method(&d, "getId", "()I", &[])?.i()?;
            let kind = env.call_method(&d, "getType", "()I", &[])?.i()?;
            let product = env.call_method(&d, "getProductName", "()Ljava/lang/CharSequence;", &[])?.l()?;
            let product = string_of(env, product)?;
            let address = env.call_method(&d, "getAddress", "()Ljava/lang/String;", &[])?.l()?;
            let address = string_of(env, address)?;
            let rates = env.call_method(&d, "getSampleRates", "()[I", &[])?.l()?;
            let rates = int_array(env, rates)?;
            let channels = env.call_method(&d, "getChannelCounts", "()[I", &[])?.l()?;
            let channels = int_array(env, channels)?;
            env.delete_local_ref(d)?;
            out.push(Raw { id, kind, product, address, rates, channels });
        }
        Ok(out)
    })
}

/// Every device OpenRig can route to, in Android's order, with stable keys.
pub fn devices(flow: Flow) -> anyhow::Result<Vec<Device>> {
    Ok(names::build(flow, &read_raw(flow)?))
}

/// The device currently behind a stable endpoint key.
pub fn find(flow: Flow, key: &str) -> anyhow::Result<Device> {
    devices(flow)?
        .into_iter()
        .find(|d| d.endpoint.id == key)
        .ok_or_else(|| anyhow::anyhow!("{key} isn't connected"))
}
