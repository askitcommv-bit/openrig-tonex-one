//! Looper (firmware `looper.c` + `loop_eq.h`, fw v1.3.46): three stereo loops recorded after the
//! whole chain and mixed back in after it.
//!
//! What it does, as on the pedal:
//! - Three loops share one 16-bit stereo pool, used in order. Clearing gives memory back only for
//!   the last loop recorded; all of it comes back when all three are empty.
//! - The first loop recorded while all are empty sets the cycle. Loops 2 and 3 close on the
//!   nearest whole multiple of it (at least one): close early and recording carries on to it,
//!   close late and the take is trimmed back with a crossfade of the extra into the loop's head.
//! - The 8 ms after the closing press (the live continuation) is baked into the loop's first
//!   8 ms on the first pass, so every wrap is seamless.
//! - Each loop has a record level, a playback level and a playback-only Bass / Mid / Treble
//!   ([`tone`]). Play / Mute and level moves are smoothed (1/96 per sample).
//! - Record / Play / Mute, Stop and Clear per loop and for all loops; the footswitch (tap, 1 s
//!   take-back, 1..3 s clear, double-tap stop all, 3 s tuner); knobs with pickup.
//! - Each loop can play backwards and / or at half speed ([`LoopMode`], ops 14 / 15, v1.3.46),
//!   switched any time without a gap: half speed reads every frame twice, the second time halfway
//!   to the next; reverse steps back through the same baked seam and restarts from the end. Modes
//!   wait for the seam bake and are kept per loop, also across a clear. With ALT held in Looper
//!   mode, Bass sets the selected loop's direction and Mid its speed ([`LooperCmd::AltTurn`]).
//! - There is no overdub: layering is done with the three loops.
//!
//! # Threads
//!
//! [`Looper::new`] (off the audio thread) allocates and touches the whole pool and returns the
//! [`Looper`], which the audio thread owns, and a [`LooperHandle`] for the UI:
//! - commands go through a lock-free single-producer queue ([`LooperHandle::send`]) and are
//!   applied at the start of the next 1 ms block, in order;
//! - [`LooperReader::snapshot`] reads the state the audio thread publishes after every block
//!   (seqlock: never torn, never blocks the audio thread);
//! - [`LooperReader::take_peaks`] returns each loop's peak since the last call (firmware
//!   `looper_take_peaks`);
//! - [`LooperReader::export_loop`] / [`LooperReader::export_mix`] copy audio out on the calling
//!   thread straight from the shared pool, checked by a per-loop epoch; [`wav`] writes the files;
//! - footswitch results the looper can't act on itself (open / close the tuner, toggle bypass)
//!   come back as [`LooperEvent`]s ([`LooperHandle::poll_event`]).
//!
//! Nothing on the audio path allocates, locks or panics.
//!
//! # Tuner mute (engine call order)
//!
//! On the pedal (`dsp.c` `process_48_frames`) the tuner runs on the dry input first; then, with
//! the tuner on and "mute while tuning" set, the block outputs silence and returns **before the
//! chain and before `looper_sample`**: the loops pause (positions freeze, a recording stops
//! growing) and carry on where they were when the tuner closes. Delay / Reverb tails freeze too.
//! The engine does, per block:
//!
//! ```text
//! if tuner.active() { tuner.process(ctx.dry); }
//! if tuner.active() && tuner_mute {
//!     looper.process_muted(&mut l, &mut r, mode);   // writes the block; skip the chain
//! } else {
//!     /* chain, bypass, volume */
//!     looper.process(&mut l, &mut r);                 // after the chain, before the limiter
//!     /* output limiter */
//! }
//! ```
//!
//! [`TunerMuteMode::PauseLoops`] (default) is the pedal: silence, loops frozen.
//! [`TunerMuteMode::KeepLoopsPlaying`] (PC setting): the live signal is muted, loop playback goes
//! on (and should go through the output limiter), a recording loop pauses. Commands and the
//! footswitch clock run in both.

// Firmware shapes kept on purpose: literal constants digit for digit, C-style clamps and loops.
#![allow(clippy::excessive_precision, clippy::approx_constant, clippy::needless_range_loop, clippy::manual_clamp)]

use std::sync::atomic::{fence, AtomicU32, Ordering};
use std::sync::Arc;

use crate::math::Buf;

/// Loops per looper.
pub const LOOPS: usize = 3;
/// The fourth selection: every loop at once (`SEL_ALL`).
pub const ALL_LOOPS: u8 = 3;
/// Five minutes of stereo at 48 kHz: the PC pool, shared by the three loops (57.6 MB).
pub const POOL_FRAMES_5MIN: u32 = 5 * 60 * 48_000;
/// The firmware refuses a pool under one second (`looper_init`).
pub const MIN_POOL_FRAMES: u32 = 48_000;
/// The footswitch / double-tap clock: 100 Hz, one tick per 10 blocks, starting here
/// (the firmware's `g_last_press == 0` means "never pressed", so a tick is never 0).
pub const TICK_BASE: u32 = 1000;
/// Stomp hold ticks (100 Hz) at which the hold action (tuner / bypass) fires on release.
pub const HOLD_ACTION_TICKS: u32 = 300;

const XFD_N: u32 = 384; // 8 ms seam crossfade
const EDGE_N: u32 = 192; // 4 ms edge fade when stopping into Muted before the seam was baked
const BLOCKS_PER_TICK: u32 = 10;
const CMD_QUEUE: usize = 256;
const EVENT_QUEUE: usize = 16;

// ------------------------------------------------------------------------------------------------
// Loop tone (loop_eq.h)
// ------------------------------------------------------------------------------------------------

/// Per-loop playback tone (firmware `loop_eq.h`, v1.3.41): Bass = low shelf 120 Hz, Mid = peak
/// 800 Hz Q 0.7, Treble = high shelf 3.5 kHz, each -12..+12 dB, CC 64 = flat. RBJ biquads in
/// transposed direct form II at 48 kHz, applied to playback only.
pub mod tone {
    pub const BANDS: usize = 3;
    /// A band value that leaves the loop as recorded.
    pub const FLAT_CC: u8 = 64;

    const K_SIN: [f32; BANDS] = [0.015707317, 0.104528463, 0.442288690];
    const K_COS: [f32; BANDS] = [0.999876632, 0.994521895, 0.896872742];
    const MID_Q: f32 = 0.7;

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Coef {
        pub b0: f32,
        pub b1: f32,
        pub b2: f32,
        pub a1: f32,
        pub a2: f32,
    }

    const UNITY: Coef = Coef { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    /// The three bands' coefficients (`leq_t`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct LoopEq {
        pub c: [Coef; BANDS],
        /// Every band at 0 dB: playback skips the filters.
        pub flat: bool,
    }

    impl Default for LoopEq {
        fn default() -> Self {
            design(&[FLAT_CC; BANDS])
        }
    }

    /// Filter state per band and channel (`leq_state_t`).
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct LoopEqState {
        pub s: [[[f32; 2]; 2]; BANDS],
    }

    /// 0..127 → -12..+12 dB (64 = 0 dB).
    pub fn cc_db(cc: u8) -> f32 {
        let v = (cc & 0x7F) as i32 - 64;
        if v <= 0 {
            v as f32 * (12.0 / 64.0)
        } else {
            v as f32 * (12.0 / 63.0)
        }
    }

    /// 2^x for |x| <= 4 (`leq_exp2`).
    pub fn exp2(x: f32) -> f32 {
        let mut n = x as i32;
        if n as f32 > x {
            n -= 1;
        }
        let f = x - n as f32;
        let mut p = 0.99999977
            + f * (0.69315676 + f * (0.24013177 + f * (0.05587644 + f * (0.00894063 + f * 0.00189439))));
        while n > 0 {
            p *= 2.0;
            n -= 1;
        }
        while n < 0 {
            p *= 0.5;
            n += 1;
        }
        p
    }

    fn pow10(db: f32, k: f32) -> f32 {
        exp2(db * (3.32192809 / k))
    }

    fn norm(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Coef {
        let inv = 1.0 / a0;
        Coef { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv }
    }

    /// Coefficients for the three bands set to `cc` (`leq_design`).
    pub fn design(cc: &[u8; BANDS]) -> LoopEq {
        let mut q = LoopEq { c: [UNITY; BANDS], flat: true };
        for b in 0..BANDS {
            if cc[b] & 0x7F == FLAT_CC {
                q.c[b] = UNITY;
                continue;
            }
            q.flat = false;
            let db = cc_db(cc[b]);
            let a = pow10(db, 40.0);
            let sa = pow10(db, 80.0);
            let sn = K_SIN[b];
            let cs = K_COS[b];
            q.c[b] = if b == 1 {
                let al = sn / (2.0 * MID_Q);
                norm(1.0 + al * a, -2.0 * cs, 1.0 - al * a, 1.0 + al / a, -2.0 * cs, 1.0 - al / a)
            } else {
                let al2 = sn * 1.41421356 * sa;
                let ap = a + 1.0;
                let am = a - 1.0;
                if b == 0 {
                    norm(
                        a * (ap - am * cs + al2),
                        2.0 * a * (am - ap * cs),
                        a * (ap - am * cs - al2),
                        ap + am * cs + al2,
                        -2.0 * (am + ap * cs),
                        ap + am * cs - al2,
                    )
                } else {
                    norm(
                        a * (ap + am * cs + al2),
                        -2.0 * a * (am + ap * cs),
                        a * (ap + am * cs - al2),
                        ap - am * cs + al2,
                        2.0 * (am - ap * cs),
                        ap - am * cs - al2,
                    )
                }
            };
        }
        q
    }

    #[inline(always)]
    fn tick(c: &Coef, s: &mut [f32; 2], x: f32) -> f32 {
        let y = c.b0 * x + s[0];
        s[0] = c.b1 * x - c.a1 * y + s[1];
        s[1] = c.b2 * x - c.a2 * y;
        y
    }

    /// One stereo frame through the three bands (call only when `!q.flat`).
    #[inline(always)]
    pub fn run(q: &LoopEq, z: &mut LoopEqState, l: &mut f32, r: &mut f32) {
        let mut xl = *l;
        let mut xr = *r;
        for b in 0..BANDS {
            let [zl, zr] = &mut z.s[b];
            xl = tick(&q.c[b], zl, xl);
            xr = tick(&q.c[b], zr, xr);
        }
        *l = xl;
        *r = xr;
    }
}

use tone::{LoopEq, LoopEqState, BANDS, FLAT_CC};

// ------------------------------------------------------------------------------------------------
// Lock-free single-producer / single-consumer queue
// ------------------------------------------------------------------------------------------------

/// A bounded lock-free single-producer / single-consumer queue of `Copy` values. Neither side
/// allocates, blocks or spins. One producer and one consumer: wrap the producer in a mutex on the
/// UI side if several threads send.
pub mod spsc {
    use std::cell::UnsafeCell;
    use std::mem::MaybeUninit;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Ring<T> {
        buf: Box<[UnsafeCell<MaybeUninit<T>>]>,
        mask: usize,
        /// Next slot to write (producer only).
        head: AtomicUsize,
        /// Next slot to read (consumer only).
        tail: AtomicUsize,
    }

    // A slot is touched by exactly one side at a time: the producer only writes slots the
    // consumer has released (head - tail < capacity), the consumer only reads published ones.
    unsafe impl<T: Send> Sync for Ring<T> {}
    unsafe impl<T: Send> Send for Ring<T> {}

    pub struct Producer<T> {
        ring: Arc<Ring<T>>,
    }

    pub struct Consumer<T> {
        ring: Arc<Ring<T>>,
    }

    /// A queue holding `capacity` values (rounded up to a power of two).
    pub fn channel<T: Copy + Send>(capacity: usize) -> (Producer<T>, Consumer<T>) {
        let cap = capacity.max(2).next_power_of_two();
        let buf = (0..cap).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect();
        let ring = Arc::new(Ring { buf, mask: cap - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) });
        (Producer { ring: ring.clone() }, Consumer { ring })
    }

    impl<T: Copy + Send> Producer<T> {
        /// Queues `v`, or hands it back when the queue is full.
        pub fn push(&mut self, v: T) -> Result<(), T> {
            let r = &*self.ring;
            let h = r.head.load(Ordering::Relaxed);
            let t = r.tail.load(Ordering::Acquire);
            if h.wrapping_sub(t) > r.mask {
                return Err(v);
            }
            unsafe { (*r.buf[h & r.mask].get()).write(v) };
            r.head.store(h.wrapping_add(1), Ordering::Release);
            Ok(())
        }
    }

    impl<T: Copy + Send> Consumer<T> {
        /// The oldest queued value, if any.
        pub fn pop(&mut self) -> Option<T> {
            let r = &*self.ring;
            let t = r.tail.load(Ordering::Relaxed);
            let h = r.head.load(Ordering::Acquire);
            if t == h {
                return None;
            }
            let v = unsafe { (*r.buf[t & r.mask].get()).assume_init() };
            r.tail.store(t.wrapping_add(1), Ordering::Release);
            Some(v)
        }
    }
}

use spsc::{Consumer, Producer};

// ------------------------------------------------------------------------------------------------
// Public types
// ------------------------------------------------------------------------------------------------

/// A loop's state (firmware `LOOP_EMPTY` .. `LOOP_MUTE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LoopState {
    #[default]
    Empty = 0,
    Recording = 1,
    Playing = 2,
    /// Running silently, in time.
    Muted = 3,
}

impl LoopState {
    pub fn from_u8(v: u8) -> Self {
        match v & 3 {
            1 => Self::Recording,
            2 => Self::Playing,
            3 => Self::Muted,
            _ => Self::Empty,
        }
    }
}

/// What a stomp hold of 3 s does on release (firmware `tuner_hold_en` + `stomp_hold_action`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HoldAction {
    /// Opens the tuner (default).
    #[default]
    Tuner = 0,
    /// Toggles bypass.
    Bypass = 1,
    /// No 3 s action: any hold ends as a looper release.
    Off = 2,
}

impl HoldAction {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Bypass,
            2 => Self::Off,
            _ => Self::Tuner,
        }
    }
}

/// What the engine does with the looper while the tuner mutes the output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TunerMuteMode {
    /// The pedal: silence, the loops pause and resume where they were.
    #[default]
    PauseLoops,
    /// PC setting: the live signal is muted, loop playback goes on, recording pauses.
    KeepLoopsPlaying,
}

/// A loop's playback mode (v1.3.46).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopMode {
    /// Plays backwards; restarts from its end.
    Reverse,
    /// Plays at half speed, an octave down: every frame twice, the second halfway to the next.
    HalfSpeed,
}

/// How a mode command sets the mode (the firmware's `b`: 0 off, 1 on, 2 flip).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModeSet {
    Off,
    On,
    /// Toggles it. With all loops: on for every loop unless all loops holding audio have it.
    Flip,
}

impl ModeSet {
    /// The firmware's `b`: 0 off, 1 on, 2 or more flip.
    pub fn from_b(b: u8) -> Self {
        match b {
            0 => Self::Off,
            1 => Self::On,
            _ => Self::Flip,
        }
    }
    pub fn b(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::On => 1,
            Self::Flip => 2,
        }
    }
}

/// Every looper entry point the firmware has. Loop numbers are `u8` with the firmware's rules:
/// 0..2 = loop 1..3, [`ALL_LOOPS`] = every loop; above that, see each command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LooperCmd {
    // --- `looper_cmd` ops (SysEx 0x0B, the onboard MIDI map, the app) ---
    /// Op 1: select loop 0..2 or all (as an ALT tap would; a recording loop left behind closes
    /// on the cycle grid). Above 3: ignored.
    Select(u8),
    /// Op 2: the stomp on the selected loop (after a stop-all: restart them all).
    Press,
    /// Op 3: clear the selected loop.
    ClearSelected,
    /// Op 4: stop all, the firmware's raw `stop_all` (a recording loop is left recording).
    StopAll,
    /// Op 5: playback level 0..127 of loop 0..2, all (3), or the selected loop (> 3).
    Level { lp: u8, cc: u8 },
    /// Op 6: state request. A no-op here: the snapshot is always current.
    StateRequest,
    /// Op 7: stop loop 0..2 (a recording closes where it is and stays muted), all (3), or the
    /// selected loop (> 3).
    Stop(u8),
    /// Op 8: record level 0..127, loop as for [`LooperCmd::Level`].
    InputLevel { lp: u8, cc: u8 },
    /// Op 9: select loop 0..2 / all and tap the stomp on it (two quick taps: stop all).
    /// Above 3: ignored.
    Tap(u8),
    /// Op 10: clear loop 0..2, all (3), or the selected loop (> 3).
    Clear(u8),
    /// Ops 11..13: Bass / Mid / Treble (`band` 0..2) 0..127 (64 = flat), loop as for
    /// [`LooperCmd::Level`].
    Tone { lp: u8, band: u8, cc: u8 },
    /// Op 14: play loop `lp` backwards (v1.3.46), loop as for [`LooperCmd::Level`]. Kept per
    /// loop (also across a clear); takes effect once the loop's seam is baked.
    Reverse { lp: u8, set: ModeSet },
    /// Op 15: play loop `lp` at half speed (v1.3.46), as for [`LooperCmd::Reverse`].
    HalfSpeed { lp: u8, set: ModeSet },

    // --- the pedal's controls in Looper mode (pedal_ui.c) ---
    /// ALT tap: loop 1 → 2 → 3 → all → loop 1.
    SelectNext,
    /// Bass / Mid / Treble knob at `pos` 0..1: the selected loop's band, with pickup (all: every
    /// loop holding audio moves by the same amount).
    ToneKnob { band: u8, pos: f32 },
    /// Volume knob at `pos` 0..1: the selected loop's playback level, with pickup.
    VolumeKnob { pos: f32 },
    /// ALT pressed in Looper mode with Bass and Mid at these positions (`looper_alt_begin`).
    AltBegin { bass: f32, mid: f32 },
    /// ALT held, Bass (`knob` 0) or Mid (1) at `pos`: turned back by 8 % of its travel, the
    /// selected loop goes reverse / half speed; turned up, forward / normal speed. The knob's tone
    /// pickup only learns the move (`looper_alt_turn`).
    AltTurn { knob: u8, pos: f32 },
    /// The footswitch goes down. The looper times the hold on its own 100 Hz clock.
    StompDown,
    /// The footswitch comes up: a looper release, or the 3 s hold action ([`LooperEvent`]).
    StompUp,

    // --- raw footswitch entry points (what StompDown / StompUp drive) ---
    /// `looper_stomp_press(now)`.
    StompPress,
    /// `looper_stomp_hold(ticks)`.
    StompHold { ticks: u32 },
    /// `looper_stomp_release(ticks)`.
    StompRelease { ticks: u32 },
    /// `looper_stomp_to_tuner()`: the hold reached the tuner.
    StompToTuner,

    // --- configuration ---
    /// What a 3 s stomp hold does.
    SetHoldAction(HoldAction),
    /// The tuner is on: the stomp only closes it (pedal_ui).
    SetTunerActive(bool),
}

impl LooperCmd {
    /// The SysEx / MIDI op numbering (`looper_cmd(op, a, b)`), ops 1..15.
    pub fn from_op(op: u8, a: u8, b: u8) -> Option<Self> {
        Some(match op {
            1 => Self::Select(a),
            2 => Self::Press,
            3 => Self::ClearSelected,
            4 => Self::StopAll,
            5 => Self::Level { lp: a, cc: b },
            6 => Self::StateRequest,
            7 => Self::Stop(a),
            8 => Self::InputLevel { lp: a, cc: b },
            9 => Self::Tap(a),
            10 => Self::Clear(a),
            11..=13 => Self::Tone { lp: a, band: op - 11, cc: b },
            14 => Self::Reverse { lp: a, set: ModeSet::from_b(b) },
            15 => Self::HalfSpeed { lp: a, set: ModeSet::from_b(b) },
            _ => return None,
        })
    }
}

/// Footswitch results for the engine / UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LooperEvent {
    /// A 3 s hold opened the tuner (the looper already counts it as on).
    TunerOn,
    /// A stomp release closed the tuner (the looper already counts it as off).
    TunerOff,
    /// A 3 s hold with [`HoldAction::Bypass`]: toggle bypass.
    ToggleBypass,
}

/// One loop in a [`LooperSnapshot`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoopSnapshot {
    pub state: LoopState,
    /// Playback level 0..127 and its exact value 0..1 (knobs move it below 1/127).
    pub level_cc: u8,
    pub level: f32,
    /// Record level 0..127.
    pub in_cc: u8,
    /// Bass / Mid / Treble 0..127, [`tone::FLAT_CC`] = flat.
    pub tone_cc: [u8; BANDS],
    /// Frame index of the loop in the pool, its length and play position in frames (while
    /// recording: the frames recorded so far).
    pub start: u32,
    pub length: u32,
    pub pos: u32,
    /// Recording that closes by itself at this length (0 = none).
    pub close_at: u32,
    /// Playing before the last stop-all (it restarts with the others).
    pub was_on: bool,
    /// Plays backwards / at half speed (v1.3.46; set on an empty loop too, kept across a clear).
    pub reverse: bool,
    pub half_speed: bool,
    /// Half speed: the next sample is the in-between one (halfway to the next frame).
    pub half_step: bool,
    /// Its audio can be exported now (not recording, not baking its seam).
    pub exportable: bool,
}

impl LoopSnapshot {
    /// Length in tenths of a second, as the firmware's state reply.
    pub fn tenths(&self) -> u16 {
        (self.length / 4800).min(16383) as u16
    }
    pub fn seconds(&self) -> f32 {
        self.length as f32 / 48_000.0
    }
}

/// The looper's state after a block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LooperSnapshot {
    /// The pool is allocated (`looper_ready`).
    pub ready: bool,
    /// 0..2, or [`ALL_LOOPS`].
    pub selected: u8,
    /// Stopped together: the next tap restarts them from the top.
    pub restart: bool,
    /// A hold has passed 1 s: a release now clears (the selected loop's light blinks red).
    pub clear_armed: bool,
    /// Cycle length in frames (0 = none yet).
    pub cycle: u32,
    pub used: u32,
    pub pool_frames: u32,
    pub tuner_active: bool,
    pub hold_action: HoldAction,
    /// The footswitch is down, and for how many 100 Hz ticks.
    pub stomp_down: bool,
    pub hold_ticks: u32,
    /// Blocks processed (the publish counter).
    pub blocks: u32,
    pub loops: [LoopSnapshot; LOOPS],
}

impl LooperSnapshot {
    /// Memory used, percent (as the firmware's state reply).
    pub fn mem_pct(&self) -> u8 {
        if self.pool_frames == 0 {
            return 0;
        }
        ((self.used as u64 * 100 / self.pool_frames as u64).min(127)) as u8
    }

    /// The hold has reached the 3 s action: releasing now opens the tuner (or toggles bypass).
    pub fn hold_reached(&self) -> Option<HoldAction> {
        let on = self.stomp_down && !self.tuner_active && self.hold_ticks >= HOLD_ACTION_TICKS;
        (on && self.hold_action != HoldAction::Off).then_some(self.hold_action)
    }

    /// `looper_mode_on`: 1 if loop `lp` (0..2) has `mode`; [`ALL_LOOPS`]: 2 if every loop holding
    /// audio has it, 1 if some do, 0 if none. A controller light for loop 0..2 is lit at 1, for
    /// all loops at 2.
    pub fn mode_on(&self, lp: u8, mode: LoopMode) -> u8 {
        let has = |l: &LoopSnapshot| match mode {
            LoopMode::Reverse => l.reverse,
            LoopMode::HalfSpeed => l.half_speed,
        };
        if lp == ALL_LOOPS {
            let held = self.loops.iter().filter(|l| l.state != LoopState::Empty);
            let n = held.clone().count();
            let with = held.filter(|l| has(l)).count();
            return if with == 0 { 0 } else if with == n { 2 } else { 1 };
        }
        self.loops.get(lp as usize).map_or(0, |l| has(l) as u8)
    }

    /// Any loop recording or playing (`looper_loop_on(3)`).
    pub fn any_playing(&self) -> bool {
        self.loops.iter().any(|l| matches!(l.state, LoopState::Playing | LoopState::Recording))
    }
}

/// Why an export did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportError {
    NotReady,
    NoSuchLoop,
    Empty,
    /// Recording, baking its seam, or being written over: try again later.
    Busy,
    /// The "as heard" mix has no audible loop.
    NothingPlaying,
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotReady => "the looper has no memory",
            Self::NoSuchLoop => "no such loop",
            Self::Empty => "the loop is empty",
            Self::Busy => "the loop is recording or changing; try again",
            Self::NothingPlaying => "no loop is playing",
        })
    }
}

impl std::error::Error for ExportError {}

/// What [`LooperReader::export_loop`] copied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoopExport {
    pub frames: u32,
    pub snapshot: LoopSnapshot,
}

/// What [`LooperReader::export_mix`] rendered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixExport {
    pub frames: u32,
    /// The loops in the mix.
    pub loops: [bool; LOOPS],
    /// The loop whose start is frame 0 of the file (the longest).
    pub reference: usize,
}

// ------------------------------------------------------------------------------------------------
// Shared state (audio thread writes, any thread reads)
// ------------------------------------------------------------------------------------------------

const LOOP_WORDS: usize = 7;
const SNAP_WORDS: usize = 6 + LOOPS * LOOP_WORDS;

struct Shared {
    /// The pool: one packed stereo frame per word (L low 16 bits, R high), written only by the
    /// audio thread. Relaxed atomics compile to plain loads / stores.
    pool: Box<[AtomicU32]>,
    seq: AtomicU32,
    snap: [AtomicU32; SNAP_WORDS],
    peaks: [AtomicU32; LOOPS],
    /// Per loop: odd while its audio may change (recording, seam bake, written over); even and
    /// bumped each time it settles, with its region in `region`.
    epoch: [AtomicU32; LOOPS],
    region: [[AtomicU32; 2]; LOOPS],
}

impl Shared {
    fn write_snapshot(&self, w: &[u32; SNAP_WORDS]) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (a, v) in self.snap.iter().zip(w) {
            a.store(*v, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    fn read_snapshot(&self) -> [u32; SNAP_WORDS] {
        let mut w = [0u32; SNAP_WORDS];
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 0 {
                for (v, a) in w.iter_mut().zip(&self.snap) {
                    *v = a.load(Ordering::Relaxed);
                }
                fence(Ordering::Acquire);
                if self.seq.load(Ordering::Relaxed) == s1 {
                    return w;
                }
            }
            std::hint::spin_loop();
        }
    }
}

#[inline(always)]
fn pack(l: i16, r: i16) -> u32 {
    (l as u16 as u32) | ((r as u16 as u32) << 16)
}

#[inline(always)]
fn unpack(v: u32) -> (i16, i16) {
    (v as u16 as i16, (v >> 16) as u16 as i16)
}

fn encode(s: &LooperSnapshot) -> [u32; SNAP_WORDS] {
    let mut w = [0u32; SNAP_WORDS];
    w[0] = s.ready as u32
        | (s.restart as u32) << 1
        | (s.clear_armed as u32) << 2
        | (s.tuner_active as u32) << 3
        | (s.stomp_down as u32) << 4
        | (s.selected as u32) << 8
        | (s.hold_action as u32) << 16;
    w[1] = s.cycle;
    w[2] = s.used;
    w[3] = s.pool_frames;
    w[4] = s.hold_ticks;
    w[5] = s.blocks;
    for (i, l) in s.loops.iter().enumerate() {
        let o = 6 + i * LOOP_WORDS;
        w[o] = l.state as u32
            | (l.level_cc as u32) << 8
            | (l.in_cc as u32) << 16
            | (l.was_on as u32) << 24
            | (l.exportable as u32) << 25
            | (l.reverse as u32) << 26
            | (l.half_speed as u32) << 27
            | (l.half_step as u32) << 28;
        w[o + 1] = l.tone_cc[0] as u32 | (l.tone_cc[1] as u32) << 8 | (l.tone_cc[2] as u32) << 16;
        w[o + 2] = l.level.to_bits();
        w[o + 3] = l.start;
        w[o + 4] = l.length;
        w[o + 5] = l.pos;
        w[o + 6] = l.close_at;
    }
    w
}

fn decode(w: &[u32; SNAP_WORDS]) -> LooperSnapshot {
    let mut s = LooperSnapshot {
        ready: w[0] & 1 != 0,
        restart: w[0] & 2 != 0,
        clear_armed: w[0] & 4 != 0,
        tuner_active: w[0] & 8 != 0,
        stomp_down: w[0] & 16 != 0,
        selected: (w[0] >> 8) as u8,
        hold_action: HoldAction::from_u8((w[0] >> 16) as u8),
        cycle: w[1],
        used: w[2],
        pool_frames: w[3],
        hold_ticks: w[4],
        blocks: w[5],
        loops: [LoopSnapshot::default(); LOOPS],
    };
    for (i, l) in s.loops.iter_mut().enumerate() {
        let o = 6 + i * LOOP_WORDS;
        *l = LoopSnapshot {
            state: LoopState::from_u8(w[o] as u8),
            level_cc: (w[o] >> 8) as u8,
            in_cc: (w[o] >> 16) as u8,
            was_on: (w[o] >> 24) & 1 != 0,
            exportable: (w[o] >> 25) & 1 != 0,
            reverse: (w[o] >> 26) & 1 != 0,
            half_speed: (w[o] >> 27) & 1 != 0,
            half_step: (w[o] >> 28) & 1 != 0,
            tone_cc: [w[o + 1] as u8, (w[o + 1] >> 8) as u8, (w[o + 1] >> 16) as u8],
            level: f32::from_bits(w[o + 2]),
            start: w[o + 3],
            length: w[o + 4],
            pos: w[o + 5],
            close_at: w[o + 6],
        };
    }
    s
}

// ------------------------------------------------------------------------------------------------
// The looper (audio thread)
// ------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Loop {
    state: LoopState,
    level_cc: u8,
    in_cc: u8,
    level: f32,
    in_level: f32,
    /// Smoothed playback gain (Play <-> Mute and level changes).
    gain: f32,
    start: u32,
    length: u32,
    pos: u32,
    close_at: u32,
    tail_xfd: u16,
    tail_xfd_len: u16,
    peak: f32,
    was_on: bool,
    /// Plays backwards (v1.3.46).
    rev: bool,
    /// Plays at half speed, an octave down (v1.3.46).
    half: bool,
    /// Half speed: on the in-between frame.
    sub: bool,
    tone_cc: [u8; BANDS],
    tone: [f32; BANDS],
    eq: LoopEq,
    eqz: LoopEqState,
}

impl Loop {
    fn init() -> Self {
        Self {
            state: LoopState::Empty,
            level_cc: 127,
            in_cc: 127,
            level: 1.0,
            in_level: 1.0,
            gain: 0.0,
            start: 0,
            length: 0,
            pos: 0,
            close_at: 0,
            tail_xfd: 0,
            tail_xfd_len: 0,
            peak: 0.0,
            was_on: false,
            rev: false,
            half: false,
            sub: false,
            tone_cc: [FLAT_CC; BANDS],
            tone: [FLAT_CC as f32 * (1.0 / 127.0); BANDS],
            eq: tone::design(&[FLAT_CC; BANDS]),
            eqz: LoopEqState::default(),
        }
    }
}

/// A physical knob setting a stored value without a jump (`pickup_t`).
#[derive(Clone, Copy, Debug)]
struct Pickup {
    /// Last reading; < 0 = not read yet.
    last: f32,
    /// Has met the stored value and now sets it.
    caught: bool,
}

const PICKUP_INIT: Pickup = Pickup { last: -1.0, caught: false };

#[inline(always)]
fn clamp01(x: f32) -> f32 {
    if x < 0.0 {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

#[inline(always)]
fn looper_abs(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

/// float → int16 with the firmware's 32767 scale and clamp (`looper_q15`). `as` saturates like
/// the pedal's VCVT (NaN → 0).
#[inline(always)]
fn looper_q15(x: f32) -> i16 {
    let s = (x * 32767.0) as i32;
    s.clamp(-32768, 32767) as i16
}

/// C1 cubic ramp 0 → 1 (`smoothstep_u`).
#[inline(always)]
fn smoothstep_u(k: u32, n: u32) -> f32 {
    if n == 0 || k >= n {
        return 1.0;
    }
    let t = k as f32 * (1.0 / n as f32);
    t * t * (3.0 - 2.0 * t)
}

/// The value (0..1) a knob turned to `pos` gives a setting stored at `stored`, or < 0 for none
/// (`pickup_move`).
fn pickup_move(k: &mut Pickup, pos: f32, stored: f32) -> f32 {
    let prev = k.last;
    k.last = pos;
    let d = pos - prev;
    if prev < 0.0 || d > 0.15 || d < -0.15 {
        return -1.0;
    }
    if k.caught {
        return pos;
    }
    if (prev - stored) * (pos - stored) <= 0.0 {
        k.caught = true;
        return pos;
    }
    let v = if d > 0.0 {
        stored + d * (1.0 - stored) / (1.0 - prev)
    } else if d < 0.0 {
        stored + d * stored / prev
    } else {
        return -1.0;
    };
    let v = clamp01(v);
    if v - pos < 0.004 && pos - v < 0.004 {
        k.caught = true;
    }
    v
}

/// Internal state the parity harness compares (not part of the API).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LooperProbe {
    pub gain: [f32; LOOPS],
    pub tone: [[f32; BANDS]; LOOPS],
    pub defer: u8,
    pub from: u8,
    pub took_back: bool,
    pub last_press: u32,
    pub tail_xfd: [u16; LOOPS],
    pub tail_xfd_len: [u16; LOOPS],
    pub rev: [bool; LOOPS],
    pub half: [bool; LOOPS],
    pub sub: [bool; LOOPS],
    pub alt_anchor: [f32; 2],
}

/// The looper. Owned by the audio thread; see the module docs.
pub struct Looper {
    sh: Arc<Shared>,
    cmd_rx: Consumer<LooperCmd>,
    ev_tx: Producer<LooperEvent>,
    pool_frames: u32,
    used: u32,
    cycle: u32,
    loops: [Loop; LOOPS],
    sel: u8,
    ready: bool,
    restart: bool,
    from: LoopState,
    took_back: bool,
    clear_arm: bool,
    /// 1 = unmute on a short release, 2 = restart on a short release, 3 = play all on release.
    defer: u8,
    last_press: u32,
    pick: [Pickup; BANDS],
    pick_vol: Pickup,
    /// ALT held: where Bass / Mid were at the last mode step (< 0 = never; the firmware never
    /// clears them, see `alt_begin`).
    alt_anchor: [f32; 2],
    // pedal_ui's Looper-mode footswitch, on the looper's own clock
    blocks: u32,
    stomp_down: bool,
    hold_ticks: u32,
    tuner_active: bool,
    hold_action: HoldAction,
    // export epochs: what each loop's epoch says now
    exp_stable: [bool; LOOPS],
    exp_region: [(u32, u32); LOOPS],
}

impl Looper {
    /// A looper with a pool of `pool_frames` stereo frames ([`POOL_FRAMES_5MIN`] on the PC), and
    /// the UI's handle. Call off the audio thread: it allocates the pool and writes every page,
    /// so recording never faults a page in. Under [`MIN_POOL_FRAMES`] (0 included) the looper is
    /// not ready and ignores commands, as the firmware without SDRAM.
    pub fn new(pool_frames: u32) -> (Looper, LooperHandle) {
        let ready = pool_frames >= MIN_POOL_FRAMES;
        let n = if ready { pool_frames as usize } else { 0 };
        let pool: Box<[AtomicU32]> = (0..n).map(|_| AtomicU32::new(0)).collect();
        let sh = Arc::new(Shared {
            pool,
            seq: AtomicU32::new(0),
            snap: std::array::from_fn(|_| AtomicU32::new(0)),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            epoch: std::array::from_fn(|_| AtomicU32::new(0)),
            region: std::array::from_fn(|_| [AtomicU32::new(0), AtomicU32::new(0)]),
        });
        let (cmd_tx, cmd_rx) = spsc::channel(CMD_QUEUE);
        let (ev_tx, ev_rx) = spsc::channel(EVENT_QUEUE);
        let lp = Looper {
            sh: sh.clone(),
            cmd_rx,
            ev_tx,
            pool_frames: n as u32,
            used: 0,
            cycle: 0,
            loops: [Loop::init(); LOOPS],
            sel: 0,
            ready,
            restart: false,
            from: LoopState::Empty,
            took_back: false,
            clear_arm: false,
            defer: 0,
            last_press: 0,
            pick: [PICKUP_INIT; BANDS],
            pick_vol: PICKUP_INIT,
            alt_anchor: [-1.0; 2],
            blocks: 0,
            stomp_down: false,
            hold_ticks: 0,
            tuner_active: false,
            hold_action: HoldAction::Tuner,
            exp_stable: [true; LOOPS],
            exp_region: [(0, 0); LOOPS],
        };
        lp.publish();
        let handle = LooperHandle { reader: LooperReader { sh }, cmd_tx, ev_rx };
        (lp, handle)
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The 100 Hz tick of the current block.
    pub fn tick(&self) -> u32 {
        TICK_BASE.wrapping_add(self.blocks / BLOCKS_PER_TICK)
    }

    /// One block after the chain: applies queued commands, records the live block and mixes the
    /// loops in.
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf) {
        self.begin_block();
        for i in 0..l.len() {
            self.sample(&mut l[i], &mut r[i], false);
        }
        self.end_block();
    }

    /// One block while the tuner mutes the output; writes the whole block (see the module docs).
    pub fn process_muted(&mut self, l: &mut Buf, r: &mut Buf, mode: TunerMuteMode) {
        self.begin_block();
        l.fill(0.0);
        r.fill(0.0);
        if mode == TunerMuteMode::KeepLoopsPlaying {
            for i in 0..l.len() {
                self.sample(&mut l[i], &mut r[i], true);
            }
        }
        self.end_block();
    }

    /// Applies one command now (audio thread). [`LooperHandle::send`] queues them instead.
    pub fn apply(&mut self, c: LooperCmd) {
        let now = self.tick();
        match c {
            LooperCmd::Select(a) => self.cmd(1, a, 0, now),
            LooperCmd::Press => self.cmd(2, 0, 0, now),
            LooperCmd::ClearSelected => self.cmd(3, 0, 0, now),
            LooperCmd::StopAll => self.cmd(4, 0, 0, now),
            LooperCmd::Level { lp, cc } => self.cmd(5, lp, cc, now),
            LooperCmd::StateRequest => self.cmd(6, 0, 0, now),
            LooperCmd::Stop(a) => self.cmd(7, a, 0, now),
            LooperCmd::InputLevel { lp, cc } => self.cmd(8, lp, cc, now),
            LooperCmd::Tap(a) => self.cmd(9, a, 0, now),
            LooperCmd::Clear(a) => self.cmd(10, a, 0, now),
            LooperCmd::Tone { lp, band, cc } => {
                if band < 3 {
                    self.cmd(11 + band, lp, cc, now)
                }
            }
            LooperCmd::Reverse { lp, set } => self.cmd(14, lp, set.b(), now),
            LooperCmd::HalfSpeed { lp, set } => self.cmd(15, lp, set.b(), now),
            LooperCmd::AltBegin { bass, mid } => self.alt_begin(bass, mid),
            LooperCmd::AltTurn { knob, pos } => {
                self.alt_turn(knob as i32, pos);
            }
            LooperCmd::SelectNext => self.select_next(),
            LooperCmd::ToneKnob { band, pos } => self.tone_knob(band as usize, pos),
            LooperCmd::VolumeKnob { pos } => self.sel_knob(pos),
            LooperCmd::StompDown => self.stomp_down(now),
            LooperCmd::StompUp => self.stomp_up(),
            LooperCmd::StompPress => self.stomp_press(now),
            LooperCmd::StompHold { ticks } => self.stomp_hold(ticks),
            LooperCmd::StompRelease { ticks } => self.stomp_release(ticks),
            LooperCmd::StompToTuner => self.stomp_to_tuner(),
            LooperCmd::SetHoldAction(a) => self.hold_action = a,
            LooperCmd::SetTunerActive(on) => self.tuner_active = on,
        }
    }

    /// The tuner is on (engine side). While it is, the stomp only closes it.
    pub fn set_tuner_active(&mut self, on: bool) {
        self.tuner_active = on;
    }

    #[doc(hidden)]
    pub fn probe(&self) -> LooperProbe {
        LooperProbe {
            gain: std::array::from_fn(|i| self.loops[i].gain),
            tone: std::array::from_fn(|i| self.loops[i].tone),
            defer: self.defer,
            from: self.from as u8,
            took_back: self.took_back,
            last_press: self.last_press,
            tail_xfd: std::array::from_fn(|i| self.loops[i].tail_xfd),
            tail_xfd_len: std::array::from_fn(|i| self.loops[i].tail_xfd_len),
            rev: std::array::from_fn(|i| self.loops[i].rev),
            half: std::array::from_fn(|i| self.loops[i].half),
            sub: std::array::from_fn(|i| self.loops[i].sub),
            alt_anchor: self.alt_anchor,
        }
    }

    // --- block frame ------------------------------------------------------------------------

    fn begin_block(&mut self) {
        // pedal_ui's 100 Hz tick: a held stomp counts up and reaches the looper.
        if self.stomp_down && self.blocks.is_multiple_of(BLOCKS_PER_TICK) && self.hold_ticks < 0xFFFF {
            self.hold_ticks += 1;
            if !self.tuner_active {
                self.stomp_hold(self.hold_ticks);
            }
        }
        while let Some(c) = self.cmd_rx.pop() {
            self.apply(c);
        }
        // Before any sample writes the pool, flag every loop whose audio may change.
        self.sync_export();
    }

    fn end_block(&mut self) {
        self.sync_export();
        for i in 0..LOOPS {
            let p = self.loops[i].peak;
            self.sh.peaks[i].fetch_max(p.to_bits(), Ordering::Relaxed);
            self.loops[i].peak = 0.0;
        }
        self.publish();
        self.blocks = self.blocks.wrapping_add(1);
    }

    fn reset_peak(&mut self, i: usize) {
        self.loops[i].peak = 0.0;
        self.sh.peaks[i].store(0, Ordering::Relaxed);
    }

    /// A loop's audio is stable when it is empty, or playing / muted with its seam baked and no
    /// recording writing over its region (the firmware's stop-all bug can leave one there).
    fn loop_stable(&self, k: usize) -> bool {
        let lk = &self.loops[k];
        match lk.state {
            LoopState::Empty => true,
            LoopState::Recording => false,
            LoopState::Playing | LoopState::Muted => {
                if lk.tail_xfd_len > 0 {
                    return false;
                }
                let end = lk.start + lk.length;
                !self.loops.iter().enumerate().any(|(j, lj)| {
                    j != k && lj.state == LoopState::Recording && end > lj.start
                })
            }
        }
    }

    fn sync_export(&mut self) {
        for k in 0..LOOPS {
            let st = self.loop_stable(k);
            let lk = &self.loops[k];
            let region = if lk.state == LoopState::Empty { (0, 0) } else { (lk.start, lk.length) };
            let ep = &self.sh.epoch[k];
            if !st {
                if self.exp_stable[k] {
                    ep.store(ep.load(Ordering::Relaxed).wrapping_add(1), Ordering::Relaxed);
                    fence(Ordering::Release);
                    self.exp_stable[k] = false;
                }
            } else if !self.exp_stable[k] || self.exp_region[k] != region {
                let e = ep.load(Ordering::Relaxed);
                if e & 1 == 0 {
                    // stable before with another region: pass through odd
                    ep.store(e.wrapping_add(1), Ordering::Relaxed);
                    fence(Ordering::Release);
                }
                self.sh.region[k][0].store(region.0, Ordering::Relaxed);
                self.sh.region[k][1].store(region.1, Ordering::Relaxed);
                ep.store((e | 1).wrapping_add(1), Ordering::Release);
                self.exp_stable[k] = true;
                self.exp_region[k] = region;
            }
        }
    }

    fn snapshot_now(&self) -> LooperSnapshot {
        LooperSnapshot {
            ready: self.ready,
            selected: self.sel,
            restart: self.restart,
            clear_armed: self.clear_arm,
            cycle: self.cycle,
            used: self.used,
            pool_frames: self.pool_frames,
            tuner_active: self.tuner_active,
            hold_action: self.hold_action,
            stomp_down: self.stomp_down,
            hold_ticks: self.hold_ticks,
            blocks: self.blocks,
            loops: std::array::from_fn(|i| {
                let l = &self.loops[i];
                LoopSnapshot {
                    state: l.state,
                    level_cc: l.level_cc,
                    level: l.level,
                    in_cc: l.in_cc,
                    tone_cc: l.tone_cc,
                    start: l.start,
                    length: l.length,
                    pos: l.pos,
                    close_at: l.close_at,
                    was_on: l.was_on,
                    reverse: l.rev,
                    half_speed: l.half,
                    half_step: l.sub,
                    exportable: self.exp_stable[i] && l.state != LoopState::Empty,
                }
            }),
        }
    }

    fn publish(&self) {
        self.sh.write_snapshot(&encode(&self.snapshot_now()));
    }

    // --- pool -------------------------------------------------------------------------------

    #[inline(always)]
    fn ld(&self, frame: u32) -> (i16, i16) {
        match self.sh.pool.get(frame as usize) {
            Some(a) => unpack(a.load(Ordering::Relaxed)),
            None => (0, 0),
        }
    }

    #[inline(always)]
    fn st(&self, frame: u32, l: i16, r: i16) {
        if let Some(a) = self.sh.pool.get(frame as usize) {
            a.store(pack(l, r), Ordering::Relaxed);
        }
    }

    // --- looper_sample ------------------------------------------------------------------------

    #[inline(always)]
    fn sample(&mut self, l: &mut f32, r: &mut f32, live_muted: bool) {
        if !self.ready {
            return;
        }
        let (in_l, in_r) = if live_muted { (0.0, 0.0) } else { (*l, *r) };
        let mut add_l = 0.0f32;
        let mut add_r = 0.0f32;
        for i in 0..LOOPS {
            if self.loops[i].state == LoopState::Recording {
                if live_muted {
                    continue; // KeepLoopsPlaying: recording pauses
                }
                let lp = &mut self.loops[i];
                let rl = in_l * lp.in_level;
                let rr = in_r * lp.in_level;
                let mut p_rec = looper_abs(rl);
                let pr = looper_abs(rr);
                if pr > p_rec {
                    p_rec = pr;
                }
                if p_rec > lp.peak {
                    lp.peak = p_rec;
                }
                if lp.start + lp.length < self.pool_frames {
                    let p = lp.start + lp.length;
                    lp.length += 1;
                    self.st(p, looper_q15(rl), looper_q15(rr));
                }
                let lp = &self.loops[i];
                if lp.close_at != 0 && lp.length >= lp.close_at {
                    self.finish_rec(i, lp.close_at);
                } else if lp.start + lp.length >= self.pool_frames {
                    let n = match lp.length.checked_div(self.cycle) {
                        Some(q) => q * self.cycle,
                        None => lp.length,
                    };
                    self.finish_rec(i, n);
                }
                continue;
            }
            let lp = &self.loops[i];
            if lp.length == 0 || (lp.state != LoopState::Playing && lp.state != LoopState::Muted) {
                continue;
            }
            let frame = lp.start + lp.pos;
            let (pl, pr) = self.ld(frame);
            // Reverse / half speed wait until the seam is baked (the first 8 ms after recording).
            let moded = lp.tail_xfd_len == 0;
            let mut next = if lp.pos + 1 < lp.length { lp.pos + 1 } else { 0 };
            if moded && lp.rev {
                next = if lp.pos != 0 { lp.pos - 1 } else { lp.length - 1 };
            }
            let between = (moded && lp.half && lp.sub).then(|| self.ld(lp.start + next));
            let lp = &mut self.loops[i];
            let playing = lp.state == LoopState::Playing;
            let tgt = if playing { lp.level } else { 0.0 };
            lp.gain += (tgt - lp.gain) * (1.0 / 96.0);
            let mut sl = pl as f32 * (1.0 / 32768.0);
            let mut sr = pr as f32 * (1.0 / 32768.0);
            if let Some((nl, nr)) = between {
                // half speed: the frame halfway to the next one
                sl = 0.5 * (sl + nl as f32 * (1.0 / 32768.0));
                sr = 0.5 * (sr + nr as f32 * (1.0 / 32768.0));
            }
            let mut out_l;
            let mut out_r;
            let mut bake = None;
            if lp.tail_xfd_len > 0 && playing {
                let k = lp.tail_xfd as u32;
                let w = smoothstep_u(k, lp.tail_xfd_len as u32);
                let iw = 1.0 - w;
                // Bake the live continuation into [0..tail_xfd_len) so every wrap is seamless.
                let bl = iw * (in_l * lp.in_level) + w * sl;
                let br = iw * (in_r * lp.in_level) + w * sr;
                bake = Some((looper_q15(bl), looper_q15(br)));
                // Pass 1: the live signal is already playing at unity, so only w * old is added.
                out_l = (w * sl) * lp.gain;
                out_r = (w * sr) * lp.gain;
                lp.tail_xfd += 1;
                if lp.tail_xfd >= lp.tail_xfd_len {
                    lp.tail_xfd_len = 0;
                }
            } else {
                out_l = sl * lp.gain;
                out_r = sr * lp.gain;
            }
            if !lp.eq.flat {
                tone::run(&lp.eq, &mut lp.eqz, &mut out_l, &mut out_r);
            }
            add_l += out_l;
            add_r += out_r;
            if playing {
                let mut p_out = looper_abs(out_l);
                let pr = looper_abs(out_r);
                if pr > p_out {
                    p_out = pr;
                }
                if p_out > lp.peak {
                    lp.peak = p_out;
                }
            }
            if moded && lp.half {
                lp.sub = !lp.sub;
            }
            if !(moded && lp.half && lp.sub) {
                lp.pos = next; // half speed: the in-between frame stays on this one
            }
            if let Some((bl, br)) = bake {
                self.st(frame, bl, br);
            }
        }
        *l = in_l + add_l;
        *r = in_r + add_r;
    }

    // --- recording ----------------------------------------------------------------------------

    fn any_audio(&self) -> bool {
        self.loops.iter().any(|l| l.state != LoopState::Empty && l.length > 0)
    }

    fn any_playing(&self) -> bool {
        self.loops.iter().any(|l| matches!(l.state, LoopState::Playing | LoopState::Recording))
    }

    fn reclaim_if_all_empty(&mut self) {
        if !self.any_audio() {
            self.used = 0;
            self.cycle = 0;
            self.restart = false;
        }
    }

    fn round_cycle(&self, n: u32) -> u32 {
        if self.cycle == 0 {
            return if n < 48 { 48 } else { n };
        }
        let mut q = (n + self.cycle / 2) / self.cycle;
        if q < 1 {
            q = 1;
        }
        let mut frames = q * self.cycle;
        let room = self.pool_frames - self.loops[self.sel as usize].start;
        if frames > room {
            frames = (room / self.cycle) * self.cycle;
            if frames < self.cycle {
                frames = 0;
            }
        }
        frames
    }

    /// 4 ms edge fades baked into the pool when a loop stops into Muted before its seam was
    /// baked (`looper_fade_edges`).
    fn fade_edges(&self, i: usize) {
        let lp = &self.loops[i];
        if !self.ready || lp.length < 16 {
            return;
        }
        let n = (lp.length / 4).min(EDGE_N);
        for k in 0..n {
            let w = smoothstep_u(k, n);
            let head = lp.start + k;
            let tail = lp.start + lp.length - 1 - k;
            let (hl, hr) = self.ld(head);
            self.st(head, (hl as f32 * w) as i16, (hr as f32 * w) as i16);
            let (tl, tr) = self.ld(tail);
            self.st(tail, (tl as f32 * w) as i16, (tr as f32 * w) as i16);
        }
    }

    fn start_rec(&mut self, i: usize) {
        if self.used >= self.pool_frames {
            return;
        }
        let used = self.used;
        let lp = &mut self.loops[i];
        lp.state = LoopState::Recording;
        lp.start = used;
        lp.length = 0;
        lp.pos = 0;
        lp.close_at = 0;
        lp.tail_xfd = 0;
        lp.tail_xfd_len = 0;
        lp.gain = 0.0;
        self.reset_peak(i);
    }

    fn finish_rec(&mut self, i: usize, length: u32) {
        if length < 48 {
            let lp = &mut self.loops[i];
            lp.state = LoopState::Empty;
            lp.length = 0;
            lp.tail_xfd = 0;
            lp.tail_xfd_len = 0;
            self.reset_peak(i);
            self.reclaim_if_all_empty();
            return;
        }
        let max_n = (length / 4).min(XFD_N);
        let lp = &mut self.loops[i];
        let recorded = lp.length;
        lp.length = length;
        lp.pos = 0;
        lp.close_at = 0;
        let start = lp.start;
        if start + length > self.used {
            self.used = start + length;
        }
        if self.cycle == 0 {
            self.cycle = length;
        }
        if recorded > length && self.ready && max_n >= 16 {
            // Closed late: crossfade the extra into the head, then play.
            let lp = &mut self.loops[i];
            lp.tail_xfd = 0;
            lp.tail_xfd_len = 0;
            let extra = recorded - length;
            let n = extra.min(max_n);
            for k in 0..n {
                let w = smoothstep_u(k, n);
                let iw = 1.0 - w;
                let dst = start + k;
                let src = start + length + k;
                let (sl, sr) = self.ld(src);
                let (dl, dr) = self.ld(dst);
                self.st(
                    dst,
                    (sl as f32 * iw + dl as f32 * w) as i16,
                    (sr as f32 * iw + dr as f32 * w) as i16,
                );
            }
            let lp = &mut self.loops[i];
            lp.pos = 0;
            lp.state = LoopState::Playing;
        } else {
            let lp = &mut self.loops[i];
            lp.tail_xfd = 0;
            lp.tail_xfd_len = max_n as u16;
            lp.state = LoopState::Playing;
        }
    }

    // --- transport ----------------------------------------------------------------------------

    fn stop_everything(&mut self) {
        for i in 0..LOOPS {
            if self.loops[i].state == LoopState::Recording {
                self.stop_one(i as i32);
            }
        }
        self.stop_all();
    }

    fn play_all(&mut self) {
        for l in &mut self.loops {
            l.was_on = true;
        }
        self.restart_all();
    }

    fn press_selected(&mut self) {
        if !self.ready {
            return;
        }
        if self.sel == ALL_LOOPS {
            if self.any_playing() {
                self.stop_everything();
            } else if self.any_audio() {
                self.play_all();
            }
            return;
        }
        let s = self.sel as usize;
        match self.loops[s].state {
            LoopState::Empty => self.start_rec(s),
            LoopState::Recording => {
                let target = self.round_cycle(self.loops[s].length);
                if target == 0 {
                    self.loops[s].state = LoopState::Empty;
                    self.reclaim_if_all_empty();
                } else if self.loops[s].length >= target {
                    self.finish_rec(s, target);
                } else {
                    self.loops[s].close_at = target;
                }
            }
            LoopState::Playing => self.loops[s].state = LoopState::Muted,
            LoopState::Muted => self.loops[s].state = LoopState::Playing,
        }
    }

    fn undo_press(&mut self) {
        if self.sel == ALL_LOOPS {
            return;
        }
        let s = self.sel as usize;
        let from = self.from;
        let st = self.loops[s].state;
        if from == LoopState::Empty && st == LoopState::Recording {
            let lp = &mut self.loops[s];
            lp.state = LoopState::Empty;
            lp.length = 0;
            lp.close_at = 0;
            self.reclaim_if_all_empty();
        } else if from == LoopState::Playing && st == LoopState::Muted {
            self.loops[s].state = LoopState::Playing;
        } else if from == LoopState::Muted && st == LoopState::Playing {
            self.loops[s].state = LoopState::Muted;
        }
    }

    fn clear_loop(&mut self, i: i32) {
        if i == ALL_LOOPS as i32 {
            for k in 0..LOOPS as i32 {
                self.clear_loop(k);
            }
            return;
        }
        if i < 0 || i >= LOOPS as i32 {
            return;
        }
        let i = i as usize;
        let lp = &mut self.loops[i];
        lp.state = LoopState::Empty;
        lp.length = 0;
        lp.pos = 0;
        lp.close_at = 0;
        lp.tail_xfd = 0;
        lp.tail_xfd_len = 0;
        lp.gain = 0.0;
        self.reset_peak(i);
        let mut top = 0;
        for l in &self.loops {
            if l.state != LoopState::Empty && l.start + l.length > top {
                top = l.start + l.length;
            }
        }
        self.used = top;
        self.reclaim_if_all_empty();
    }

    fn stop_all(&mut self) {
        for i in 0..LOOPS {
            let st = self.loops[i].state;
            self.loops[i].was_on = st == LoopState::Playing;
            if st == LoopState::Playing || st == LoopState::Muted {
                if self.loops[i].tail_xfd_len > 0 {
                    self.fade_edges(i);
                    self.loops[i].tail_xfd_len = 0;
                }
                // The gain ramps to 0 in sample() instead of a hard cut.
                self.loops[i].state = LoopState::Muted;
            }
        }
        self.restart = true;
    }

    fn restart_all(&mut self) {
        for l in &mut self.loops {
            if l.length == 0 || l.state == LoopState::Empty {
                continue;
            }
            l.pos = if l.rev { l.length - 1 } else { 0 }; // from the top as heard
            l.sub = false;
            l.gain = 0.0;
            l.state = if l.was_on { LoopState::Playing } else { LoopState::Muted };
        }
        self.restart = false;
    }

    fn press_now(&mut self) {
        self.defer = 0;
        if self.restart {
            self.restart_all();
            return;
        }
        self.press_selected();
    }

    fn stop_one(&mut self, mut i: i32) {
        if i < 0 || i > ALL_LOOPS as i32 {
            i = self.sel as i32;
        }
        if i == ALL_LOOPS as i32 {
            self.stop_everything();
            return;
        }
        let i = i as usize;
        match self.loops[i].state {
            LoopState::Recording => {
                let mut n = self.loops[i].length;
                if self.cycle != 0 && n >= self.cycle {
                    n = (n / self.cycle) * self.cycle;
                }
                if n >= 48 {
                    self.finish_rec(i, n);
                    if self.loops[i].tail_xfd_len > 0 {
                        self.fade_edges(i);
                        self.loops[i].tail_xfd_len = 0;
                    }
                    self.loops[i].state = LoopState::Muted;
                } else {
                    let lp = &mut self.loops[i];
                    lp.state = LoopState::Empty;
                    lp.length = 0;
                    lp.close_at = 0;
                    self.reclaim_if_all_empty();
                }
            }
            LoopState::Playing => self.loops[i].state = LoopState::Muted,
            _ => {}
        }
    }

    // --- footswitch ---------------------------------------------------------------------------

    fn stomp_press(&mut self, tick: u32) {
        if !self.ready {
            return;
        }
        if self.restart {
            // A hold must not play the stopped loops. A short release restarts them.
            self.defer = 2;
            self.from = LoopState::Muted;
            self.took_back = false;
            self.clear_arm = false;
            self.last_press = tick;
            return;
        }
        if self.sel == ALL_LOOPS {
            self.from = LoopState::Muted;
            self.took_back = false;
            self.clear_arm = false;
            self.last_press = tick;
            self.defer = 0;
            if self.any_playing() {
                self.stop_everything();
            } else if self.any_audio() {
                self.defer = 3;
            }
            return;
        }
        if self.last_press != 0
            && tick.wrapping_sub(self.last_press) <= 50
            && (self.from == LoopState::Playing || self.from == LoopState::Muted)
            && self.any_audio()
        {
            if self.defer == 1 {
                self.defer = 0;
            }
            self.undo_press();
            self.stop_all();
            self.from = LoopState::Empty;
            self.took_back = false;
            self.clear_arm = false;
            self.defer = 0;
            self.last_press = tick;
            return;
        }
        self.from = self.loops[self.sel as usize].state;
        self.took_back = false;
        self.clear_arm = false;
        self.last_press = tick;
        if self.from == LoopState::Muted {
            self.defer = 1;
            return;
        }
        self.defer = 0;
        self.press_selected();
    }

    fn stomp_hold(&mut self, ticks: u32) {
        if !self.ready || self.took_back || ticks < 100 {
            return;
        }
        if self.sel == ALL_LOOPS && !self.any_audio() {
            return;
        }
        if self.defer != 0 {
            self.defer = 0;
            self.took_back = true;
            self.clear_arm = true;
            return;
        }
        if self.from == LoopState::Recording {
            self.clear_arm = true;
            self.took_back = true;
            return;
        }
        if self.from == LoopState::Empty {
            self.undo_press();
        }
        // A mute from this press stays muted.
        self.took_back = true;
        self.clear_arm = true;
    }

    fn stomp_release(&mut self, ticks: u32) {
        if !self.ready {
            return;
        }
        if self.clear_arm && (100..300).contains(&ticks) {
            self.clear_loop(self.sel as i32);
        } else if ticks < 100 && self.defer == 1 {
            // defer 1 is only set with a single loop selected
            if let Some(l) = self.loops.get_mut(self.sel as usize) {
                l.state = LoopState::Playing;
            }
        } else if ticks < 100 && self.defer == 2 {
            self.restart_all();
        } else if ticks < 100 && self.defer == 3 {
            self.play_all();
        }
        self.defer = 0;
        self.clear_arm = false;
        self.took_back = false;
    }

    fn stomp_to_tuner(&mut self) {
        if (self.sel as usize) < LOOPS {
            let s = self.sel as usize;
            if self.from == LoopState::Playing && self.loops[s].state == LoopState::Muted {
                self.loops[s].state = LoopState::Playing;
            }
            if self.from == LoopState::Empty && self.loops[s].state == LoopState::Recording {
                self.undo_press();
            }
        }
        self.defer = 0;
        self.clear_arm = false;
        self.took_back = false;
    }

    /// pedal_ui: the stomp goes down in Looper mode.
    fn stomp_down(&mut self, now: u32) {
        if self.stomp_down {
            return;
        }
        self.stomp_down = true;
        self.hold_ticks = 0;
        if !self.tuner_active {
            self.stomp_press(now);
        }
    }

    /// pedal_ui: the stomp comes up in Looper mode.
    fn stomp_up(&mut self) {
        if !self.stomp_down {
            return;
        }
        self.stomp_down = false;
        let ticks = self.hold_ticks;
        if self.tuner_active {
            self.tuner_active = false;
            let _ = self.ev_tx.push(LooperEvent::TunerOff);
        } else if self.hold_action != HoldAction::Off && ticks >= HOLD_ACTION_TICKS {
            if self.hold_action == HoldAction::Bypass {
                // As run_3s_hold_action: bypass toggles and the looper hears no release.
                let _ = self.ev_tx.push(LooperEvent::ToggleBypass);
            } else {
                self.stomp_to_tuner();
                self.tuner_active = true;
                let _ = self.ev_tx.push(LooperEvent::TunerOn);
            }
        } else {
            self.stomp_release(ticks);
        }
    }

    fn tap_loop(&mut self, i: i32, now: u32) {
        if i < 0 || i > ALL_LOOPS as i32 {
            return;
        }
        self.select_loop(i as u8);
        self.stomp_press(now);
        self.stomp_release(0);
    }

    fn clear_one(&mut self, mut i: i32) {
        if i < 0 || i > ALL_LOOPS as i32 {
            i = self.sel as i32;
        }
        if i == self.sel as i32 {
            self.defer = 0;
            self.clear_arm = false;
            self.took_back = false;
        }
        self.clear_loop(i);
    }

    // --- selection, levels, tone ----------------------------------------------------------------

    fn select_loop(&mut self, i: u8) {
        if i > ALL_LOOPS || i == self.sel {
            return;
        }
        if (self.sel as usize) < LOOPS {
            let l = &self.loops[self.sel as usize];
            if l.state == LoopState::Recording && l.close_at == 0 {
                self.press_selected();
            }
        }
        self.defer = 0;
        self.clear_arm = false;
        self.took_back = false;
        self.last_press = 0;
        self.pick_vol.caught = false;
        for p in &mut self.pick {
            p.caught = false;
        }
        self.sel = i;
    }

    fn select_next(&mut self) {
        self.select_loop((self.sel + 1) % (ALL_LOOPS + 1));
    }

    fn set_level(&mut self, i: i32, cc: u8) {
        if i < 0 || i >= LOOPS as i32 {
            return;
        }
        let l = &mut self.loops[i as usize];
        l.level_cc = cc & 0x7F;
        l.level = (cc & 0x7F) as f32 * (1.0 / 127.0);
    }

    fn set_level_f(&mut self, i: usize, v: f32) {
        self.loops[i].level = v;
        self.loops[i].level_cc = (v * 127.0 + 0.5) as u8;
    }

    fn set_level_cmd(&mut self, i: i32, cc: u8) {
        if i == ALL_LOOPS as i32 {
            for k in 0..LOOPS as i32 {
                self.set_level_cmd(k, cc);
            }
            return;
        }
        if i < 0 || i >= LOOPS as i32 {
            return;
        }
        self.set_level(i, cc);
        if i == self.sel as i32 {
            self.pick_vol.caught = false;
        }
    }

    fn set_in_level(&mut self, i: i32, cc: u8) {
        if i == ALL_LOOPS as i32 {
            for k in 0..LOOPS as i32 {
                self.set_in_level(k, cc);
            }
            return;
        }
        if i < 0 || i >= LOOPS as i32 {
            return;
        }
        let l = &mut self.loops[i as usize];
        l.in_cc = cc & 0x7F;
        l.in_level = (cc & 0x7F) as f32 * (1.0 / 127.0);
    }

    /// Loop i's tone band set to t (0..1). A loop whose filters were bypassed starts from
    /// silence, not from old state (`put_tone`).
    fn put_tone(&mut self, i: usize, band: usize, t: f32) {
        let l = &mut self.loops[i];
        let cc = (t * 127.0 + 0.5) as u8;
        l.tone[band] = t;
        if l.tone_cc[band] == cc {
            return;
        }
        l.tone_cc[band] = cc;
        let q = tone::design(&l.tone_cc);
        if l.eq.flat && !q.flat {
            l.eqz = LoopEqState::default();
        }
        l.eq = q;
    }

    fn set_tone_cmd(&mut self, i: i32, band: i32, cc: u8) {
        if i == ALL_LOOPS as i32 {
            for k in 0..LOOPS as i32 {
                self.set_tone_cmd(k, band, cc);
            }
            return;
        }
        if i < 0 || i >= LOOPS as i32 || band < 0 || band >= BANDS as i32 {
            return;
        }
        self.put_tone(i as usize, band as usize, (cc & 0x7F) as f32 * (1.0 / 127.0));
        if i == self.sel as i32 {
            self.pick[band as usize].caught = false;
        }
    }

    /// Loop i's playback mode `which` (0 = reverse, 1 = half speed): b = 0 off, 1 on, 2 flip. With
    /// all loops, a flip turns it on for every loop unless all loops holding audio already have it
    /// (empty loops are set too: firmware `set_mode`).
    fn set_mode(&mut self, i: i32, which: i32, mut b: u8) {
        if !(0..=1).contains(&which) {
            return;
        }
        if i == ALL_LOOPS as i32 {
            if b >= 2 {
                b = if self.mode_on(ALL_LOOPS, which) == 2 { 0 } else { 1 };
            }
            for k in 0..LOOPS as i32 {
                self.set_mode(k, which, b);
            }
            return;
        }
        if i < 0 || i >= LOOPS as i32 {
            return;
        }
        let l = &mut self.loops[i as usize];
        let m = if which == 1 { l.half } else { l.rev };
        let v = if b >= 2 { !m } else { b != 0 };
        if which == 1 && v != m {
            l.sub = false;
        }
        if which == 1 {
            l.half = v;
        } else {
            l.rev = v;
        }
    }

    /// `looper_mode_on`: 1 if loop i has mode `which`; i = all: 2 if every loop holding audio has
    /// it, 1 if some do, 0 if none (or none holds audio).
    fn mode_on(&self, i: u8, which: i32) -> u8 {
        let has = |l: &Loop| if which == 1 { l.half } else { l.rev };
        if !(0..=1).contains(&which) {
            return 0;
        }
        if i == ALL_LOOPS {
            let (mut with, mut n) = (0, 0);
            for l in self.loops.iter().filter(|l| l.state != LoopState::Empty) {
                n += 1;
                with += has(l) as u32;
            }
            return if with == 0 { 0 } else if with == n { 2 } else { 1 };
        }
        self.loops.get(i as usize).map_or(0, |l| has(l) as u8)
    }

    /// `looper_alt_begin`: ALT pressed in Looper mode, Bass and Mid where they are.
    fn alt_begin(&mut self, bass: f32, mid: f32) {
        self.alt_anchor = [bass, mid];
    }

    /// `looper_alt_turn`: ALT held, Bass (0) sets the selected loop's direction, Mid (1) its
    /// speed: turned back by 8 % reverse / half speed, up forward / normal. Each step re-anchors.
    /// The knob's own pickup only learns where it went. True when it changed a mode.
    fn alt_turn(&mut self, knob: i32, pos: f32) -> bool {
        if !(0..=1).contains(&knob) || self.alt_anchor[knob as usize] < 0.0 {
            return false;
        }
        let k = knob as usize;
        self.pick[k].last = pos;
        self.pick[k].caught = false;
        let d = pos - self.alt_anchor[k];
        if d < 0.08 && d > -0.08 {
            return false;
        }
        self.alt_anchor[k] = pos;
        self.set_mode(self.sel as i32, knob, if d < 0.0 { 1 } else { 0 });
        true
    }

    fn tone_knob(&mut self, band: usize, pos: f32) {
        if band >= BANDS {
            return;
        }
        let pos = clamp01(pos);
        if self.sel == ALL_LOOPS {
            let k = &mut self.pick[band];
            let prev = k.last;
            k.last = pos;
            let d = pos - prev;
            if prev < 0.0 || d > 0.15 || d < -0.15 {
                return;
            }
            for i in 0..LOOPS {
                if self.loops[i].state != LoopState::Empty {
                    let v = clamp01(self.loops[i].tone[band] + d);
                    self.put_tone(i, band, v);
                }
            }
            return;
        }
        let i = self.sel as usize;
        let stored = self.loops[i].tone[band];
        let v = pickup_move(&mut self.pick[band], pos, stored);
        if v >= 0.0 {
            self.put_tone(i, band, v);
        }
    }

    fn sel_knob(&mut self, pos: f32) {
        let pos = clamp01(pos);
        if self.sel == ALL_LOOPS {
            let prev = self.pick_vol.last;
            self.pick_vol.last = pos;
            let d = pos - prev;
            if prev < 0.0 || d > 0.15 || d < -0.15 {
                return;
            }
            for l in &mut self.loops {
                if l.state == LoopState::Empty {
                    continue;
                }
                l.level = clamp01(l.level + d);
                l.level_cc = (l.level * 127.0 + 0.5) as u8;
            }
            return;
        }
        let i = self.sel as usize;
        let stored = self.loops[i].level;
        let v = pickup_move(&mut self.pick_vol, pos, stored);
        if v >= 0.0 {
            self.set_level_f(i, v);
        }
    }

    /// `looper_cmd`.
    fn cmd(&mut self, op: u8, a: u8, b: u8, now: u32) {
        if !self.ready && op != 6 {
            return;
        }
        let sel_or = |a: u8, sel: u8| if a <= ALL_LOOPS { a as i32 } else { sel as i32 };
        match op {
            1 => self.select_loop(a),
            2 => self.press_now(),
            3 => self.clear_one(-1),
            4 => self.stop_all(),
            5 => self.set_level_cmd(sel_or(a, self.sel), b),
            6 => {} // state request: the snapshot is always current
            7 => self.stop_one(a as i32),
            8 => self.set_in_level(sel_or(a, self.sel), b),
            9 => self.tap_loop(a as i32, now),
            10 => self.clear_one(a as i32),
            11..=13 => self.set_tone_cmd(sel_or(a, self.sel), (op - 11) as i32, b),
            14 | 15 => self.set_mode(sel_or(a, self.sel), (op - 14) as i32, b),
            _ => {}
        }
    }
}

// ------------------------------------------------------------------------------------------------
// UI side
// ------------------------------------------------------------------------------------------------

/// Reads the looper from any thread: snapshot, meters, exports. Cheap to clone.
#[derive(Clone)]
pub struct LooperReader {
    sh: Arc<Shared>,
}

/// The UI's side: commands in, events out, plus everything [`LooperReader`] does.
pub struct LooperHandle {
    reader: LooperReader,
    cmd_tx: Producer<LooperCmd>,
    ev_rx: Consumer<LooperEvent>,
}

impl std::ops::Deref for LooperHandle {
    type Target = LooperReader;
    fn deref(&self) -> &LooperReader {
        &self.reader
    }
}

impl LooperHandle {
    /// Queues a command for the next block, or hands it back when the queue is full.
    pub fn send(&mut self, c: LooperCmd) -> Result<(), LooperCmd> {
        self.cmd_tx.push(c)
    }

    /// The next footswitch result, if any.
    pub fn poll_event(&mut self) -> Option<LooperEvent> {
        self.ev_rx.pop()
    }

    /// A reader for another thread (meters, export worker).
    pub fn reader(&self) -> LooperReader {
        self.reader.clone()
    }
}

impl LooperReader {
    /// The state after the latest block.
    pub fn snapshot(&self) -> LooperSnapshot {
        decode(&self.sh.read_snapshot())
    }

    /// Each loop's peak (linear) since the last call: the record level while recording, the
    /// playback level while playing, 0 while muted / empty (`looper_take_peaks`).
    pub fn take_peaks(&self) -> [f32; LOOPS] {
        std::array::from_fn(|i| f32::from_bits(self.sh.peaks[i].swap(0, Ordering::Relaxed)))
    }

    /// Copies loop `i` (0..2) out as recorded, lossless 16-bit stereo, on this thread. The audio
    /// thread is never blocked: the copy is checked against the loop's epoch and retried, and
    /// [`ExportError::Busy`] means it is recording or changing right now.
    pub fn export_loop(&self, i: usize, out: &mut Vec<[i16; 2]>) -> Result<LoopExport, ExportError> {
        if i >= LOOPS {
            return Err(ExportError::NoSuchLoop);
        }
        if self.sh.pool.is_empty() {
            return Err(ExportError::NotReady);
        }
        let frames = self.copy_loop(i, out)?;
        Ok(LoopExport { frames, snapshot: self.snapshot().loops[i] })
    }

    fn copy_loop(&self, i: usize, out: &mut Vec<[i16; 2]>) -> Result<u32, ExportError> {
        let ep = &self.sh.epoch[i];
        for _ in 0..8 {
            let e1 = ep.load(Ordering::Acquire);
            if e1 & 1 != 0 {
                return Err(ExportError::Busy);
            }
            let start = self.sh.region[i][0].load(Ordering::Relaxed) as usize;
            let len = self.sh.region[i][1].load(Ordering::Relaxed) as usize;
            if len == 0 {
                return Err(ExportError::Empty);
            }
            out.clear();
            if let Some(src) = self.sh.pool.get(start..start + len) {
                out.reserve(len);
                out.extend(src.iter().map(|a| {
                    let (l, r) = unpack(a.load(Ordering::Relaxed));
                    [l, r]
                }));
            }
            fence(Ordering::Acquire);
            if ep.load(Ordering::Relaxed) == e1 && out.len() == len {
                return Ok(len as u32);
            }
        }
        Err(ExportError::Busy)
    }

    /// Renders every audible loop mixed "as heard" (each loop's level, tone, direction and speed,
    /// their relative positions) as 32-bit float stereo, on this thread. A reversed loop plays
    /// backwards; a half-speed loop lasts twice as long, every frame twice, the second halfway to
    /// the next (the playback arithmetic). Frame 0 is the top as heard of the longest loop (its
    /// end when reversed); the length is the loops' least common multiple as heard (one whole
    /// repeat of the pattern), or the longest loop when that would exceed the pool. After a
    /// stop-all it renders what the next tap restarts: the loops that were playing, together from
    /// the top.
    pub fn export_mix(&self, out: &mut Vec<[f32; 2]>) -> Result<MixExport, ExportError> {
        let snap = self.snapshot();
        if !snap.ready {
            return Err(ExportError::NotReady);
        }
        let mut member = [false; LOOPS];
        for (i, l) in snap.loops.iter().enumerate() {
            let has = l.length > 0 && matches!(l.state, LoopState::Playing | LoopState::Muted);
            member[i] = has && if snap.restart { l.was_on } else { l.state == LoopState::Playing };
        }
        if !member.iter().any(|m| *m) {
            return Err(ExportError::NothingPlaying);
        }
        // A loop's lap as heard, and where it is in it (heard frames from its top).
        let lap = |l: &LoopSnapshot| l.length as u64 * if l.half_speed { 2 } else { 1 };
        let phase = |l: &LoopSnapshot| {
            if snap.restart {
                return 0;
            }
            let f = if l.reverse { l.length - 1 - l.pos.min(l.length - 1) } else { l.pos } as u64;
            if l.half_speed {
                2 * f + l.half_step as u64
            } else {
                f
            }
        };
        let mut reference = 0;
        let mut longest = 0u64;
        for i in 0..LOOPS {
            if member[i] && lap(&snap.loops[i]) > longest {
                longest = lap(&snap.loops[i]);
                reference = i;
            }
        }
        let mut frames = 1u64;
        for i in 0..LOOPS {
            if member[i] {
                let len = lap(&snap.loops[i]);
                frames = frames / gcd(frames, len) * len;
                if frames > snap.pool_frames as u64 {
                    frames = longest;
                    break;
                }
            }
        }
        let frames = frames as usize;
        out.clear();
        out.resize(frames, [0.0; 2]);
        let ref_phase = phase(&snap.loops[reference]);
        let mut data = Vec::new();
        for i in 0..LOOPS {
            if !member[i] {
                continue;
            }
            let l = snap.loops[i];
            let len = self.copy_loop(i, &mut data)? as usize;
            if len != l.length as usize {
                return Err(ExportError::Busy);
            }
            let heard = lap(&l) as usize;
            let off = (phase(&l) as usize + heard - ref_phase as usize % heard) % heard;
            let eq = tone::design(&l.tone_cc);
            let mut z = LoopEqState::default();
            let h = if l.half_speed { 2 } else { 1 };
            let voice = |n: usize, z: &mut LoopEqState| {
                let m = n % heard;
                let f = m / h;
                let p = if l.reverse { len - 1 - f } else { f };
                let [a, b] = data[p];
                let mut sl = a as f32 * (1.0 / 32768.0);
                let mut sr = b as f32 * (1.0 / 32768.0);
                if m % h == 1 {
                    // the in-between frame, toward the next one in playing order
                    let q = if l.reverse { if p != 0 { p - 1 } else { len - 1 } } else if p + 1 < len { p + 1 } else { 0 };
                    let [c, d] = data[q];
                    sl = 0.5 * (sl + c as f32 * (1.0 / 32768.0));
                    sr = 0.5 * (sr + d as f32 * (1.0 / 32768.0));
                }
                sl *= l.level;
                sr *= l.level;
                if !eq.flat {
                    tone::run(&eq, z, &mut sl, &mut sr);
                }
                (sl, sr)
            };
            if !eq.flat {
                // Settle the filters on the audio that precedes frame 0 when it loops.
                let pre = heard.min(48_000);
                for k in 0..pre {
                    voice(off + heard - pre + k, &mut z);
                }
            }
            for (n, o) in out.iter_mut().enumerate() {
                let (sl, sr) = voice(off + n, &mut z);
                o[0] += sl;
                o[1] += sr;
            }
        }
        Ok(MixExport { frames: frames as u32, loops: member, reference })
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

// ------------------------------------------------------------------------------------------------
// WAV writer
// ------------------------------------------------------------------------------------------------

/// Minimal 48 kHz stereo WAV writers for loop exports (no dependency).
pub mod wav {
    use std::io::{self, Write};

    pub const RATE: u32 = 48_000;

    fn too_big() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, "WAV data over 4 GB")
    }

    /// 16-bit PCM stereo (lossless for [`super::LooperReader::export_loop`]).
    pub fn write_pcm16<W: Write>(w: &mut W, frames: &[[i16; 2]]) -> io::Result<()> {
        let data = u32::try_from(frames.len() * 4).map_err(|_| too_big())?;
        let riff = data.checked_add(36).ok_or_else(too_big)?;
        let mut h = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&riff.to_le_bytes());
        h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes()); // PCM
        h.extend_from_slice(&2u16.to_le_bytes());
        h.extend_from_slice(&RATE.to_le_bytes());
        h.extend_from_slice(&(RATE * 4).to_le_bytes());
        h.extend_from_slice(&4u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data.to_le_bytes());
        w.write_all(&h)?;
        let mut buf = Vec::with_capacity(4096 * 4);
        for chunk in frames.chunks(4096) {
            buf.clear();
            for [l, r] in chunk {
                buf.extend_from_slice(&l.to_le_bytes());
                buf.extend_from_slice(&r.to_le_bytes());
            }
            w.write_all(&buf)?;
        }
        Ok(())
    }

    /// 32-bit float stereo (WAVE_FORMAT_IEEE_FLOAT with a fact chunk), for the "as heard" mix,
    /// which can exceed full scale.
    pub fn write_f32<W: Write>(w: &mut W, frames: &[[f32; 2]]) -> io::Result<()> {
        let data = u32::try_from(frames.len() * 8).map_err(|_| too_big())?;
        let riff = data.checked_add(50).ok_or_else(too_big)?;
        let mut h = Vec::with_capacity(58);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&riff.to_le_bytes());
        h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&18u32.to_le_bytes());
        h.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        h.extend_from_slice(&2u16.to_le_bytes());
        h.extend_from_slice(&RATE.to_le_bytes());
        h.extend_from_slice(&(RATE * 8).to_le_bytes());
        h.extend_from_slice(&8u16.to_le_bytes());
        h.extend_from_slice(&32u16.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes()); // cbSize
        h.extend_from_slice(b"fact");
        h.extend_from_slice(&4u32.to_le_bytes());
        h.extend_from_slice(&(frames.len() as u32).to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data.to_le_bytes());
        w.write_all(&h)?;
        let mut buf = Vec::with_capacity(4096 * 8);
        for chunk in frames.chunks(4096) {
            buf.clear();
            for [l, r] in chunk {
                buf.extend_from_slice(&l.to_le_bytes());
                buf.extend_from_slice(&r.to_le_bytes());
            }
            w.write_all(&buf)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Constant input, as the firmware host tests use (+0.25 / -0.25).
    fn run(lp: &mut Looper, blocks: usize) {
        for _ in 0..blocks {
            let mut l = [0.25f32; 48];
            let mut r = [-0.25f32; 48];
            lp.process(&mut l, &mut r);
        }
    }

    /// A deterministic signal, frame `n` of the whole run.
    fn sig(n: u32) -> (f32, f32) {
        let x = ((n.wrapping_mul(2_654_435_761) >> 8) as f32 / 16_777_216.0) - 0.5;
        (x * 0.8, -x * 0.6)
    }

    fn run_sig(lp: &mut Looper, frame: &mut u32, blocks: usize) {
        for _ in 0..blocks {
            let mut l = [0.0f32; 48];
            let mut r = [0.0f32; 48];
            for i in 0..48 {
                (l[i], r[i]) = sig(*frame);
                *frame += 1;
            }
            lp.process(&mut l, &mut r);
        }
    }

    fn pool() -> (Looper, LooperHandle) {
        Looper::new(48_000 * 20)
    }

    fn st(h: &LooperHandle, i: usize) -> LoopState {
        h.snapshot().loops[i].state
    }

    #[test]
    fn five_minute_pool_is_ready() {
        let (lp, h) = Looper::new(POOL_FRAMES_5MIN);
        assert!(lp.ready());
        let s = h.snapshot();
        assert!(s.ready && s.pool_frames == POOL_FRAMES_5MIN && s.used == 0);
        let (lp, h) = Looper::new(MIN_POOL_FRAMES - 1);
        assert!(!lp.ready() && !h.snapshot().ready);
    }

    #[test]
    fn not_ready_passes_the_input_and_ignores_commands() {
        let (mut lp, mut h) = Looper::new(0);
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 10);
        let mut l = [0.3f32; 48];
        let mut r = [0.1f32; 48];
        lp.process(&mut l, &mut r);
        assert!(l.iter().all(|x| *x == 0.3) && r.iter().all(|x| *x == 0.1));
        assert_eq!(st(&h, 0), LoopState::Empty);
    }

    #[test]
    fn record_close_play_sets_the_cycle() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 1000);
        assert_eq!(st(&h, 0), LoopState::Recording);
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 1);
        let s = h.snapshot();
        assert_eq!(s.loops[0].state, LoopState::Playing);
        assert_eq!((s.loops[0].length, s.cycle, s.used), (48_000, 48_000, 48_000));
        assert_eq!(s.loops[0].tenths(), 10);
        assert!(s.any_playing());
    }

    /// test_looper.c alt_out_of_later_loop_closes_on_the_cycle_grid / _before_cycle_end.
    #[test]
    fn later_loops_round_to_the_cycle() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 1000);
        h.send(LooperCmd::Tap(0)).unwrap();
        h.send(LooperCmd::Tap(1)).unwrap();
        run(&mut lp, 1250); // 1.25 cycles: rounds to 1
        h.send(LooperCmd::SelectNext).unwrap(); // ALT closes it
        run(&mut lp, 1);
        let s = h.snapshot();
        assert_eq!((s.selected, s.loops[1].state, s.loops[1].length), (2, LoopState::Playing, 48_000));
        h.send(LooperCmd::Tap(2)).unwrap();
        run(&mut lp, 1667); // 1.67 cycles: carries on to 2
        h.send(LooperCmd::Tap(2)).unwrap();
        run(&mut lp, 1);
        let s = h.snapshot();
        assert_eq!((s.loops[2].state, s.loops[2].close_at), (LoopState::Recording, 96_000));
        run(&mut lp, 340);
        let s = h.snapshot();
        assert_eq!((s.loops[2].state, s.loops[2].length), (LoopState::Playing, 96_000));
    }

    #[test]
    fn double_tap_stops_all_and_the_next_tap_restarts_from_the_top() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 500);
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 1000);
        h.send(LooperCmd::Tap(0)).unwrap(); // mute
        run(&mut lp, 100); // 10 ticks later
        h.send(LooperCmd::Tap(0)).unwrap(); // double tap: stop all
        run(&mut lp, 1);
        let s = h.snapshot();
        assert!(s.restart && !s.any_playing());
        run(&mut lp, 700);
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 1);
        let s = h.snapshot();
        assert!(!s.restart);
        assert_eq!((s.loops[0].state, s.loops[0].pos), (LoopState::Playing, 48));
    }

    #[test]
    fn stomp_hold_on_the_looper_clock_clears_and_reaches_the_tuner() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::StompDown).unwrap();
        run(&mut lp, 20);
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 980);
        h.send(LooperCmd::StompDown).unwrap();
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 600);
        assert_eq!(st(&h, 0), LoopState::Playing);
        // press mutes at once; at 1 s the clear arms; a release before 3 s clears
        h.send(LooperCmd::StompDown).unwrap();
        run(&mut lp, 999);
        assert_eq!(st(&h, 0), LoopState::Muted);
        assert!(!h.snapshot().clear_armed);
        run(&mut lp, 2);
        let s = h.snapshot();
        assert!(s.clear_armed && s.stomp_down && s.hold_ticks == 100);
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 1);
        assert_eq!(st(&h, 0), LoopState::Empty);

        // record again, then hold past 3 s: the tuner, the press's mute undone, nothing cleared
        h.send(LooperCmd::StompDown).unwrap();
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 800);
        h.send(LooperCmd::StompDown).unwrap();
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 600);
        h.send(LooperCmd::StompDown).unwrap();
        run(&mut lp, 2995);
        assert_eq!(h.snapshot().hold_reached(), None);
        run(&mut lp, 10);
        assert_eq!(h.snapshot().hold_reached(), Some(HoldAction::Tuner));
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 1);
        assert_eq!(h.poll_event(), Some(LooperEvent::TunerOn));
        let s = h.snapshot();
        assert!(s.tuner_active && !s.clear_armed);
        assert_eq!(s.loops[0].state, LoopState::Playing);
        // in the tuner the stomp only closes it
        h.send(LooperCmd::StompDown).unwrap();
        run(&mut lp, 5);
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 1);
        assert_eq!(h.poll_event(), Some(LooperEvent::TunerOff));
        assert_eq!(st(&h, 0), LoopState::Playing);
        assert!(!h.snapshot().tuner_active);
    }

    #[test]
    fn hold_action_bypass_reports_and_leaves_the_clear_armed() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::SetHoldAction(HoldAction::Bypass)).unwrap();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 500);
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 600);
        h.send(LooperCmd::StompDown).unwrap();
        run(&mut lp, 3100);
        assert_eq!(h.snapshot().hold_reached(), Some(HoldAction::Bypass));
        h.send(LooperCmd::StompUp).unwrap();
        run(&mut lp, 1);
        assert_eq!(h.poll_event(), Some(LooperEvent::ToggleBypass));
        // firmware: run_3s_hold_action never releases the looper
        assert!(h.snapshot().clear_armed);
        assert_eq!(st(&h, 0), LoopState::Muted);
    }

    #[test]
    fn queue_keeps_order_and_reports_full() {
        let (mut lp, mut h) = pool();
        let mut sent = 0;
        while h.send(LooperCmd::Level { lp: 0, cc: (sent % 128) as u8 }).is_ok() {
            sent += 1;
        }
        assert_eq!(sent, CMD_QUEUE);
        run(&mut lp, 1);
        assert_eq!(h.snapshot().loops[0].level_cc, ((CMD_QUEUE - 1) % 128) as u8);
        assert!(h.send(LooperCmd::StateRequest).is_ok());
    }

    #[test]
    fn snapshot_round_trips() {
        let mut s = LooperSnapshot {
            ready: true,
            selected: 3,
            restart: true,
            clear_armed: true,
            cycle: 12345,
            used: 900_000,
            pool_frames: POOL_FRAMES_5MIN,
            tuner_active: true,
            hold_action: HoldAction::Off,
            stomp_down: true,
            hold_ticks: 301,
            blocks: 7,
            loops: [LoopSnapshot::default(); LOOPS],
        };
        s.loops[1] = LoopSnapshot {
            state: LoopState::Muted,
            level_cc: 100,
            level: 0.7874,
            in_cc: 90,
            tone_cc: [1, 64, 127],
            start: 5,
            length: 48_000,
            pos: 47_999,
            close_at: 96_000,
            was_on: true,
            reverse: true,
            half_speed: false,
            half_step: true,
            exportable: true,
        };
        assert_eq!(decode(&encode(&s)), s);
        s.loops[2].half_speed = true;
        assert_eq!(decode(&encode(&s)), s);
        assert_eq!(s.mem_pct(), 6);
    }

    #[test]
    fn peaks_are_taken_like_the_firmware() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 10);
        assert_eq!(h.take_peaks(), [0.25, 0.0, 0.0]); // the record level
        assert_eq!(h.take_peaks(), [0.0; 3]);
        h.send(LooperCmd::InputLevel { lp: 0, cc: 0 }).unwrap();
        run(&mut lp, 2);
        assert_eq!(h.take_peaks()[0], 0.0);
    }

    #[test]
    fn tuner_mute_pause_freezes_the_loops() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 500);
        h.send(LooperCmd::Tap(0)).unwrap();
        h.send(LooperCmd::Tap(1)).unwrap();
        run(&mut lp, 100);
        let before = h.snapshot();
        let mut l = [0.5f32; 48];
        let mut r = [0.5f32; 48];
        for _ in 0..50 {
            lp.process_muted(&mut l, &mut r, TunerMuteMode::PauseLoops);
            assert!(l.iter().chain(r.iter()).all(|x| *x == 0.0));
        }
        let after = h.snapshot();
        assert_eq!(after.loops[0].pos, before.loops[0].pos);
        assert_eq!(after.loops[1].length, before.loops[1].length);
        assert_eq!(after.blocks, before.blocks + 50); // the footswitch clock runs on
    }

    #[test]
    fn tuner_mute_keep_playing_plays_loops_only_and_pauses_recording() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 500);
        h.send(LooperCmd::Tap(0)).unwrap();
        h.send(LooperCmd::Tap(1)).unwrap();
        run(&mut lp, 100);
        let before = h.snapshot();
        let mut l = [0.5f32; 48];
        let mut r = [0.5f32; 48];
        lp.process_muted(&mut l, &mut r, TunerMuteMode::KeepLoopsPlaying);
        let after = h.snapshot();
        assert_eq!(after.loops[0].pos, before.loops[0].pos + 48);
        assert_eq!(after.loops[1].length, before.loops[1].length);
        // only loop 1's +0.25 / -0.25 (at full gain by now), not the live 0.5
        assert!(l.iter().all(|x| (*x - 0.25).abs() < 1e-3), "{l:?}");
        assert!(r.iter().all(|x| (*x + 0.25).abs() < 1e-3));
    }

    #[test]
    fn export_loop_is_lossless_and_waits_for_the_seam() {
        let (mut lp, mut h) = pool();
        let mut f = 0u32;
        run_sig(&mut lp, &mut f, 10);
        h.send(LooperCmd::Tap(0)).unwrap();
        let rec_from = f;
        run_sig(&mut lp, &mut f, 500);
        let mut out = Vec::new();
        assert_eq!(h.export_loop(0, &mut out), Err(ExportError::Busy));
        assert_eq!(h.export_loop(1, &mut out), Err(ExportError::Empty));
        assert_eq!(h.export_loop(3, &mut out), Err(ExportError::NoSuchLoop));
        h.send(LooperCmd::Tap(0)).unwrap();
        run_sig(&mut lp, &mut f, 4);
        assert!(!h.snapshot().loops[0].exportable);
        assert_eq!(h.export_loop(0, &mut out), Err(ExportError::Busy)); // baking its seam
        run_sig(&mut lp, &mut f, 10);
        let e = h.export_loop(0, &mut out).unwrap();
        assert!(e.snapshot.exportable);
        assert_eq!(e.frames, 24_000);
        assert_eq!(out.len(), 24_000);
        for (k, fr) in out.iter().enumerate().skip(XFD_N as usize) {
            let (l, r) = sig(rec_from + k as u32);
            assert_eq!(*fr, [looper_q15(l), looper_q15(r)], "frame {k}");
        }
    }

    #[test]
    fn export_from_another_thread_never_sees_a_changing_loop() {
        let (mut lp, mut h) = pool();
        let mut f = 0u32;
        h.send(LooperCmd::Tap(0)).unwrap();
        run_sig(&mut lp, &mut f, 400);
        h.send(LooperCmd::Tap(0)).unwrap();
        run_sig(&mut lp, &mut f, 20);
        let mut reference = Vec::new();
        h.export_loop(0, &mut reference).unwrap();
        let reader = h.reader();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let (exported, first_export) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut out = Vec::new();
            while !stop2.load(Ordering::Relaxed) {
                for i in 0..LOOPS {
                    match reader.export_loop(i, &mut out) {
                        Ok(e) => {
                            assert_eq!(out.len(), e.frames as usize);
                            if i == 0 {
                                assert!(out == reference, "loop 1 changed under the export");
                            }
                            let _ = exported.send(());
                        }
                        Err(ExportError::Busy | ExportError::Empty) => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            }
        });
        first_export.recv().unwrap(); // on a busy PC the thread may start late
        for k in 0..6 {
            h.send(LooperCmd::Tap(1 + (k % 2) as u8)).unwrap();
            run_sig(&mut lp, &mut f, 450);
            h.send(LooperCmd::Tap(0)).unwrap(); // mute / unmute loop 1
            run_sig(&mut lp, &mut f, 300);
            h.send(LooperCmd::Clear(1 + (k % 2) as u8)).unwrap();
            run_sig(&mut lp, &mut f, 30);
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
    }

    #[test]
    fn export_mix_renders_levels_and_relative_positions() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 500);
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 200);
        h.send(LooperCmd::Tap(1)).unwrap();
        run(&mut lp, 1000); // 2 cycles
        h.send(LooperCmd::Tap(1)).unwrap();
        h.send(LooperCmd::Level { lp: 1, cc: 64 }).unwrap();
        run(&mut lp, 50);
        let mut out = Vec::new();
        let m = h.export_mix(&mut out).unwrap();
        assert_eq!((m.frames, m.loops, m.reference), (48_000, [true, true, false], 1));
        let q = |x: f32| looper_q15(x) as f32 * (1.0 / 32768.0);
        let want = q(0.25) + q(0.25) * (64.0 / 127.0);
        // away from loop 2's baked seam (its first 8 ms)
        assert!((out[10_000][0] - want).abs() < 1e-6, "{} vs {want}", out[10_000][0]);
        let mut w = Vec::new();
        wav::write_f32(&mut w, &out).unwrap();
        assert_eq!(w.len(), 58 + 48_000 * 8);
        // everything muted: nothing to hear
        h.send(LooperCmd::StopAll).unwrap();
        h.send(LooperCmd::Clear(0)).unwrap();
        h.send(LooperCmd::Clear(1)).unwrap();
        run(&mut lp, 1);
        assert_eq!(h.export_mix(&mut out), Err(ExportError::NothingPlaying));
    }

    #[test]
    fn wav_pcm16_header() {
        let mut w = Vec::new();
        wav::write_pcm16(&mut w, &[[1, -1], [i16::MAX, i16::MIN], [0, 0]]).unwrap();
        assert_eq!(w.len(), 44 + 12);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 36 + 12);
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u16::from_le_bytes(w[34..36].try_into().unwrap()), 16);
        assert_eq!(&w[36..40], b"data");
        assert_eq!(i16::from_le_bytes(w[46..48].try_into().unwrap()), -1);
    }

    #[test]
    fn tone_bands_shape_the_right_frequencies() {
        let gain_db = |cc: [u8; 3], f: f32| {
            let q = tone::design(&cc);
            let mut z = LoopEqState::default();
            let (mut i2, mut o2) = (0f64, 0f64);
            for n in 0..96_000 {
                let x = (std::f64::consts::TAU * f as f64 * n as f64 / 48_000.0).sin() as f32;
                let (mut l, mut r) = (x, x);
                if !q.flat {
                    tone::run(&q, &mut z, &mut l, &mut r);
                }
                if n >= 48_000 {
                    i2 += (x * x) as f64;
                    o2 += (l * l) as f64;
                }
            }
            (10.0 * (o2 / i2).log10()) as f32
        };
        assert!(tone::design(&[64; 3]).flat);
        assert!((tone::exp2(0.99657843) - 1.99526231).abs() < 1e-5);
        let g = gain_db([127, 64, 64], 50.0);
        assert!(g > 9.0 && g < 12.3, "{g}");
        let g = gain_db([64, 0, 64], 800.0);
        assert!((g + 12.0).abs() < 0.3, "{g}");
        let g = gain_db([64, 64, 127], 12_000.0);
        assert!(g > 10.0 && g < 12.3, "{g}");
        assert_eq!(gain_db([64, 64, 64], 1000.0), 0.0);
    }

    #[test]
    fn op_numbers_map_like_the_firmware() {
        assert_eq!(LooperCmd::from_op(9, 2, 0), Some(LooperCmd::Tap(2)));
        assert_eq!(LooperCmd::from_op(13, 3, 30), Some(LooperCmd::Tone { lp: 3, band: 2, cc: 30 }));
        assert_eq!(LooperCmd::from_op(16, 0, 0), None);
    }

    /// Firmware bug B1 (parity case `looper_bug_stopall_rec`): op 4 while recording, then a press,
    /// leaves the take muted without claiming its memory, so the next recording overwrites it.
    #[test]
    fn firmware_bug_stop_all_while_recording() {
        let (mut lp, mut h) = pool();
        h.send(LooperCmd::Tap(0)).unwrap();
        run(&mut lp, 600);
        h.send(LooperCmd::StopAll).unwrap();
        run(&mut lp, 200);
        assert_eq!(st(&h, 0), LoopState::Recording); // stop-all leaves it recording
        h.send(LooperCmd::Press).unwrap();
        run(&mut lp, 1);
        let s = h.snapshot();
        assert_eq!(s.loops[0].state, LoopState::Muted);
        assert_eq!((s.cycle, s.used), (0, 0));
        h.send(LooperCmd::Tap(1)).unwrap();
        run(&mut lp, 10);
        let s = h.snapshot();
        assert_eq!(s.loops[1].start, s.loops[0].start);
        let mut out = Vec::new();
        assert_eq!(h.export_loop(0, &mut out), Err(ExportError::Busy)); // being written over
    }

    // ---- reverse / half speed (v1.3.46), test_looper.c --------------------------------------

    fn frames(lp: &mut Looper, n: u32) {
        for _ in 0..n {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            lp.sample(&mut l, &mut r, false);
        }
    }

    /// Loop 1 holds one second of silence with +0.5 at frame 1000 and -0.5 at frame 2000, and has
    /// played once (its seam is baked).
    fn marked_loop() -> (Looper, LooperHandle) {
        let (mut lp, h) = pool();
        lp.apply(LooperCmd::Tap(0));
        for k in 0..48_000u32 {
            let v = if k == 1000 { 0.5 } else if k == 2000 { -0.5 } else { 0.0 };
            let (mut l, mut r) = (v, v);
            lp.sample(&mut l, &mut r, false);
        }
        lp.apply(LooperCmd::Tap(0));
        frames(&mut lp, 48_000);
        (lp, h)
    }

    /// Runs n silent frames; the frames (from now) of the first +peak and -peak.
    fn find_marks(lp: &mut Looper, n: u32) -> (i64, i64) {
        let (mut p, mut q) = (-1i64, -1i64);
        for k in 0..n {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            lp.sample(&mut l, &mut r, false);
            if l > 0.4 && p < 0 {
                p = k as i64;
            }
            if l < -0.4 && q < 0 {
                q = k as i64;
            }
        }
        (p, q)
    }

    #[test]
    fn reverse_plays_the_loop_backwards() {
        let (mut lp, _h) = marked_loop();
        let (p, q) = find_marks(&mut lp, 48_000);
        assert!(p >= 0 && q - p == 1000, "forward: + then - 1000 frames later");
        lp.apply(LooperCmd::Reverse { lp: 0, set: ModeSet::On });
        assert!(lp.loops[0].rev && lp.mode_on(0, 0) == 1);
        let (p, q) = find_marks(&mut lp, 48_000);
        assert!(p >= 0 && q >= 0 && p - q == 1000, "reversed: - first, + 1000 frames later");
        assert_eq!(find_marks(&mut lp, 48_000), (p, q), "still one second around");
        lp.apply(LooperCmd::Reverse { lp: 0, set: ModeSet::Flip });
        assert!(!lp.loops[0].rev);
    }

    #[test]
    fn half_speed_takes_twice_as_long_an_octave_down() {
        let (mut lp, _h) = marked_loop();
        lp.apply(LooperCmd::HalfSpeed { lp: 0, set: ModeSet::On });
        let (p, q) = find_marks(&mut lp, 96_000);
        assert!(p >= 0 && q - p == 2000, "the marks twice as far apart");
        assert_eq!(find_marks(&mut lp, 96_000), (p, q), "a lap takes two seconds");
        lp.apply(LooperCmd::Reverse { lp: 0, set: ModeSet::On });
        let (p, q) = find_marks(&mut lp, 96_000);
        assert!(p >= 0 && q >= 0 && p - q == 2000, "reverse and half together");
    }

    #[test]
    fn reverse_waits_for_the_seam_and_restarts_from_the_end() {
        let (mut lp, h) = pool();
        lp.apply(LooperCmd::Reverse { lp: 0, set: ModeSet::On }); // on an empty loop: kept
        lp.apply(LooperCmd::Tap(0));
        frames(&mut lp, 48_000);
        lp.apply(LooperCmd::Tap(0));
        assert!(lp.loops[0].tail_xfd_len > 0);
        let before = lp.loops[0].pos;
        frames(&mut lp, 10);
        assert_eq!(lp.loops[0].pos, before + 10, "forward while the seam is baked");
        frames(&mut lp, 1000);
        let a = lp.loops[0].pos;
        frames(&mut lp, 10);
        assert_eq!(lp.loops[0].pos, a - 10, "then backwards");
        lp.apply(LooperCmd::StopAll);
        lp.apply(LooperCmd::Tap(0)); // starts them again
        assert_eq!(lp.loops[0].pos, lp.loops[0].length - 1, "from the top as heard: the end");
        // kept across a clear, and published
        lp.apply(LooperCmd::Clear(0));
        run(&mut lp, 1);
        let s = h.snapshot();
        assert!(s.loops[0].reverse && !s.loops[0].half_speed && s.loops[0].state == LoopState::Empty);
        assert_eq!(s.mode_on(ALL_LOOPS, LoopMode::Reverse), 0, "no loop holds audio");
    }

    #[test]
    fn all_loops_flip_together() {
        let (mut lp, h) = pool();
        for k in [0u8, 1] {
            lp.apply(LooperCmd::Tap(k));
            frames(&mut lp, 4800);
            lp.apply(LooperCmd::Tap(k));
        }
        lp.apply(LooperCmd::Reverse { lp: 1, set: ModeSet::On });
        assert_eq!(lp.mode_on(ALL_LOOPS, 0), 1);
        lp.apply(LooperCmd::Reverse { lp: ALL_LOOPS, set: ModeSet::Flip }); // some: all on
        assert!(lp.loops[0].rev && lp.loops[1].rev && lp.loops[2].rev, "empty loops are set too");
        assert_eq!(lp.mode_on(ALL_LOOPS, 0), 2);
        run(&mut lp, 1);
        assert_eq!(h.snapshot().mode_on(ALL_LOOPS, LoopMode::Reverse), 2);
        lp.apply(LooperCmd::Reverse { lp: ALL_LOOPS, set: ModeSet::Flip }); // all: all off
        assert!(!lp.loops[0].rev && !lp.loops[1].rev && lp.mode_on(ALL_LOOPS, 0) == 0);
        // > 3: the selected loop (loop 2 after its tap)
        lp.apply(LooperCmd::HalfSpeed { lp: 9, set: ModeSet::On });
        assert!(lp.loops[1].half && !lp.loops[0].half);
    }

    #[test]
    fn alt_held_knobs_set_direction_and_speed() {
        let (mut lp, _h) = marked_loop();
        let tone0 = lp.loops[0].tone[0];
        assert!(!lp.alt_turn(0, 0.2), "no anchor before the first ALT press");
        lp.apply(LooperCmd::AltBegin { bass: 0.5, mid: 0.5 });
        assert!(!lp.alt_turn(0, 0.45) && !lp.loops[0].rev, "a nudge does nothing");
        assert!(lp.alt_turn(0, 0.40) && lp.loops[0].rev, "Bass turned back: reverse");
        assert!(!lp.alt_turn(0, 0.47) && lp.loops[0].rev);
        assert!(lp.alt_turn(0, 0.49) && !lp.loops[0].rev, "turned up again: forward");
        lp.apply(LooperCmd::AltTurn { knob: 1, pos: 0.30 });
        assert!(lp.loops[0].half, "Mid turned back: half speed");
        assert_eq!(lp.loops[0].tone[0], tone0, "the tone stayed");
        assert!(lp.pick[0].last == 0.49 && !lp.pick[0].caught, "and only learned the knob");
        lp.apply(LooperCmd::ToneKnob { band: 0, pos: 0.50 });
        assert!((lp.loops[0].tone[0] - tone0).abs() < 0.02, "a turn after ALT: no jump");
    }

    #[test]
    fn mode_ops_map_like_the_firmware() {
        assert_eq!(LooperCmd::from_op(14, 3, 2), Some(LooperCmd::Reverse { lp: 3, set: ModeSet::Flip }));
        assert_eq!(LooperCmd::from_op(15, 1, 0), Some(LooperCmd::HalfSpeed { lp: 1, set: ModeSet::Off }));
        assert_eq!(LooperCmd::from_op(15, 1, 9), Some(LooperCmd::HalfSpeed { lp: 1, set: ModeSet::Flip }));
        assert_eq!(LooperCmd::from_op(16, 0, 0), None);
    }

    #[test]
    fn export_mix_renders_reverse_and_half_speed_as_heard() {
        let (mut lp, h) = marked_loop();
        let mut out = Vec::new();
        run(&mut lp, 1);
        let fwd = h.export_mix(&mut out).unwrap();
        assert_eq!(fwd.frames, 48_000);
        let at = |o: &[[f32; 2]], v: f32| o.iter().position(|x| (x[0] - v).abs() < 1e-3);
        let (p, q) = (at(&out, 0.5).unwrap(), at(&out, -0.5).unwrap());
        assert_eq!(q - p, 1000);
        lp.apply(LooperCmd::Reverse { lp: 0, set: ModeSet::On });
        lp.apply(LooperCmd::HalfSpeed { lp: 0, set: ModeSet::On });
        run(&mut lp, 1);
        let m = h.export_mix(&mut out).unwrap();
        assert_eq!(m.frames, 96_000, "half speed: a lap twice as long");
        let (p, q) = (at(&out, 0.5).unwrap(), at(&out, -0.5).unwrap());
        assert_eq!(p - q, 2000, "reversed: - first, + 2000 heard frames later");
        // the in-between frames are halfway to the next one in playing order
        assert!((out[q + 1][0] - 0.5 * (-0.5 * 32767.0f32).trunc() / 32768.0).abs() < 1e-6);
        // frame 0 is the top as heard (the end, reversed): what plays next is `phase` frames in
        let sl = h.snapshot().loops[0];
        let phase = ((sl.length - 1 - sl.pos) * 2 + sl.half_step as u32) as usize;
        let mut heard = Vec::new();
        for _ in 0..96_000 {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            lp.sample(&mut l, &mut r, false);
            heard.push(l);
        }
        let hq = heard.iter().position(|x| *x < -0.4).unwrap();
        assert_eq!(hq, (q + 96_000 - phase) % 96_000);
        // export_loop stays as recorded
        let mut raw = Vec::new();
        h.export_loop(0, &mut raw).unwrap();
        assert!(raw[1000][0] > 16000 && raw[2000][0] < -16000);
    }

}
