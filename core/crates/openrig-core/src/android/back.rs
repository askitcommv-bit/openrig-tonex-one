//! The Back button / gesture. `OpenRigActivity` catches it before the native side swallows it
//! (pre-IME on every Android, `OnBackInvokedCallback` where the system routes Back that way) and
//! calls [`native_back`]; the shell handles it in its next frame (close the top core modal, else
//! the app's `RigModule::on_back`, else [`to_background`]). The activity is never finished, so the
//! app and its device link keep running.

use jni::objects::{JClass, JValue};
use jni::JNIEnv;
use std::sync::atomic::{AtomicBool, Ordering};

static PENDING: AtomicBool = AtomicBool::new(false);

/// `OpenRigActivity.nativeBack`, on Android's main (Java UI) thread.
pub(crate) extern "system" fn native_back<'l>(_env: JNIEnv<'l>, _class: JClass<'l>) {
    let _ = std::panic::catch_unwind(|| {
        PENDING.store(true, Ordering::Release);
        crate::wake::wake();
    });
}

/// Whether Back was pressed since the last call.
pub(crate) fn take() -> bool {
    PENDING.swap(false, Ordering::AcqRel)
}

/// Sends the app to the background (`moveTaskToBack`, posted to Android's main thread), as Home
/// would: it keeps running.
pub(crate) fn to_background() {
    let Some((activity, _)) = super::jvm::activity() else { return };
    if let Err(e) = super::jvm::with_env(|env, j| {
        env.call_static_method(
            super::jvm::class(&j.activity_class),
            "toBackground",
            "(Landroid/app/Activity;)V",
            &[JValue::Object(activity.as_obj())],
        )?;
        Ok(())
    }) {
        log::warn!("Back: can't move to the background: {e}");
    }
}
