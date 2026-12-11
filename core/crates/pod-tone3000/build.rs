//! Refuses to compile anything but a publishable key into the app.
//!
//! `TONE3000_PUBLISHABLE_KEY` is baked in by `key::built_in()`. A secret key (or a typo) there
//! would ship inside a public binary, so the build stops before this crate compiles it in. The
//! key itself is never printed. Unset or empty is fine: plain source builds carry no key.

#[allow(dead_code)]
#[path = "src/key.rs"]
mod key;

fn main() {
    println!("cargo:rerun-if-env-changed={}", key::ENV);
    println!("cargo:rerun-if-changed=src/key.rs");
    let Some(value) = std::env::var_os(key::ENV) else { return };
    let value = value.to_string_lossy();
    if value.trim().is_empty() {
        return;
    }
    if let Err(e) = key::check(&value) {
        eprintln!("error: {} is set but can't be baked into the app: {e}", key::ENV);
        eprintln!("       Set it to the TONE3000 publishable key (t3k_pub_...) or unset it.");
        std::process::exit(1);
    }
}
