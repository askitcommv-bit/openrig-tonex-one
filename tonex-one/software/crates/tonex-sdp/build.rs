use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_CYBT_BLE_CENTRAL").is_none() {
        return;
    }
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let rel_paths = [
        "../../assets/firmware/openrig_cybt.hcd",
        "../../assets/firmware/tonex_one_plus_cybt.bin",
        "../../assets/firmware/tonex_one_plus_cybt.cold.bin",
    ];
    for rel in rel_paths {
        println!("cargo:rerun-if-changed={rel}");
    }
    let hcd = manifest_dir.join(rel_paths[0]);
    let fw_bin = manifest_dir.join(rel_paths[1]);
    let cold_bin = manifest_dir.join(rel_paths[2]);

    let missing: Vec<_> = [&hcd, &fw_bin, &cold_bin]
        .into_iter()
        .filter(|p| !p.is_file())
        .map(|p| p.display().to_string())
        .collect();
    if !missing.is_empty() {
        eprintln!(
            "error: feature `cybt-ble-central` requires locally built TONEX ONE+ BLE Central artifacts:\n  {}\n\n\
             Build them locally first (see tonex-one/nam-a2/fw/cybt/README.md):\n\
               1. python tonex-one/nam-a2/fw/cybt/build_cybt.py --sdk-dir <path-to-cybt-sdk>\n\
               2. python tonex-one/nam-a2/fw/build_and_boot.py --board tonex-one-plus --cybt-central --build-only",
            missing.join("\n  ")
        );
        std::process::exit(1);
    }

    let cold = std::fs::read(&cold_bin).expect("read tonex_one_plus_cybt.cold.bin");
    const MARKER: &[u8] = b"OR_CYBT_CENTRAL";
    if !cold.windows(MARKER.len()).any(|w| w == MARKER) {
        eprintln!(
            "error: {} was not built with `--cybt-central` (missing OR_CYBT_CENTRAL marker).\n\
             Rebuild with: python tonex-one/nam-a2/fw/build_and_boot.py --board tonex-one-plus --cybt-central --build-only",
            cold_bin.display()
        );
        std::process::exit(1);
    }
}
