//! Writes out/stim/*.f32 and out/cases.txt.
fn main() -> std::io::Result<()> {
    let out = openrig_fx_parity::out_dir();
    std::fs::create_dir_all(out.join("stim"))?;
    std::fs::create_dir_all(out.join("ref"))?;
    for (name, v) in openrig_fx_parity::stim::all() {
        openrig_fx_parity::write_f32(&out.join("stim").join(format!("{name}.f32")), &v)?;
    }
    let cases = openrig_fx_parity::cases::all();
    let mut s = String::from("# name family sub p0 p1 p2 p3 stim [key=value ...]\n");
    for c in &cases {
        s.push_str(&c.line());
        s.push('\n');
    }
    std::fs::write(out.join("cases.txt"), s)?;
    println!("manifest: {} cases", cases.len());
    Ok(())
}
