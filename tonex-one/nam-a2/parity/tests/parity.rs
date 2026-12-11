//! Renders every case through openrig-fx and compares it with the firmware reference.
//! Run `sh run.sh` (it builds the reference first). PARITY_FILTER=<substring> limits the cases.

use openrig_fx_parity::*;

#[test]
fn firmware_parity() {
    openrig_fx::math::enable_ftz();
    let out = out_dir();
    let list = std::fs::read_to_string(out.join("cases.txt")).expect("run `sh run.sh` first");
    let filter = std::env::var("PARITY_FILTER").unwrap_or_default();
    let (mut ok, mut bad, mut missing) = (0, Vec::new(), Vec::new());
    let mut worst_overall = f32::NEG_INFINITY;
    for line in list.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let c = Case::parse(line).expect("case line");
        if !filter.is_empty() && !c.name.contains(&filter) {
            continue;
        }
        let Some(run) = run::runner(&c.fam) else {
            missing.push(c.name.clone());
            continue;
        };
        let Ok(reference) = read_f32(&out.join("ref").join(format!("{}.f32", c.name))) else {
            missing.push(c.name.clone());
            continue;
        };
        let stim = read_f32(&out.join("stim").join(format!("{}.f32", c.stim))).unwrap();
        let (il, ir) = deinterleave(&stim);
        let (mut ol, mut or) = (vec![0f32; il.len()], vec![0f32; ir.len()]);
        run(&c, &il, &ir, &mut ol, &mut or);
        let (rl, rr) = deinterleave(&reference);
        let (dl, al) = worst_db(&rl, &ol);
        let (dr, ar) = worst_db(&rr, &or);
        let (d, at) = if dl >= dr { (dl, al) } else { (dr, ar) };
        worst_overall = worst_overall.max(d);
        if d <= LIMIT_DB {
            ok += 1;
        } else {
            bad.push(format!("{:<40} {:>8.1} dBFS at sample {}", c.name, d, at));
        }
    }
    println!("parity: {ok} ok, {} over {LIMIT_DB} dBFS, {} without reference/runner; worst {worst_overall:.1} dBFS", bad.len(), missing.len());
    for b in &bad {
        println!("  FAIL {b}");
    }
    if !missing.is_empty() {
        println!("  missing: {}", missing.join(", "));
    }
    assert!(bad.is_empty(), "{} cases over the parity limit", bad.len());
    assert!(missing.is_empty(), "{} cases have no reference or runner", missing.len());
}
