//! Logging to logcat (tag = product name) and panics to logcat and to `crash.log` in the app's
//! data folder, which the user can reach in the Files app (the app's own files) and send.

use std::io::Write;
use std::path::PathBuf;

/// `crash.log` is rotated to `crash.log.old` beyond this size.
const MAX_LOG_BYTES: u64 = 256 * 1024;

/// Starts logcat logging. Safe to call again (the first tag stays).
pub(crate) fn init_logging(tag: &str) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag(tag.replace('\0', "")),
    );
}

/// Panics go to logcat and are appended to `<data_dir>/crash.log`, with a backtrace.
pub(crate) fn install_panic_hook(product: String, version: String, data_dir: PathBuf) {
    let path = data_dir.join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let bt = std::backtrace::Backtrace::force_capture();
        log::error!("panic on thread '{name}': {info}\n{bt}");
        let entry = format!(
            "{} UTC  {product} v{version}  panic on thread '{name}': {info}\n{bt}\n\n",
            crate::auto_backup::utc_timestamp_compact()
        );
        append(&path, entry.as_bytes());
    }));
}

fn append(path: &PathBuf, bytes: &[u8]) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(bytes);
        let _ = f.sync_data();
    }
}
