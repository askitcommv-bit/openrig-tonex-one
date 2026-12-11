//! The JVM side of core on Android: core's Java helper classes (loaded through the app's class
//! loader, since a native thread's `FindClass` only sees system classes), the native methods Java
//! calls back into, and the running activity.

use jni::objects::{GlobalRef, JClass, JObject, JValue};
use jni::{JNIEnv, JavaVM, NativeMethod};
use std::sync::{OnceLock, RwLock};

/// The activity core needs as the app's activity (file dialogs' results, the Back button).
pub const ACTIVITY_CLASS: &str = "fun.askit.openrig.core.OpenRigActivity";
/// The provider that shows the app's files in the system picker and Files app.
pub const DOCUMENTS_CLASS: &str = "fun.askit.openrig.core.OpenRigDocuments";
pub(crate) const PLATFORM_CLASS: &str = "fun.askit.openrig.core.OpenRigPlatform";
pub(crate) const FILES_CLASS: &str = "fun.askit.openrig.core.OpenRigFiles";
pub(crate) const HTTP_CLASS: &str = "fun.askit.openrig.core.OpenRigHttp";
pub(crate) const INSTALLER_CLASS: &str = "fun.askit.openrig.core.OpenRigInstaller";
pub(crate) const WINDOW_CLASS: &str = "fun.askit.openrig.core.OpenRigWindow";
pub(crate) const PROMPT_CLASS: &str = "fun.askit.openrig.core.OpenRigPrompt";
pub(crate) const SHARE_CLASS: &str = "fun.askit.openrig.core.OpenRigShare";
pub(crate) const MOTION_CLASS: &str = "fun.askit.openrig.core.OpenRigMotion";
pub(crate) const VAULT_CLASS: &str = "fun.askit.openrig.core.OpenRigVault";
pub(crate) const LINKS_CLASS: &str = "fun.askit.openrig.core.OpenRigLinks";

pub(crate) struct Jvm {
    pub vm: JavaVM,
    /// The `Application` (ndk-context's context).
    pub app_context: GlobalRef,
    pub activity_class: GlobalRef,
    pub documents: GlobalRef,
    pub platform: GlobalRef,
    #[cfg_attr(not(feature = "files"), allow(dead_code))]
    pub files: GlobalRef,
    pub http: GlobalRef,
    /// `None` when the APK lacks `OpenRigInstaller` (older core Java): only app updates are off.
    pub installer: Option<GlobalRef>,
    /// Core 1.28's opt-in extras (`platform::window`, `haptic`, `prompt`, `share_text`, opened
    /// files, `motion`); each `None` when the APK's core Java predates it (that call does nothing).
    pub window: Option<GlobalRef>,
    pub prompt: Option<GlobalRef>,
    pub share: Option<GlobalRef>,
    pub motion: Option<GlobalRef>,
    /// Core 1.30's `platform::vault` and `platform::take_links`; `None` with older core Java.
    pub vault: Option<GlobalRef>,
    pub links: Option<GlobalRef>,
}

static JVM: OnceLock<Result<Jvm, String>> = OnceLock::new();
/// The current activity. Replaced when `android_main` runs again in the same process.
static ACTIVITY: RwLock<Option<(GlobalRef, bool)>> = RwLock::new(None);

/// Core's Java side, loaded once. `Err` (with the reason, logged at start) when the classes
/// aren't in the APK.
pub(crate) fn get() -> Result<&'static Jvm, String> {
    JVM.get_or_init(init).as_ref().map_err(Clone::clone)
}

/// Turns a JNI error into a message, clearing a pending Java exception (described in logcat first).
pub(crate) fn jerr(env: &mut JNIEnv, e: jni::errors::Error) -> String {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    e.to_string()
}

/// Runs `f` with this thread attached (permanently: worker threads call again) inside a local
/// reference frame, so loops don't pile up local references.
pub(crate) fn with_env<T>(f: impl FnOnce(&mut JNIEnv, &Jvm) -> Result<T, jni::errors::Error>) -> Result<T, String> {
    let j = get()?;
    let mut env = j.vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    env.with_local_frame(32, |env| f(env, j)).map_err(|e| jerr(&mut env, e))
}

/// A class global ref as the `JClass` JNI calls take.
pub(crate) fn class(r: &GlobalRef) -> &JClass<'static> {
    <&JClass>::from(r.as_obj())
}

/// The current activity, and whether it is core's `OpenRigActivity`.
pub(crate) fn activity() -> Option<(GlobalRef, bool)> {
    ACTIVITY.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The activity if there is one, else the application: what to start intents from.
pub(crate) fn context() -> Result<GlobalRef, String> {
    match activity() {
        Some((a, _)) => Ok(a),
        None => Ok(get()?.app_context.clone()),
    }
}

/// Registers the running activity.
///
/// # Safety
/// `activity` must be a valid JNI reference to the activity (android-activity's
/// `AndroidApp::activity_as_ptr`), valid for this call.
pub(crate) unsafe fn set_activity(activity: *mut std::ffi::c_void) -> Result<bool, String> {
    let obj = JObject::from_raw(activity.cast());
    let (global, is_openrig) = with_env(|env, j| {
        let is_openrig = env.is_instance_of(&obj, class(&j.activity_class))?;
        Ok((env.new_global_ref(&obj)?, is_openrig))
    })?;
    *ACTIVITY.write().unwrap_or_else(|e| e.into_inner()) = Some((global, is_openrig));
    Ok(is_openrig)
}

fn init() -> Result<Jvm, String> {
    let ctx = ndk_context::android_context();
    // SAFETY: ndk-context holds the process's JavaVM and the Application, valid for the life of the
    // process once android-activity has started.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    let jvm = load_classes(&mut env, ctx.context(), &vm)?;
    drop(env);
    Ok(jvm)
}

/// Loads core's classes through the app's class loader and registers their natives.
fn load_classes(env: &mut JNIEnv, app_context: *mut std::ffi::c_void, vm: &JavaVM) -> Result<Jvm, String> {
    // SAFETY: ndk-context's Application reference, valid for the life of the process.
    let app = unsafe { JObject::from_raw(app_context.cast()) };
    let r = (|| {
        let loader = env.call_method(&app, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let mut load = |name: &str| -> Result<GlobalRef, jni::errors::Error> {
            let jname = env.new_string(name)?;
            let class = env
                .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&jname)])?
                .l()?;
            env.new_global_ref(class)
        };
        let activity_class = load(ACTIVITY_CLASS)?;
        let documents = load(DOCUMENTS_CLASS)?;
        let platform = load(PLATFORM_CLASS)?;
        let files = load(FILES_CLASS)?;
        let http = load(HTTP_CLASS)?;
        // Optional: an APK built with older core Java lacks them, and only what they do is off.
        let installer = load(INSTALLER_CLASS);
        let window = load(WINDOW_CLASS);
        let prompt = load(PROMPT_CLASS);
        let share = load(SHARE_CLASS);
        let motion = load(MOTION_CLASS);
        let vault = load(VAULT_CLASS);
        let links = load(LINKS_CLASS);
        let mut optional = |name: &str, r: Result<GlobalRef, jni::errors::Error>, off: &str| match r {
            Ok(c) => Some(c),
            Err(e) => {
                let e = jerr(env, e);
                log::warn!("{name} isn't in the APK, so {off} are off: {e}");
                None
            }
        };
        let installer = optional(INSTALLER_CLASS, installer, "in-app updates");
        let window = optional(WINDOW_CLASS, window, "window insets from Java, orientation, immersive mode and haptics");
        let prompt = optional(PROMPT_CLASS, prompt, "native text prompts");
        let share = optional(SHARE_CLASS, share, "sharing and files opened with the app");
        let motion = optional(MOTION_CLASS, motion, "tilt readings");
        let vault = optional(VAULT_CLASS, vault, "sealed secrets (platform::vault)");
        let links = optional(LINKS_CLASS, links, "links into the app");

        #[cfg_attr(not(feature = "files"), allow(unused_mut))]
        let mut activity_natives = vec![NativeMethod {
            name: "nativeBack".into(),
            sig: "()V".into(),
            fn_ptr: super::back::native_back as *mut std::ffi::c_void,
        }];
        #[cfg(feature = "files")]
        activity_natives.push(NativeMethod {
            name: "nativeFileResult".into(),
            sig: "(JI[Ljava/lang/String;Ljava/lang/String;)V".into(),
            fn_ptr: super::files::native_file_result as *mut std::ffi::c_void,
        });
        env.register_native_methods(class(&activity_class), &activity_natives)?;
        env.register_native_methods(
            class(&http),
            &[NativeMethod {
                name: "nativeProgress".into(),
                sig: "(JJJ)Z".into(),
                fn_ptr: super::http::native_progress as *mut std::ffi::c_void,
            }],
        )?;
        if let Some(installer) = &installer {
            env.register_native_methods(
            class(installer),
            &[
                NativeMethod {
                    name: "nativeInstallStatus".into(),
                    sig: "(ILjava/lang/String;)V".into(),
                    fn_ptr: super::installer::native_install_status as *mut std::ffi::c_void,
                },
                NativeMethod {
                    name: "nativeResumed".into(),
                    sig: "()V".into(),
                    fn_ptr: super::installer::native_resumed as *mut std::ffi::c_void,
                },
            ],
            )?;
        }
        let native = |name: &str, sig: &str, f: *mut std::ffi::c_void| NativeMethod { name: name.into(), sig: sig.into(), fn_ptr: f };
        if let Some(c) = &window {
            env.register_native_methods(class(c), &[native("nativeInsets", "(IIII)V", super::insets::native_insets as *mut _)])?;
        }
        if let Some(c) = &prompt {
            env.register_native_methods(class(c), &[native("nativePromptResult", "(JLjava/lang/String;)V", super::prompt::native_result as *mut _)])?;
        }
        #[cfg(feature = "files")]
        if let Some(c) = &share {
            env.register_native_methods(class(c), &[native("nativeOpened", "(Ljava/lang/String;Ljava/lang/String;)V", super::files::native_opened as *mut _)])?;
        }
        if let Some(c) = &motion {
            env.register_native_methods(class(c), &[native("nativeTilt", "(FFJ)V", super::motion::native_tilt as *mut _)])?;
        }
        if let Some(c) = &links {
            env.register_native_methods(class(c), &[native("nativeLink", "(Ljava/lang/String;)V", super::links::native_link as *mut _)])?;
        }
        // Java calls the natives only once they're registered.
        env.call_static_method(class(&activity_class), "nativesReady", "(Z)V", &[JValue::Bool(cfg!(feature = "files") as u8)])?;
        if let Some(installer) = &installer {
            env.call_static_method(class(installer), "nativesReady", "()V", &[])?;
        }
        if let Some(c) = &window {
            env.call_static_method(class(c), "nativesReady", "()V", &[])?;
        }
        if let Some(c) = &links {
            env.call_static_method(class(c), "nativesReady", "()V", &[])?;
        }
        // SAFETY: the same JavaVM pointer ndk-context holds, valid for the life of the process.
        let vm = unsafe { JavaVM::from_raw(vm.get_java_vm_pointer()) }?;
        Ok::<_, jni::errors::Error>(Jvm {
            vm,
            app_context: env.new_global_ref(&app)?,
            activity_class,
            documents,
            platform,
            files,
            http,
            installer,
            window,
            prompt,
            share,
            motion,
            vault,
            links,
        })
    })();
    r.map_err(|e| format!("OpenRig core's Java helpers ({ACTIVITY_CLASS} and co.): {}", jerr(env, e)))
}
