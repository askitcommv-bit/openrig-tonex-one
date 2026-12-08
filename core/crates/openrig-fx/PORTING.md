# Porting a firmware DSP family to openrig-fx

openrig-fx plays the OpenRig pedal's effects on a PC. Each family is a Rust port of one firmware C
module, and it must sound the same: the parity harness (`tonex-one/nam-a2/parity`) renders the same
input through the firmware C (built on x86-64 with gcc in WSL) and the Rust port, and every case
must agree to **−100 dBFS or better**. Most families come out bit-exact (−inf dBFS), as `gate` does.

Firmware source: `tonex-one/nam-a2/fw/` (in your worktree: `<wt>/tonex-one/nam-a2/fw/`). The harness
builds whatever firmware your worktree has, so the port matches that commit.

## Files you own (one family, nothing else)

| What | Where |
|---|---|
| The port | `core/crates/openrig-fx/src/dsp/<family>.rs` (stub exists) |
| C runner | `tonex-one/nam-a2/parity/c/fam_<fam>.c` (new file, `int run_<fam>(...)`; see `fam_gate.c`) |
| Cases | `tonex-one/nam-a2/parity/src/cases/<fam>.rs` (stub exists) |
| Rust runner | `tonex-one/nam-a2/parity/src/run/<fam>.rs` (stub exists) |

Module names: the Rust module for the firmware's `mod` family is `modulation` (`mod` is a keyword),
and amp sims are `dsp::amp_sim` with the harness family name `amp`. Shared files (`math.rs`,
`block.rs`, `dsp/mod.rs`, `run/mod.rs`, `cases/mod.rs`, `c/gen.c`, `c/harness.h`, `c/build.sh`) are
not yours: if you really need a change there, say so in your report instead of editing.
Family-private helpers go in your family file; if another family needs one of your helpers, make
it `pub` there.

## The shape of a family

```rust
pub struct Drive { /* the firmware's per-slot state for this family, plus its buffers */ }
impl Drive {
    pub fn new() -> Self;          // allocates every buffer it will ever use
    pub fn reset(&mut self);       // what fx_reset_slot_state / fx_reset_state does for it
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, /* its settings */, ctx: &BlockCtx);
}
```

- **One instance = one block.** The firmware shares memory between slots (two Delay/Reverb/Pitch
  instances, the Mod 1 / Rotary pools, the 21 000-sample internal delay line). In Rust every
  instance owns its memory, so any number of blocks of a type work. Where the firmware has an
  SDRAM path and an internal path (Delay), port the SDRAM path: it is what a pedal with SDRAM runs.
- **Per-preset globals become arguments.** Firmware globals like `g_fx_tone` (`ToneCfg`),
  `g_eq_ext` (`EqExtCfg`), `g_eq_cut` (`EqCut`), the gate sidechain and `g_time_lvl` are passed in
  (`block.rs` has the types; `BlockCtx` carries the per-step ones). Cache derived coefficients in
  the instance and recompute only when the setting changes (compare with a cached copy).
- **Nothing allocates in `process`.** No `Vec::push`, `Box`, `String`, formatting or locks. Fixed
  arrays or `Vec`s sized in `new()`. Also no panics on the audio path: index with masks the way the
  C does.
- **Trails** (Delay, Reverb): `process` takes `ctx.input_en` (false = let the tail ring out with no
  input) and the family exposes `has_tail()` and `request_clear()` like the firmware.

## Exactness rules (this is what makes it bit-exact)

- Keep the C operation order and grouping exactly. `a + b * c` stays `a + b * c`: never `mul_add`,
  never reassociate, never "simplify" constants (`x * (1.0 / 127.0)` stays that, not `x / 127.0`).
- `f32` everywhere the C uses `float`. Literal constants copied digit for digit.
- Integer phases and indices: `u32` with `wrapping_add` / `wrapping_sub` / `wrapping_mul`, masks as
  in C. `(int32_t)u` is `u as i32`; float→int casts are `as` (same as C for in-range values; C
  truncates toward zero, so does Rust).
- Use `math.rs`: `fast_tanh`, `fast_exp2`, `fast_log2`, `db_to_lin_approx`, `one_pole_alpha`,
  `f_to_q15` / `q15_to_f` (int16 lines), `fxs_st` / `fxs_ld` (half-float lines, `half::f16`, same
  round-to-nearest-even as GCC `_Float16`), `lfo_sin_approx`, `read_q15_catmull`.
- The harness runs with flush-to-zero on both sides (`math::enable_ftz`), like the pedal.
- If the C reads uninitialised or out-of-range memory somewhere, match what it does on the pedal
  (zeroed state) and note it in your report.

## Parity cases

`src/cases/<fam>.rs` returns `Vec<Case>`. Use `super::sweep(fam, &[(sub, default_knobs)...],
stims, stim)` for the standard sweep (every sub-model at its defaults on several stimuli, each knob
at 0/32/64/96/127, a knob change half-way), then add targeted cases: every special value a knob has
(Off positions, tempo steps, 127 = "max" behaviours), extras (`.with("key", value)`, read in C
with `extra_int` and in Rust with `c.extra`), stereo input, the `hot` stimulus for saturation, and
long tails for time effects. Stimuli: `guitar`, `sweep`, `stereo`, `impulse`, `hot` (`src/stim.rs`).

The C runner starts each case from a fresh state (`fx_reset_state()` and the family's own reset),
sets the globals the case asks for, then calls the firmware's public `fx_process_*` /
`amp_sim_process` / `cab_ir_process` / `comp_process` per 48-sample block. Use only public firmware
functions (the firmware objects are linked, not included); never edit the firmware.

## Running

```sh
cd <wt>/tonex-one/nam-a2/parity
PARITY_FILTER=<fam> sh run.sh      # manifest -> C reference in WSL (kali-linux gcc) -> Rust compare
cargo test -p openrig-fx            # in <wt>/core: the crate's own unit tests
```

Done means: every case of your family passes (the run prints the worst dBFS), `cargo test` and
`cargo clippy -p openrig-fx` are clean in core, and your work is committed on your branches.
