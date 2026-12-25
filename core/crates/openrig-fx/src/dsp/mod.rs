//! The effect families, each a Rust port of one firmware DSP module. Every family keeps its own
//! state per instance, so a chain can hold any number of blocks of a type.
//!
//! Parity contract (checked by `tonex-one/nam-a2/parity`): fed the same input and knobs, each
//! family's output matches the firmware C built on x86-64 to within -100 dBFS.

pub mod gate;
pub mod comp;
pub mod drive;
pub mod drive2;
pub mod feedback;
pub mod eq;
pub mod ext;
pub mod filter;
pub mod modulation;
pub mod mod2;
pub mod pitch;
pub mod plate;
pub mod delay;
pub mod twin;
pub mod reverb;
pub mod acoustic;
pub mod freeze;
pub mod amp_sim;
pub mod cab;
pub mod nam;
pub mod looper;
pub mod tuner;
