//! Firmware ↔ openrig-fx parity harness.
//!
//! Flow (`sh run.sh`): the `manifest` binary writes the stimuli and the case list to `out/`; the
//! firmware C reference (`c/`, built with gcc in WSL or Linux) renders every case to `out/ref/`;
//! `cargo test` renders the same cases through openrig-fx and requires the worst sample
//! difference to be at or below [`LIMIT_DB`].
//!
//! A case line: `name family sub p0 p1 p2 p3 stim [key=value ...]`.

pub mod cases;
pub mod run;
pub mod stim;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The parity limit: worst |C − Rust| over the whole render, in dBFS.
pub const LIMIT_DB: f32 = -100.0;
pub const BLOCK: usize = 48;

#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub fam: String,
    pub sub: u8,
    pub p: [u8; 4],
    pub stim: String,
    pub extra: Vec<(String, i32)>,
}

impl Case {
    pub fn new(name: impl Into<String>, fam: &str, sub: u8, p: [u8; 4], stim: &str) -> Self {
        Self { name: name.into(), fam: fam.into(), sub, p, stim: stim.into(), extra: vec![] }
    }

    pub fn with(mut self, key: &str, v: i32) -> Self {
        self.extra.push((key.into(), v));
        self
    }

    pub fn extra(&self, key: &str, def: i32) -> i32 {
        self.extra.iter().find(|(k, _)| k == key).map(|(_, v)| *v).unwrap_or(def)
    }

    /// Knob change event, the same rule as the C `case_knobs_at`.
    pub fn knobs_at(&self, blk: usize) -> (u8, [u8; 4]) {
        let chg = self.extra("chg", -1);
        let after = chg >= 0 && blk as i32 >= chg;
        if !after {
            return (self.sub, self.p);
        }
        let sub = self.extra("qsub", self.sub as i32) as u8;
        let q = ["q0", "q1", "q2", "q3"];
        let mut p = self.p;
        for k in 0..4 {
            p[k] = self.extra(q[k], self.p[k] as i32) as u8;
        }
        (sub, p)
    }

    pub fn line(&self) -> String {
        let mut s = format!(
            "{} {} {} {} {} {} {} {}",
            self.name, self.fam, self.sub, self.p[0], self.p[1], self.p[2], self.p[3], self.stim
        );
        for (k, v) in &self.extra {
            let _ = write!(s, " {k}={v}");
        }
        s
    }

    pub fn parse(line: &str) -> Option<Self> {
        let mut it = line.split_whitespace();
        let name = it.next()?.to_string();
        let fam = it.next()?.to_string();
        let sub = it.next()?.parse().ok()?;
        let mut p = [0u8; 4];
        for v in &mut p {
            *v = it.next()?.parse().ok()?;
        }
        let stim = it.next()?.to_string();
        let extra = it
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                Some((k.to_string(), v.parse().ok()?))
            })
            .collect();
        Some(Self { name, fam, sub, p, stim, extra })
    }
}

pub fn out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("out")
}

pub fn read_f32(path: &Path) -> std::io::Result<Vec<f32>> {
    let b = std::fs::read(path)?;
    Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

pub fn write_f32(path: &Path, v: &[f32]) -> std::io::Result<()> {
    let mut b = Vec::with_capacity(v.len() * 4);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    std::fs::write(path, b)
}

/// Splits interleaved stereo into whole 48-sample blocks.
pub fn deinterleave(v: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let frames = v.len() / 2 / BLOCK * BLOCK;
    let l = (0..frames).map(|i| v[2 * i]).collect();
    let r = (0..frames).map(|i| v[2 * i + 1]).collect();
    (l, r)
}

/// Worst |a − b| in dBFS (−inf when identical), and the sample index where it is.
pub fn worst_db(a: &[f32], b: &[f32]) -> (f32, usize) {
    let mut worst = 0.0f32;
    let mut at = 0;
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        let d = (x - y).abs();
        if !(d <= worst) {
            worst = if d.is_nan() { f32::INFINITY } else { d };
            at = i;
        }
    }
    (20.0 * worst.log10(), at)
}
