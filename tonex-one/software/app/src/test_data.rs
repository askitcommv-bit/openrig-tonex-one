//! Tests never see or touch what the player saved: before the first of them runs, this program's
//! per-user data folder is an empty one in the temp folder.
//!
//! The test runner starts its threads before any code of ours, and a test that forgets to ask for a
//! folder is the very one that writes to the real one. So this runs before `main`, from the list of
//! functions every platform calls when a program starts.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

#[used]
#[cfg_attr(windows, link_section = ".CRT$XCU")]
#[cfg_attr(target_vendor = "apple", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(not(any(windows, target_vendor = "apple")), link_section = ".init_array")]
static BEFORE_MAIN: extern "C" fn() = use_own_folder;

extern "C" fn use_own_folder() {
    openrig_core::store::use_empty_data_root(&folder_name());
}

/// One per test program, so runs of two checkouts don't empty each other's, and a next run cleans up
/// after the last.
fn folder_name() -> String {
    let mut hash = DefaultHasher::new();
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("?")).hash(&mut hash);
    format!("openrig-tests-{:016x}", hash.finish())
}

#[test]
fn tests_never_use_the_players_folder() {
    let ours = std::env::temp_dir().join(folder_name());
    for dir in [pod_store::base_data_dir(), pod_store::legacy_data_dir(), openrig_core::store::data_dir_for("openrig/tonex-one")] {
        assert!(dir.starts_with(&ours), "{}", dir.display());
    }
}
