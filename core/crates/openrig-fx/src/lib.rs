//! openrig-fx: the OpenRig effect catalogue, chain format and 48 kHz effect engine.
//!
//! Hardware-agnostic: the DSP is a port of the OpenRig pedal firmware's effect modules, kept
//! sample-for-sample equal to it, so a preset sounds the same on the PC as on the pedal.

pub mod block;
pub mod bundle;
pub mod catalog;
pub mod chain;
pub mod dsp;
pub mod edit;
pub mod engine;
pub mod ir;
pub mod math;
pub mod resample;

pub use block::{BlockCtx, Family, FxBlock};
pub use chain::Chain;
pub use engine::{ChainEngine, EngineHandle};
pub use math::{Buf, BLOCK, SR};
