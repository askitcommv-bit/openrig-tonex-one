//! One trait over every family, so the engine runs any block the same way. Each family keeps its
//! own native API (`dsp::<family>`); the adapters here only translate.

use crate::block::{BlockCtx, EqCut, EqExtCfg, Family, FxBlock, ToneCfg};
use crate::dsp;
use crate::dsp::gate::GateState;
use crate::math::Buf;
use std::any::Any;

/// A block's settings beyond its four knobs (all `Copy`, so updates travel without allocating).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Settings {
    pub tone: ToneCfg,
    pub eq: EqExtCfg,
    pub eq_cut: EqCut,
    /// 4-Tap per-tap settings.
    pub taps: Option<dsp::delay::MtapUnit>,
    /// Twin Echo Mod Rate, Saturation and Spacing.
    pub twin: dsp::twin::TwinCfg,
    /// Exact delay time (tempo sync without the 128-step knob); `None` = the Time knob.
    pub time_ms: Option<f32>,
    /// Cab microphones / dual-IR mix.
    pub cab_mic: dsp::cab::CabMic,
}

impl Settings {
    /// A chain block's settings, as the engine runs them (defaults filled in). A block synced to a
    /// note value gets that note's exact length at `bpm` as its time (time blocks use it, the
    /// others ignore it), so a synced delay lands on the beat rather than on the nearest knob step.
    pub fn of(b: &crate::chain::ChainBlock, bpm: Option<f32>) -> Self {
        let time_ms = match (b.sync.as_deref().and_then(crate::catalog::TempoDiv::by_id), bpm) {
            (Some(div), Some(bpm)) if bpm.is_finite() && bpm > 0.0 => Some(div.ms(bpm)),
            _ => None,
        };
        Self { tone: b.tone.unwrap_or_default(), eq: b.eq.unwrap_or_default(), eq_cut: b.eq_cut.unwrap_or_default(), taps: b.mtap.map(|t| t.sanitized()), twin: b.twin.unwrap_or_default(), time_ms, cab_mic: b.cab_mic.unwrap_or_default() }
    }

    /// Every value brought into the range the firmware accepts.
    pub fn sanitized(self) -> Self {
        Self {
            tone: self.tone.sanitized(),
            eq: self.eq.sanitized(),
            eq_cut: self.eq_cut.sanitized(),
            taps: self.taps.map(|t| t.sanitized()),
            twin: self.twin.sanitized(),
            time_ms: self.time_ms.filter(|ms| ms.is_finite()).map(|ms| ms.clamp(1.0, 2000.0)),
            cab_mic: self.cab_mic.sanitized(),
        }
    }
}

pub trait Effect: Send {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, s: &Settings, ctx: &BlockCtx);
    /// Back to the state of a freshly made block.
    fn reset(&mut self);
    /// Delay / Reverb: still ringing.
    fn has_tail(&self) -> bool {
        false
    }
    /// Delay / Reverb: wipe the memory before the next block (block switched on, model changed).
    fn request_clear(&mut self) {}
    /// Delay / Reverb: off and silent this block (the engine doesn't run it). Gives memory back.
    fn idle(&mut self) {}
    /// Feedbacker: off and silent this block (the engine doesn't run it); it still notes the
    /// tuner's reading counter after a reset.
    fn skip(&mut self, _ctx: &BlockCtx) {}
    fn gate_state(&self) -> Option<GateState> {
        None
    }
    fn set_gate_state(&mut self, _st: GateState) {}
    /// Family-specific control (freeze trigger, IR swap, NAM swap, meters).
    fn as_any(&mut self) -> &mut dyn Any;
}

/// A new block of `family`, with every buffer it will ever need. Off the audio thread only.
pub fn make(family: Family) -> Box<dyn Effect> {
    match family {
        Family::Gate => Box::new(GateFx(dsp::gate::Gate::new())),
        // Compressor meters are read through `as_any` (`dsp::comp::Comp::take_meters`).
        Family::Comp => Box::new(Simple(dsp::comp::Comp::new())),
        Family::Drive => Box::new(Simple(dsp::drive::Drive::new())),
        Family::Drive2 => Box::new(Simple(dsp::drive2::Drive2::new())),
        // The trigger and the slot seed arrive through `as_any` (`dsp::feedback::Feedback`).
        Family::Feedback => Box::new(FeedbackFx(dsp::feedback::Feedback::new())),
        Family::Eq => Box::new(EqFx(dsp::eq::Eq::new())),
        Family::Ext => Box::new(PassThroughFx),
        Family::Amp => Box::new(AmpFx(dsp::amp_sim::AmpSim::new())),
        // User IRs arrive through `as_any` (`dsp::cab::Cab::set_ir`), built off the audio thread.
        Family::Cab => Box::new(CabFx(dsp::cab::Cab::new())),
        Family::Delay => Box::new(DelayFx(dsp::delay::Delay::new())),
        Family::Reverb => Box::new(ReverbFx(dsp::reverb::Reverb::new())),
        Family::Mod => Box::new(Simple(dsp::modulation::Modulation::new())),
        Family::Mod2 => Box::new(Simple(dsp::mod2::Mod2::new())),
        Family::Filter => Box::new(Simple(dsp::filter::Filter::new())),
        Family::Pitch => Box::new(Simple(dsp::pitch::Pitch::new())),
        Family::Acoustic => Box::new(Simple(dsp::acoustic::Acoustic::new())),
        // The freeze trigger arrives through `as_any` (`dsp::freeze::Freeze::set_trigger`).
        Family::Freeze => Box::new(Simple(dsp::freeze::Freeze::new())),
        // Models arrive through `as_any` (`dsp::nam::Nam::swap`), prepared off the audio thread.
        Family::Nam => Box::new(NamFx(dsp::nam::Nam::new())),
    }
}

/// Families whose native API is `process(l, r, b, ctx)` + `reset()`.
pub trait SimpleFamily: Send + 'static {
    fn run(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, ctx: &BlockCtx);
    fn clear(&mut self);
    /// Still sounding with no input (a held Freeze pad).
    fn tail(&self) -> bool {
        false
    }
}

macro_rules! simple_family {
    ($($t:ty),*) => {$(
        impl SimpleFamily for $t {
            fn run(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, ctx: &BlockCtx) {
                self.process(l, r, b, ctx);
            }
            fn clear(&mut self) {
                self.reset();
            }
        }
    )*};
}
simple_family!(dsp::comp::Comp, dsp::drive::Drive, dsp::drive2::Drive2, dsp::modulation::Modulation, dsp::mod2::Mod2, dsp::filter::Filter, dsp::pitch::Pitch, dsp::acoustic::Acoustic);

impl SimpleFamily for dsp::freeze::Freeze {
    fn run(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, ctx: &BlockCtx) {
        self.process(l, r, b, ctx);
    }
    fn clear(&mut self) {
        self.reset();
    }
    fn tail(&self) -> bool {
        self.is_active()
    }
}

struct Simple<T: SimpleFamily>(T);
impl<T: SimpleFamily> Effect for Simple<T> {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _s: &Settings, ctx: &BlockCtx) {
        self.0.run(l, r, b, ctx);
    }
    fn reset(&mut self) {
        self.0.clear();
    }
    fn has_tail(&self) -> bool {
        self.0.tail()
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

/// Fades itself on and off (`ctx.input_en` = on) and rings on while switched off: the engine runs
/// it while `has_tail`, without its crossfade (see `engine::run_node`).
struct FeedbackFx(dsp::feedback::Feedback);
impl Effect for FeedbackFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _s: &Settings, ctx: &BlockCtx) {
        self.0.process(l, r, b, ctx);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn has_tail(&self) -> bool {
        self.0.ringing()
    }
    fn skip(&mut self, ctx: &BlockCtx) {
        self.0.skip(ctx);
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct GateFx(dsp::gate::Gate);
impl Effect for GateFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, s: &Settings, ctx: &BlockCtx) {
        self.0.process(l, r, b, &s.tone, ctx);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn gate_state(&self) -> Option<GateState> {
        Some(self.0.st)
    }
    fn set_gate_state(&mut self, st: GateState) {
        self.0.st = st;
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct EqFx(dsp::eq::Eq);
impl Effect for EqFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, s: &Settings, ctx: &BlockCtx) {
        self.0.process(l, r, b, &s.eq, s.eq_cut, &s.tone, ctx);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

/// Ring memory a silent delay tidies per block (firmware `fx_background_step` budget).
const DELAY_BG_SAMPLES: u32 = 4096;

struct DelayFx(dsp::delay::Delay);
impl Effect for DelayFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, s: &Settings, ctx: &BlockCtx) {
        self.0.set_time_override_ms(s.time_ms);
        self.0.set_twin(&s.twin);
        self.0.process(l, r, b, &s.tone, s.taps.as_ref(), ctx);
        self.0.background_step(DELAY_BG_SAMPLES);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn has_tail(&self) -> bool {
        self.0.has_tail()
    }
    fn request_clear(&mut self) {
        self.0.request_clear();
    }
    fn idle(&mut self) {
        self.0.idle();
        self.0.background_step(DELAY_BG_SAMPLES);
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct ReverbFx(dsp::reverb::Reverb);
impl Effect for ReverbFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, s: &Settings, ctx: &BlockCtx) {
        self.0.process(l, r, b, &s.tone, ctx);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn has_tail(&self) -> bool {
        self.0.has_tail()
    }
    fn request_clear(&mut self) {
        self.0.request_clear();
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct AmpFx(dsp::amp_sim::AmpSim);
impl Effect for AmpFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _s: &Settings, _ctx: &BlockCtx) {
        self.0.process(l, r, b);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct NamFx(dsp::nam::Nam);
impl Effect for NamFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _s: &Settings, ctx: &BlockCtx) {
        self.0.process(l, r, b, ctx);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct CabFx(dsp::cab::Cab);
impl Effect for CabFx {
    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, s: &Settings, _ctx: &BlockCtx) {
        self.0.process(l, r, b, &s.cab_mic);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn as_any(&mut self) -> &mut dyn Any {
        &mut self.0
    }
}

struct PassThroughFx;
impl Effect for PassThroughFx {
    fn process(&mut self, _l: &mut Buf, _r: &mut Buf, _b: &FxBlock, _s: &Settings, _ctx: &BlockCtx) {}
    fn reset(&mut self) {}
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
