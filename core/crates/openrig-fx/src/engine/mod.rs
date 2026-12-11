//! `ChainEngine`: plays an openrig chain at 48 kHz in 48-sample blocks, the way the pedal's
//! `process_48_frames` does (firmware `dsp.c`), without the pedal's limits.
//!
//! - **Signal path.** Serial, or PRE → split (Y or crossover) → A ∥ B → merge → POST.
//! - **Preset switches.** The old chain fades out (8 ms), the new one is put in place at silence
//!   and fades in (10 ms), smoothstep, from wherever the level is (sw_fade). With trails on, the
//!   fade sits just before the first Delay / Reverb, so their tails ring on, carried into the new
//!   preset's Delays / Reverbs (or kept ringing on their own), and the first gate hands its state
//!   to the new first gate.
//! - **Edits.** Reordering, adding or removing blocks uses the same fade; blocks keep their state
//!   (matched by uid). Knobs, settings and on/off apply at once; on/off fades over 5 ms.
//! - **Volume.** The preset volume moves to just before the first Delay / Reverb when everything
//!   after them is level-independent, so tails keep their preset's volume across a switch.
//! - **Protection.** NaN / Inf output resets every effect; a soft limiter above 0.95.
//!
//! Real-time rules: the audio thread never allocates, frees, locks or blocks. Chains are compiled
//! on the UI thread ([`EngineHandle::set_chain`]), passed over a bounded channel, and everything
//! the audio thread lets go of comes back on another one for the UI thread to drop
//! ([`EngineHandle::collect`]).
#![allow(clippy::approx_constant)] // firmware literals (6.2831853f) kept as written

pub mod effect;
pub mod spectrum;
mod update;
pub use spectrum::{SpectrumCapture, SpectrumTap, SPECTRUM_BANDS};
pub use update::Update;
pub use crate::dsp::looper::{Looper, TunerMuteMode};
use crate::dsp::tuner::{Tuner, TunerHandle};
use effect::Settings;

use crate::block::{BlockCtx, Family, FxBlock, TimeLevel};
use crate::chain::{Chain, Lane, SplitCfg};
use crate::dsp;
use crate::math::{f_abs, Buf, BLOCK};
use effect::Effect;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

/// Most blocks a chain can hold (the pedal has 14; a PC chain is limited only by CPU).
pub const MAX_BLOCKS: usize = 64;
/// Old Delays / Reverbs / Freezes still ringing after a switch to a preset with fewer of them.
const MAX_ORPHANS: usize = 8;
const CMD_QUEUE: usize = 512;
const GARBAGE_QUEUE: usize = 256;

// ---- firmware constants ----------------------------------------------------------------------
const SW_FADE_UP_STEP: f32 = 1.0 / 480.0; // 0 -> 1 in 10 ms
const SW_FADE_DOWN_STEP: f32 = 1.0 / 384.0; // 1 -> 0 in 8 ms
const VOL_POST_GAIN: f32 = 2.0;
/// Block on/off crossfade: 5 ms.
const ONOFF_STEP: f32 = 1.0 / 240.0;

#[inline]
fn sw_fade_shape(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Firmware `master_vol_curve` over 0..1: 0.5 = unity, 1.0 = +6 dB.
pub fn master_vol_curve(v: f32) -> f32 {
    if v <= 0.002 {
        return 0.0;
    }
    if v >= 1.0 {
        return 2.0;
    }
    if v <= 0.5 {
        let t = v * 2.0;
        return t * t * (0.4 + 0.6 * t);
    }
    1.0 + (v - 0.5) * 2.0
}

#[inline]
fn is_finite_f32(x: f32) -> bool {
    (x.to_bits() & 0x7F80_0000) != 0x7F80_0000
}

/// Firmware `limit_clean`: linear to ±0.95, soft knee to ±0.999, NaN / Inf → 0.
#[inline]
pub fn limit_clean(x: f32) -> f32 {
    if !is_finite_f32(x) {
        return 0.0;
    }
    if x > 0.95 {
        let t = (x - 0.95) * (1.0 / 0.049);
        return 0.95 + 0.049 * (t / (1.0 + t));
    }
    if x < -0.95 {
        let t = (-x - 0.95) * (1.0 / 0.049);
        return -0.95 - 0.049 * (t / (1.0 + t));
    }
    x
}

// ---- compiled chain ----------------------------------------------------------------------------

/// One block, ready for the audio thread.
pub struct Node {
    pub uid: u32,
    pub family: Family,
    pub b: FxBlock,
    pub lane: Lane,
    pub s: Settings,
    pub fx: Box<dyn Effect>,
    /// On/off crossfade position: 0 = bypassed, 1 = fully on.
    mix: f32,
    /// The last settings a Delay / Reverb ran with: its tail rings on with them when switched off.
    last_b: FxBlock,
}

impl Node {
    fn new(uid: u32, family: Family, b: FxBlock, lane: Lane, s: Settings) -> Self {
        Self {
            uid,
            family,
            b,
            lane,
            s,
            fx: effect::make(family),
            mix: if b.enabled { 1.0 } else { 0.0 },
            last_b: b,
        }
    }
}

/// A chain compiled on the UI thread: every block made, every buffer allocated.
pub struct Compiled {
    nodes: Vec<Node>,
    split: SplitCfg,
    volume: u8,
}

/// How a model id maps to a family and sub-model (the catalogue provides it).
pub type Resolver<'a> = &'a dyn Fn(&str) -> Option<(Family, u8)>;

impl Compiled {
    /// Builds every block of `chain` in processing order. Blocks whose model the resolver doesn't
    /// know are left out (a newer app's model in an older one).
    pub fn new(chain: &Chain, resolve: Resolver) -> Self {
        let mut nodes = Vec::with_capacity(MAX_BLOCKS);
        for cb in chain.processing_order().into_iter().take(MAX_BLOCKS) {
            let Some((family, sub)) = resolve(&cb.model) else { continue };
            let b = FxBlock { enabled: cb.enabled, sub, p: cb.p };
            let s = Settings::of(cb, chain.bpm).sanitized();
            nodes.push(Node::new(cb.uid, family, b, cb.lane, s));
        }
        let mut c = Self { nodes, split: chain.split, volume: chain.volume };
        c.number_feedbackers();
        c
    }

    /// Each Feedbacker learns its position among the chain's Feedbackers (0 = the first in
    /// processing order): it seeds the drift like the firmware's slot index.
    fn number_feedbackers(&mut self) {
        for (k, n) in self.nodes.iter_mut().filter(|n| n.family == Family::Feedback).enumerate() {
            if let Some(f) = n.fx.as_any().downcast_mut::<dsp::feedback::Feedback>() {
                f.set_slot(k as u32);
            }
        }
    }

    /// The Freeze trigger reaches every Freeze and Feedbacker (`only_feedback`: just the
    /// Feedbackers, for blocks arriving while it is held; a Freeze would take it as a new press).
    fn trigger(&mut self, held: bool, only_feedback: bool) {
        for n in self.nodes.iter_mut() {
            let any = n.fx.as_any();
            if let Some(f) = any.downcast_mut::<dsp::feedback::Feedback>() {
                f.set_trigger(held);
            } else if let Some(f) = any.downcast_mut::<dsp::freeze::Freeze>() {
                if !only_feedback {
                    f.set_trigger(held);
                }
            }
        }
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The blocks, to hand them their files before the chain is sent ([`EngineHandle::set_compiled`]):
    /// an IR or a NAM capture installed here plays from the chain's first sample.
    pub fn nodes_mut(&mut self) -> &mut [Node] {
        &mut self.nodes
    }

    fn find(&mut self, uid: u32) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.uid == uid)
    }

    /// Firmware `volume_before_time_fx`, over the live on/off state.
    fn volume_before_time_fx(&self) -> bool {
        let mut seen_time = false;
        for n in &self.nodes {
            if n.family.is_time() {
                seen_time = true;
            } else if seen_time && n.b.enabled && !n.family.is_linear() {
                return false;
            }
        }
        seen_time
    }
}

// ---- commands and telemetry ------------------------------------------------------------------

/// A family-specific operation run on the audio thread against one block's DSP object
/// (`Effect::as_any`), e.g. swapping in a prepared IR. The box comes back to the UI thread
/// afterwards, so whatever it holds (an old IR, an old model) is dropped there.
pub type BlockOp = Box<dyn FnMut(&mut dyn std::any::Any) + Send>;

enum Cmd {
    /// A new preset: fade out, switch at silence, fade in; tails and the gate carry over.
    Preset(Box<Compiled>),
    /// The same preset, rearranged: same fade, every block keeps its state (matched by uid).
    Edit(Box<Compiled>),
    Knob { uid: u32, idx: u8, val: u8 },
    Sub { uid: u32, sub: u8 },
    Enable { uid: u32, on: bool },
    Settings { uid: u32, s: Box<Settings> },
    Op { uid: u32, op: BlockOp },
    Volume(u8),
    Split(SplitCfg),
    Bypass(bool),
    Trails(bool),
    Tuner { on: bool, mute: bool },
    /// The Freeze trigger for every Freeze and Feedbacker (the pedal's CC 33).
    Trigger(bool),
    MuteMode(TunerMuteMode),
    /// Attach (or replace) the looper; built off the audio thread (its pool is large).
    Looper(Box<Looper>),
    InputGain(f32),
}

/// Things the audio thread lets go of; their only use is to be dropped on the UI thread.
#[allow(dead_code)]
enum Garbage {
    Chain(Box<Compiled>),
    Node(Node),
    Settings(Box<Settings>),
    Op(BlockOp),
    Looper(Box<Looper>),
}

/// Peak meters and load, written by the audio thread once per block, read by the UI.
#[derive(Default)]
pub struct Telemetry {
    in_peak: AtomicU32,
    out_peak: AtomicU32,
    /// Audio thread load: time spent per block over the block's duration, × 1000.
    load_permille: AtomicU32,
    blocks: AtomicU64,
    /// A NaN / Inf came out and every effect was reset.
    pub healed: AtomicBool,
    /// Commands that didn't fit the queue (UI sent too fast); never expected.
    pub dropped_cmds: AtomicU32,
}

impl Telemetry {
    fn store(a: &AtomicU32, v: f32) {
        a.store(v.to_bits(), Ordering::Relaxed);
    }
    fn load(a: &AtomicU32) -> f32 {
        f32::from_bits(a.load(Ordering::Relaxed))
    }
    /// Decaying input peak, 0..1+ (linear).
    pub fn in_peak(&self) -> f32 {
        Self::load(&self.in_peak)
    }
    pub fn out_peak(&self) -> f32 {
        Self::load(&self.out_peak)
    }
    /// 0..1: share of real time the audio thread spends in the engine.
    pub fn cpu_load(&self) -> f32 {
        self.load_permille.load(Ordering::Relaxed) as f32 / 1000.0
    }
    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Relaxed)
    }
}

/// The UI side: compiles chains, sends edits, collects garbage, reads meters.
pub struct EngineHandle {
    tx: SyncSender<Cmd>,
    garbage: Receiver<Garbage>,
    pub telemetry: Arc<Telemetry>,
    /// The tuner's reading (lock-free).
    pub tuner: TunerHandle,
    /// Shared live 64-band EQ spectrum tap (lock-free target, non-blocking handoff).
    spectrum: Arc<SpectrumTap>,
}

impl EngineHandle {
    fn send(&self, c: Cmd) {
        match self.tx.try_send(c) {
            Ok(()) => {}
            Err(TrySendError::Full(c)) | Err(TrySendError::Disconnected(c)) => {
                self.telemetry.dropped_cmds.fetch_add(1, Ordering::Relaxed);
                drop(c);
            }
        }
    }

    /// Switch to another preset (click-free, tails ring on with trails).
    pub fn set_chain(&self, chain: &Chain, resolve: Resolver) {
        self.send(Cmd::Preset(Box::new(Compiled::new(chain, resolve))));
    }

    /// The current preset after a structural edit (blocks added, removed, moved, lanes, family).
    pub fn edit_chain(&self, chain: &Chain, resolve: Resolver) {
        self.send(Cmd::Edit(Box::new(Compiled::new(chain, resolve))));
    }

    /// Send an already compiled chain (e.g. one prepared on a loader thread with assets).
    pub fn set_compiled(&self, c: Compiled, edit: bool) {
        let b = Box::new(c);
        self.send(if edit { Cmd::Edit(b) } else { Cmd::Preset(b) });
    }

    pub fn knob(&self, uid: u32, idx: u8, val: u8) {
        self.send(Cmd::Knob { uid, idx, val: val.min(127) });
    }
    pub fn sub_model(&self, uid: u32, sub: u8) {
        self.send(Cmd::Sub { uid, sub });
    }
    pub fn enable(&self, uid: u32, on: bool) {
        self.send(Cmd::Enable { uid, on });
    }
    pub fn settings(&self, uid: u32, s: Settings) {
        self.send(Cmd::Settings { uid, s: Box::new(s) });
    }
    /// Run `op` on the audio thread against block `uid`'s DSP object.
    pub fn block_op(&self, uid: u32, op: BlockOp) {
        self.send(Cmd::Op { uid, op });
    }
    pub fn volume(&self, v: u8) {
        self.send(Cmd::Volume(v.min(127)));
    }
    pub fn split(&self, s: SplitCfg) {
        self.send(Cmd::Split(s));
    }
    pub fn bypass(&self, on: bool) {
        self.send(Cmd::Bypass(on));
    }
    pub fn trails(&self, on: bool) {
        self.send(Cmd::Trails(on));
    }
    pub fn tuner(&self, on: bool, mute: bool) {
        self.send(Cmd::Tuner { on, mute });
    }
    /// The Freeze trigger (footswitch, CC 33, a mapped key): pressed or released for every Audio
    /// Freeze and Feedbacker at once, like the pedal's single trigger. Blocks that arrive while it
    /// is held (a preset switch, an added block) are held too, Feedbackers only: a Freeze would
    /// take that as a fresh press. One block alone: [`EngineHandle::block_op`] with
    /// `dsp::freeze::Freeze::set_trigger` / `dsp::feedback::Feedback::set_trigger`.
    pub fn trigger(&self, held: bool) {
        self.send(Cmd::Trigger(held));
    }
    /// What the looper does while the tuner mutes the output.
    pub fn tuner_mute_mode(&self, m: TunerMuteMode) {
        self.send(Cmd::MuteMode(m));
    }
    /// Gives the engine a looper (make it with [`Looper::new`] off the UI thread; keep its
    /// [`crate::dsp::looper::LooperHandle`] for commands and the snapshot).
    pub fn attach_looper(&self, l: Looper) {
        self.send(Cmd::Looper(Box::new(l)));
    }
    /// Input trim in dB, applied to the guitar before the chain (and the tuner).
    pub fn input_gain_db(&self, db: f32) {
        self.send(Cmd::InputGain(10f32.powf(db / 20.0)));
    }

    /// Select which block `uid` to tap for live 64-band In/Out EQ spectrum (`None` disables).
    pub fn spectrum_block(&self, uid: Option<u32>) {
        self.spectrum.set_target(uid);
    }

    /// Run the 2048-point Hann FFT off the audio thread and return `(uid, in_db, out_db)` when ready.
    pub fn poll_spectrum(&self) -> Option<(u32, [f32; SPECTRUM_BANDS], [f32; SPECTRUM_BANDS])> {
        self.spectrum.poll_bands()
    }

    /// Drops what the audio thread handed back. Call every UI frame.
    pub fn collect(&self) -> usize {
        let mut n = 0;
        while let Ok(g) = self.garbage.try_recv() {
            drop(g);
            n += 1;
        }
        n
    }
}

// ---- the engine --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SwState {
    Idle,
    FadeOut,
    FadeIn,
}

pub struct ChainEngine {
    rx: Receiver<Cmd>,
    garbage_tx: SyncSender<Garbage>,
    telemetry: Arc<Telemetry>,

    chain: Box<Compiled>,
    pending: Option<Box<Compiled>>,
    pending_edit: bool,
    orphans: Vec<Node>,

    sw_state: SwState,
    sw_t: f32,
    out_gain_slew: f32,
    vol_split_slew: f32,
    bypass_slew: f32,
    time_lvl: TimeLevel,
    xo: [f32; 4],

    bypass: bool,
    trails: bool,
    tuner_on: bool,
    tuner_mute: bool,
    mute_mode: TunerMuteMode,
    tuner: Tuner,
    /// The engine-wide Freeze trigger ([`EngineHandle::trigger`]).
    trig_held: bool,
    looper: Option<Box<Looper>>,
    in_trim: f32,
    in_peak: f32,
    out_peak: f32,

    // per-block scratch (no allocation in process)
    buf_l: Buf,
    buf_r: Buf,
    pb_l: Buf,
    pb_r: Buf,
    dry: Buf,
    tmp_l: Buf,
    tmp_r: Buf,

    // host-side FIFO (48 kHz devices whose block isn't a multiple of 48)
    fifo_in: Vec<[f32; 2]>,
    fifo_out: Vec<[f32; 2]>,
    fifo_fill: usize,
    spec_tap: Arc<SpectrumTap>,
    spec_cap: SpectrumCapture,
    /// Device <-> 48 kHz (any device rate and block size), made when a stream starts.
    #[cfg(feature = "audio")]
    bridge: Option<Box<crate::resample::Bridge>>,
}

impl ChainEngine {
    /// A new engine playing an empty chain, and its UI handle.
    pub fn new() -> (Self, EngineHandle) {
        let (tx, rx) = sync_channel(CMD_QUEUE);
        let (gtx, grx) = sync_channel(GARBAGE_QUEUE);
        let telemetry = Arc::new(Telemetry::default());
        let tuner = Tuner::new();
        let tuner_handle = tuner.handle();
        let spec_tap = Arc::new(SpectrumTap::new());
        let empty = Box::new(Compiled { nodes: Vec::with_capacity(MAX_BLOCKS), split: SplitCfg::default(), volume: 64 });
        let e = Self {
            rx,
            garbage_tx: gtx,
            telemetry: telemetry.clone(),
            chain: empty,
            pending: None,
            pending_edit: false,
            orphans: Vec::with_capacity(MAX_ORPHANS),
            sw_state: SwState::Idle,
            sw_t: 1.0,
            out_gain_slew: 1.0,
            vol_split_slew: 0.0,
            bypass_slew: 0.0,
            time_lvl: TimeLevel::default(),
            xo: [0.0; 4],
            bypass: false,
            trails: true,
            tuner_on: false,
            tuner_mute: true,
            mute_mode: TunerMuteMode::PauseLoops,
            tuner,
            trig_held: false,
            looper: None,
            in_trim: 1.0,
            in_peak: 0.0,
            out_peak: 0.0,
            buf_l: [0.0; BLOCK],
            buf_r: [0.0; BLOCK],
            pb_l: [0.0; BLOCK],
            pb_r: [0.0; BLOCK],
            dry: [0.0; BLOCK],
            tmp_l: [0.0; BLOCK],
            tmp_r: [0.0; BLOCK],
            fifo_in: vec![[0.0; 2]; BLOCK],
            fifo_out: vec![[0.0; 2]; BLOCK],
            fifo_fill: 0,
            spec_tap: spec_tap.clone(),
            spec_cap: SpectrumCapture::new(),
            #[cfg(feature = "audio")]
            bridge: None,
        };
        (e, EngineHandle { tx, garbage: grx, telemetry, tuner: tuner_handle, spectrum: spec_tap })
    }

    fn give_back(&self, g: Garbage) {
        give_back(&self.garbage_tx, g);
    }

    fn poll(&mut self) {
        while let Ok(c) = self.rx.try_recv() {
            match c {
                Cmd::Preset(c) => self.queue_switch(c, false),
                Cmd::Edit(c) => self.queue_switch(c, true),
                Cmd::Knob { uid, idx, val } => {
                    if let Some(n) = self.target(uid) {
                        n.b.p[(idx & 3) as usize] = val;
                    }
                }
                Cmd::Sub { uid, sub } => {
                    if let Some(n) = self.target(uid) {
                        if n.b.sub != sub {
                            n.b.sub = sub;
                            if n.family.is_time() {
                                n.fx.request_clear();
                            }
                        }
                    }
                }
                Cmd::Enable { uid, on } => {
                    if let Some(n) = self.target(uid) {
                        if on && !n.b.enabled && n.family.is_time() && !n.fx.has_tail() {
                            n.fx.request_clear();
                        }
                        n.b.enabled = on;
                    }
                }
                Cmd::Settings { uid, mut s } => {
                    if let Some(n) = self.target(uid) {
                        let fresh = s.sanitized();
                        *s = std::mem::replace(&mut n.s, fresh);
                    }
                    self.give_back(Garbage::Settings(s));
                }
                Cmd::Op { uid, mut op } => {
                    if let Some(n) = self.target(uid) {
                        op(n.fx.as_any());
                    }
                    self.give_back(Garbage::Op(op));
                }
                Cmd::Volume(v) => self.target_chain().volume = v,
                Cmd::Split(s) => self.target_chain().split = s,
                Cmd::Bypass(b) => self.bypass = b,
                Cmd::Trails(t) => self.trails = t,
                Cmd::Tuner { on, mute } => {
                    self.tuner_on = on;
                    self.tuner_mute = mute;
                    self.tuner.set_active(on);
                    if let Some(lp) = self.looper.as_mut() {
                        lp.set_tuner_active(on);
                    }
                }
                Cmd::Trigger(held) => {
                    self.trig_held = held;
                    self.chain.trigger(held, false);
                    if let Some(p) = self.pending.as_mut() {
                        p.trigger(held, false);
                    }
                    for o in self.orphans.iter_mut() {
                        if let Some(f) = o.fx.as_any().downcast_mut::<dsp::freeze::Freeze>() {
                            f.set_trigger(held);
                        }
                    }
                }
                Cmd::MuteMode(m) => self.mute_mode = m,
                Cmd::Looper(mut l) => {
                    l.set_tuner_active(self.tuner_on);
                    if let Some(old) = self.looper.replace(l) {
                        self.give_back(Garbage::Looper(old));
                    }
                }
                Cmd::InputGain(g) => self.in_trim = g,
            }
        }
    }

    /// Edits go to the chain that will be playing: the pending one during a switch.
    fn target_chain(&mut self) -> &mut Compiled {
        match self.pending.as_mut() {
            Some(p) => p,
            None => &mut self.chain,
        }
    }

    fn target(&mut self, uid: u32) -> Option<&mut Node> {
        self.target_chain().find(uid)
    }

    fn queue_switch(&mut self, mut c: Box<Compiled>, edit: bool) {
        if self.trig_held {
            c.trigger(true, true);
        }
        if let Some(old) = self.pending.replace(c) {
            // Two switches inside one fade: the newer wins. An edit on top of a pending preset
            // stays a preset switch (the gate and tails still need handing over).
            self.give_back(Garbage::Chain(old));
            self.pending_edit = self.pending_edit && edit;
        } else {
            self.pending_edit = edit;
        }
        self.sw_state = SwState::FadeOut;
    }

    /// At silence: put the pending chain in place, carrying state across.
    fn commit(&mut self) {
        let Some(mut new) = self.pending.take() else { return };
        let edit = self.pending_edit;
        let old = &mut self.chain;

        if edit {
            // Same preset: every block keeps its state.
            for n in new.nodes.iter_mut() {
                if let Some(o) = old.nodes.iter_mut().find(|o| o.uid == n.uid && o.family == n.family) {
                    std::mem::swap(&mut n.fx, &mut o.fx);
                    n.last_b = o.last_b;
                    n.mix = o.mix;
                }
            }
            new.number_feedbackers();
        } else {
            // Gate hand-over (GitHub #24): the outgoing preset's first enabled gate passes its
            // detector, gain and hold to the incoming preset's first enabled gate.
            let st = old.nodes.iter().find(|n| n.family == Family::Gate && n.b.enabled).and_then(|n| n.fx.gate_state());
            if let (Some(st), Some(n)) = (st, new.nodes.iter_mut().find(|n| n.family == Family::Gate && n.b.enabled)) {
                n.fx.set_gate_state(st);
            }
            if self.trails {
                // The k-th Delay / Reverb / Freeze of the old preset rings on in the k-th of the
                // new one; extra old ones keep ringing on their own until silent.
                for fam in [Family::Delay, Family::Reverb, Family::Freeze] {
                    let mut ni = new.nodes.iter_mut().filter(|n| n.family == fam);
                    for o in old.nodes.iter_mut().filter(|o| o.family == fam) {
                        match ni.next() {
                            Some(n) => {
                                std::mem::swap(&mut n.fx, &mut o.fx);
                                n.last_b = o.last_b;
                            }
                            None => {
                                if o.fx.has_tail() && self.orphans.len() < MAX_ORPHANS {
                                    // Move the ringing effect out; the old node gets a dead one.
                                    let mut keep = Node {
                                        uid: o.uid,
                                        family: o.family,
                                        b: o.last_b,
                                        lane: Lane::Post,
                                        s: o.s,
                                        fx: Box::new(Silent),
                                        mix: 0.0,
                                        last_b: o.last_b,
                                    };
                                    std::mem::swap(&mut keep.fx, &mut o.fx);
                                    self.orphans.push(keep);
                                }
                            }
                        }
                    }
                }
            }
        }
        let old = std::mem::replace(&mut self.chain, new);
        self.give_back(Garbage::Chain(old));
        self.xo = [0.0; 4];
    }

    /// The tuner's internal state (seq, level, tracking), for tests.
    #[doc(hidden)]
    pub fn tuner_probe(&self) -> crate::dsp::tuner::TunerProbe {
        self.tuner.probe()
    }

    /// One 48-sample block: `in_l`/`in_r` (the interface input) → `out_l`/`out_r`.
    pub fn process_block(&mut self, in_l: &Buf, in_r: &Buf, out_l: &mut Buf, out_r: &mut Buf) {
        self.poll();

        // Switch fade (sw_fade.h): down while fading out, up otherwise.
        let mut fade_env = [1.0f32; BLOCK];
        let do_pre_fade = self.sw_state != SwState::Idle;
        let mut hit_zero_end = false;
        if do_pre_fade {
            let mut x = self.sw_t;
            let down = self.sw_state == SwState::FadeOut;
            for e in fade_env.iter_mut() {
                if down {
                    x -= SW_FADE_DOWN_STEP;
                    if x < 0.0 {
                        x = 0.0;
                    }
                } else {
                    x += SW_FADE_UP_STEP;
                    if x > 1.0 {
                        x = 1.0;
                    }
                }
                *e = sw_fade_shape(x);
            }
            self.sw_t = x;
            if down {
                hit_zero_end = x <= 0.0;
            } else if x >= 1.0 {
                self.sw_state = SwState::Idle;
            }
        }

        // Preset volume, split between the pre-trails stage and the output.
        let mut og_env = [0.0f32; BLOCK];
        let mut pre_gain = [0.0f32; BLOCK];
        let mut pre_env = [0.0f32; BLOCK];
        {
            let out_gain_tgt = master_vol_curve(self.chain.volume as f32 * (1.0 / 127.0));
            let split_tgt = if self.chain.volume_before_time_fx() { 1.0 } else { 0.0 };
            let mut og = self.out_gain_slew;
            let mut sp_s = self.vol_split_slew;
            for i in 0..BLOCK {
                og += 0.008 * (out_gain_tgt - og);
                sp_s += 0.002 * (split_tgt - sp_s);
                let pre = 1.0 + sp_s * (og * (1.0 / VOL_POST_GAIN) - 1.0);
                og_env[i] = og;
                pre_gain[i] = pre;
                pre_env[i] = if do_pre_fade { pre * fade_env[i] } else { pre };
                if do_pre_fade && !self.trails {
                    og_env[i] *= fade_env[i];
                }
            }
            self.out_gain_slew = og;
            self.vol_split_slew = sp_s;
            self.time_lvl.set(pre_gain[BLOCK - 1]);
        }

        // Input: the interface's two channels averaged (the router picks / mixes channels first).
        let mut pk_in = self.in_peak * 0.92;
        for i in 0..BLOCK {
            let x = 0.5 * (in_l[i] + in_r[i]) * self.in_trim;
            let x = if is_finite_f32(x) { x } else { 0.0 };
            self.dry[i] = x;
            pk_in = pk_in.max(f_abs(x));
            self.buf_l[i] = x;
            self.buf_r[i] = x;
        }
        self.in_peak = pk_in;

        // Tuner on the clean input first, every block: it works while on or while a Feedbacker
        // tracks the pitch, and returns at once otherwise. With mute on, nothing else runs
        // (firmware order), except the looper, which pauses (pedal) or keeps playing (PC setting).
        let seq0 = self.tuner.seq();
        self.tuner.process(&self.dry);
        let pitch = self.tuner.read(seq0);
        if self.tuner_on && self.tuner_mute {
            match self.looper.as_mut() {
                Some(lp) => {
                    lp.process_muted(out_l, out_r, self.mute_mode);
                    for i in 0..BLOCK {
                        out_l[i] = limit_clean(out_l[i]);
                        out_r[i] = limit_clean(out_r[i]);
                    }
                }
                None => {
                    out_l.fill(0.0);
                    out_r.fill(0.0);
                }
            }
            self.out_peak *= 0.85;
            self.publish();
            if hit_zero_end {
                self.commit();
                self.sw_state = SwState::FadeIn;
            }
            return;
        }

        let byp_tgt = if self.bypass { 1.0 } else { 0.0 };
        let mut byp_s = self.bypass_slew;
        let run_rig = !self.bypass || byp_s < 0.999;
        let mut pre_faded = false;

        let ctx = BlockCtx {
            dry: &self.dry,
            time_lvl: self.time_lvl.lvl,
            time_lvl_inv: self.time_lvl.inv,
            input_en: !self.bypass,
            pitch,
        };
        let trails = self.trails;
        let mut tail_ctx = ctx;
        tail_ctx.input_en = false;

        // A Feedbacker that played this block keeps the pitch tracking alive (`tuner_track`).
        let mut tracks = false;
        if run_rig {
            let split = self.chain.split;
            let (buf_l, buf_r, pb_l, pb_r, tmp_l, tmp_r, spec_cap, spec_tap) = (
                &mut self.buf_l,
                &mut self.buf_r,
                &mut self.pb_l,
                &mut self.pb_r,
                &mut self.tmp_l,
                &mut self.tmp_r,
                &mut self.spec_cap,
                &self.spec_tap,
            );
            let nodes = &mut self.chain.nodes;
            if !split.enabled {
                for n in nodes.iter_mut() {
                    let tapped = spec_cap.tap_in(n.uid, spec_tap, buf_l, buf_r);
                    tracks |= run_node(n, buf_l, buf_r, tmp_l, tmp_r, &pre_env, &mut pre_faded, &ctx, &tail_ctx, trails);
                    if tapped {
                        spec_cap.tap_out(n.uid, spec_tap, buf_l, buf_r);
                    }
                }
            } else {
                for n in nodes.iter_mut().filter(|n| n.lane == Lane::Pre) {
                    let tapped = spec_cap.tap_in(n.uid, spec_tap, buf_l, buf_r);
                    tracks |= run_node(n, buf_l, buf_r, tmp_l, tmp_r, &pre_env, &mut pre_faded, &ctx, &tail_ctx, trails);
                    if tapped {
                        spec_cap.tap_out(n.uid, spec_tap, buf_l, buf_r);
                    }
                }
                // Split: Y (both paths get everything) or a complementary crossover (lows → A).
                if !split.crossover {
                    pb_l.copy_from_slice(buf_l);
                    pb_r.copy_from_slice(buf_r);
                } else {
                    let p_xo = split.xover_cc as f32 * (1.0 / 127.0);
                    let fc = 80.0 * crate::math::fast_exp2(p_xo * 33.9794 * 0.166_096_4); // 80 * 50^p
                    let a = 1.0 - (1.0 / (1.0 + 6.283_185_3 * fc * (1.0 / 48_000.0)));
                    let [mut lp1_l, mut lp2_l, mut lp1_r, mut lp2_r] = self.xo;
                    for i in 0..BLOCK {
                        let (xl, xr) = (buf_l[i], buf_r[i]);
                        lp1_l += a * (xl - lp1_l);
                        lp2_l += a * (lp1_l - lp2_l);
                        lp1_r += a * (xr - lp1_r);
                        lp2_r += a * (lp1_r - lp2_r);
                        buf_l[i] = lp2_l;
                        buf_r[i] = lp2_r;
                        pb_l[i] = xl - lp2_l;
                        pb_r[i] = xr - lp2_r;
                    }
                    self.xo = [lp1_l, lp2_l, lp1_r, lp2_r];
                }
                let pf_split = pre_faded;
                for n in nodes.iter_mut().filter(|n| n.lane == Lane::A) {
                    let tapped = spec_cap.tap_in(n.uid, spec_tap, buf_l, buf_r);
                    tracks |= run_node(n, buf_l, buf_r, tmp_l, tmp_r, &pre_env, &mut pre_faded, &ctx, &tail_ctx, trails);
                    if tapped {
                        spec_cap.tap_out(n.uid, spec_tap, buf_l, buf_r);
                    }
                }
                let mut pf_b = pf_split;
                for n in nodes.iter_mut().filter(|n| n.lane == Lane::B) {
                    let tapped = spec_cap.tap_in(n.uid, spec_tap, pb_l, pb_r);
                    tracks |= run_node(n, pb_l, pb_r, tmp_l, tmp_r, &pre_env, &mut pf_b, &ctx, &tail_ctx, trails);
                    if tapped {
                        spec_cap.tap_out(n.uid, spec_tap, pb_l, pb_r);
                    }
                }
                if pre_faded && !pf_b {
                    apply_env(pb_l, pb_r, &pre_env);
                }
                if pf_b && !pre_faded {
                    apply_env(buf_l, buf_r, &pre_env);
                }
                pre_faded = pre_faded || pf_b;

                // Merge: levels, pans, phase, blend (firmware merge node).
                let mut ga = if split.level_a == 0 { 0.0 } else { split.level_a as f32 * (1.0 / 96.0) };
                let mut gb = if split.level_b == 0 { 0.0 } else { split.level_b as f32 * (1.0 / 96.0) };
                if split.blend_cc > 64 {
                    ga *= (127 - split.blend_cc) as f32 * (1.0 / 63.0);
                } else if split.blend_cc < 64 {
                    gb *= split.blend_cc as f32 * (1.0 / 64.0);
                }
                if split.invert_b {
                    gb = -gb;
                }
                let pa = split.pan_a as f32 * (1.0 / 127.0);
                let pb = split.pan_b as f32 * (1.0 / 127.0);
                let al_g = ga * if pa <= 0.5 { 1.0 } else { 2.0 * (1.0 - pa) };
                let ar_g = ga * if pa >= 0.5 { 1.0 } else { 2.0 * pa };
                let bl_g = gb * if pb <= 0.5 { 1.0 } else { 2.0 * (1.0 - pb) };
                let br_g = gb * if pb >= 0.5 { 1.0 } else { 2.0 * pb };
                for i in 0..BLOCK {
                    let (al, ar, bl, br) = (buf_l[i], buf_r[i], pb_l[i], pb_r[i]);
                    buf_l[i] = al * al_g + bl * bl_g;
                    buf_r[i] = ar * ar_g + br * br_g;
                }
                for n in nodes.iter_mut().filter(|n| n.lane == Lane::Post) {
                    let tapped = spec_cap.tap_in(n.uid, spec_tap, buf_l, buf_r);
                    tracks |= run_node(n, buf_l, buf_r, tmp_l, tmp_r, &pre_env, &mut pre_faded, &ctx, &tail_ctx, trails);
                    if tapped {
                        spec_cap.tap_out(n.uid, spec_tap, buf_l, buf_r);
                    }
                }
            }
            if !pre_faded {
                apply_env(&mut self.buf_l, &mut self.buf_r, &pre_env);
            }
        } else {
            // Fully bypassed: only the tails run (the output adds the dry signal back).
            self.buf_l.fill(0.0);
            self.buf_r.fill(0.0);
            if trails {
                for n in self.chain.nodes.iter_mut() {
                    if n.family.is_time() && n.fx.has_tail() {
                        let lb = n.last_b;
                        n.fx.process(&mut self.buf_l, &mut self.buf_r, &lb, &n.s, &tail_ctx);
                    }
                }
            }
        }

        if tracks {
            self.tuner.track();
        }

        // Old preset's extra Delays / Reverbs still ringing: their tails join at the end.
        let mut i = 0;
        while i < self.orphans.len() {
            let o = &mut self.orphans[i];
            self.tmp_l.fill(0.0);
            self.tmp_r.fill(0.0);
            let lb = o.last_b;
            o.fx.process(&mut self.tmp_l, &mut self.tmp_r, &lb, &o.s, &tail_ctx);
            for k in 0..BLOCK {
                self.buf_l[k] += self.tmp_l[k];
                self.buf_r[k] += self.tmp_r[k];
            }
            if !o.fx.has_tail() {
                let o = self.orphans.swap_remove(i);
                give_back(&self.garbage_tx, Garbage::Node(o));
            } else {
                i += 1;
            }
        }

        let mut pk_out = self.out_peak * 0.92;
        let mut bad_float = false;
        for i in 0..BLOCK {
            let post = if pre_gain[i] > 1e-6 { og_env[i] / pre_gain[i] } else { VOL_POST_GAIN };
            byp_s += 0.015 * (byp_tgt - byp_s);
            let (mut yl, mut yr);
            if run_rig {
                let wl = self.buf_l[i] * post;
                let wr = self.buf_r[i] * post;
                yl = wl * (1.0 - byp_s) + self.dry[i] * byp_s;
                yr = wr * (1.0 - byp_s) + self.dry[i] * byp_s;
            } else {
                yl = self.dry[i] + self.buf_l[i] * post;
                yr = self.dry[i] + self.buf_r[i] * post;
            }
            if !is_finite_f32(yl) || !is_finite_f32(yr) {
                yl = 0.0;
                yr = 0.0;
                bad_float = true;
            }
            out_l[i] = yl;
            out_r[i] = yr;
        }
        // The looper records and plays after the chain and the volume, before the limiter.
        if let Some(lp) = self.looper.as_mut() {
            lp.process(out_l, out_r);
        }
        for i in 0..BLOCK {
            pk_out = pk_out.max(f_abs(out_l[i]).max(f_abs(out_r[i])));
            out_l[i] = limit_clean(out_l[i]);
            out_r[i] = limit_clean(out_r[i]);
        }
        if bad_float {
            for n in self.chain.nodes.iter_mut() {
                n.fx.reset();
            }
            self.xo = [0.0; 4];
            self.telemetry.healed.store(true, Ordering::Relaxed);
        }
        self.bypass_slew = byp_s;
        self.out_peak = pk_out;
        self.publish();

        if hit_zero_end {
            self.commit();
            self.sw_state = SwState::FadeIn;
        }
    }

    fn publish(&self) {
        Telemetry::store(&self.telemetry.in_peak, self.in_peak);
        Telemetry::store(&self.telemetry.out_peak, self.out_peak);
        self.telemetry.blocks.fetch_add(1, Ordering::Relaxed);
    }

    /// Host-side processing for a 48 kHz device: whole 48-sample blocks run in place (no added
    /// latency); otherwise through a one-block FIFO (48 samples = 1 ms added). For hosts that
    /// run at 48 kHz without the audio feature's bridge.
    pub fn process_host_48k(&mut self, frames: &mut [[f32; 2]]) {
        let mut in_l = [0.0f32; BLOCK];
        let mut in_r = [0.0f32; BLOCK];
        let mut out_l = [0.0f32; BLOCK];
        let mut out_r = [0.0f32; BLOCK];
        if self.fifo_fill == 0 && frames.len().is_multiple_of(BLOCK) {
            for chunk in frames.chunks_exact_mut(BLOCK) {
                for (i, f) in chunk.iter().enumerate() {
                    in_l[i] = f[0];
                    in_r[i] = f[1];
                }
                self.process_block(&in_l, &in_r, &mut out_l, &mut out_r);
                for (i, f) in chunk.iter_mut().enumerate() {
                    *f = [out_l[i], out_r[i]];
                }
            }
            return;
        }
        // FIFO: each frame goes in, the frame from one block ago comes out.
        for f in frames.iter_mut() {
            let k = self.fifo_fill;
            self.fifo_in[k] = *f;
            *f = self.fifo_out[k];
            self.fifo_fill += 1;
            if self.fifo_fill == BLOCK {
                for i in 0..BLOCK {
                    in_l[i] = self.fifo_in[i][0];
                    in_r[i] = self.fifo_in[i][1];
                }
                self.process_block(&in_l, &in_r, &mut out_l, &mut out_r);
                for i in 0..BLOCK {
                    self.fifo_out[i] = [out_l[i], out_r[i]];
                }
                self.fifo_fill = 0;
            }
        }
    }
}

#[cfg(feature = "audio")]
impl openrig_audio::AudioProcessor for ChainEngine {
    /// Runs once per stream session, before any audio: the only place the engine allocates on
    /// the audio thread (the bridge for this device's rate and block size).
    fn prepare(&mut self, sample_rate: u32, max_block_frames: usize) {
        self.fifo_fill = 0;
        let frames = max_block_frames.max(BLOCK);
        let reuse = self.bridge.as_ref().is_some_and(|b| b.device_rate() == sample_rate && b.max_frames() == frames);
        if reuse {
            if let Some(b) = self.bridge.as_mut() {
                b.reset();
            }
        } else {
            self.bridge = Some(Box::new(crate::resample::Bridge::new(sample_rate, frames)));
        }
        crate::math::enable_ftz();
    }

    fn process(&mut self, sample_rate: u32, frames: &mut [[f32; 2]]) {
        let t0 = std::time::Instant::now();
        match self.bridge.take() {
            // The bridge re-blocks into 48-sample engine blocks at 48 kHz (no latency with blocks
            // of a multiple of 48 frames) and resamples any other rate.
            Some(mut bridge) if bridge.device_rate() == sample_rate => {
                bridge.process(frames, |l, r| {
                    let (in_l, in_r) = (*l, *r);
                    self.process_block(&in_l, &in_r, l, r);
                });
                self.bridge = Some(bridge);
            }
            // No session prepared for this rate (a host that skipped `prepare`): 48 kHz still runs.
            other => {
                self.bridge = other;
                self.process_host_48k(frames);
            }
        }
        let spent = t0.elapsed().as_secs_f64();
        let real = frames.len().max(1) as f64 / sample_rate.max(1) as f64;
        let permille = (spent / real * 1000.0).min(9_999.0) as u32;
        let prev = self.telemetry.load_permille.load(Ordering::Relaxed);
        // Fast attack, slow release, like a CPU meter.
        let v = if permille > prev { permille } else { prev - (prev - permille) / 16 };
        self.telemetry.load_permille.store(v, Ordering::Relaxed);
    }
}

/// Hands `g` to the UI thread to drop. If the UI isn't collecting, leak rather than free on the
/// audio thread (bounded: only when the UI has stalled for seconds).
fn give_back(tx: &SyncSender<Garbage>, g: Garbage) {
    if let Err(TrySendError::Full(g)) | Err(TrySendError::Disconnected(g)) = tx.try_send(g) {
        std::mem::forget(g);
    }
}

/// Applies `env` to both channels.
#[inline]
fn apply_env(l: &mut Buf, r: &mut Buf, env: &Buf) {
    for i in 0..BLOCK {
        l[i] *= env[i];
        r[i] *= env[i];
    }
}

/// Firmware `run_single_block`, plus click-free on/off for every non-time block. True when a
/// Feedbacker played (it renews the tuner's pitch tracking).
#[allow(clippy::too_many_arguments)]
#[inline]
fn run_node(
    n: &mut Node,
    l: &mut Buf,
    r: &mut Buf,
    tmp_l: &mut Buf,
    tmp_r: &mut Buf,
    pre_env: &Buf,
    pre_applied: &mut bool,
    ctx: &BlockCtx,
    tail_ctx: &BlockCtx,
    trails: bool,
) -> bool {
    let time = n.family.is_time();
    if !*pre_applied && time {
        apply_env(l, r, pre_env);
        *pre_applied = true;
    }
    if time {
        if n.b.enabled {
            n.last_b = n.b;
            n.fx.process(l, r, &n.b, &n.s, ctx);
        } else if trails && n.fx.has_tail() {
            let lb = n.last_b;
            n.fx.process(l, r, &lb, &n.s, tail_ctx);
        } else {
            n.fx.idle();
        }
        return false;
    }
    if n.family.runs_while_off(n.b.sub) {
        n.fx.process(l, r, &n.b, &n.s, ctx);
        n.mix = if n.b.enabled { 1.0 } else { 0.0 };
        return false;
    }
    if n.family.fades_itself() {
        // Feedbacker (firmware): on, it runs; off, it runs with on = 0 while it still rings, so
        // the howl fades out on its own; silent and off, it is skipped with its state kept.
        if !n.b.enabled && !n.fx.has_tail() {
            n.fx.skip(ctx);
            return false;
        }
        let mut c = *ctx;
        c.input_en = n.b.enabled && ctx.input_en;
        n.fx.process(l, r, &n.b, &n.s, &c);
        n.mix = if n.b.enabled { 1.0 } else { 0.0 };
        return true;
    }
    let target = if n.b.enabled { 1.0 } else { 0.0 };
    if n.mix == 0.0 && target == 0.0 {
        return false;
    }
    if n.mix == 1.0 && target == 1.0 {
        n.fx.process(l, r, &n.b, &n.s, ctx);
        return false;
    }
    // Crossfading on or off over 5 ms: run the block, blend with what went in.
    tmp_l.copy_from_slice(l);
    tmp_r.copy_from_slice(r);
    n.fx.process(l, r, &n.b, &n.s, ctx);
    let mut m = n.mix;
    for i in 0..BLOCK {
        m = if target > m { (m + ONOFF_STEP).min(1.0) } else { (m - ONOFF_STEP).max(0.0) };
        let w = sw_fade_shape(m);
        l[i] = tmp_l[i] + w * (l[i] - tmp_l[i]);
        r[i] = tmp_r[i] + w * (r[i] - tmp_r[i]);
    }
    n.mix = m;
    if m == 0.0 {
        // Fully off: the next time it comes on it starts clean, as a freshly enabled pedal block.
        n.fx.reset();
    }
    false
}

/// What an orphaned node leaves behind in the old chain.
struct Silent;
impl Effect for Silent {
    fn process(&mut self, _: &mut Buf, _: &mut Buf, _: &FxBlock, _: &Settings, _: &BlockCtx) {}
    fn reset(&mut self) {}
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
