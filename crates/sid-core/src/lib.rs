//! sid-core: a clean-room MOS 6581/8580 (SID) chip model.
//!
//! Ground rules (CLAUDE.md "Invariants"): implemented from the MOS 6581/8580
//! datasheet and published die-level reverse-engineering literature only. No SID emulator
//! source (reSID, reSIDfp, sidplayfp, VICE, cRSID, ...) was run, read, or used as a test
//! oracle for this crate. Ground truth for analog behavior is real-hardware recordings
//! (SOASC, phase 2); for the digital core, the die-documented logic itself.
//!
//! Scope after phase 2: the digital core (oscillators, 23-bit noise LFSR, hard sync,
//! ring modulation, ADSR with its documented rate-counter quirks, register file) plus
//! the shared multimode filter (filter.rs: two-integrator loop, a parameter set per
//! revision fitted via the SOASC harness), the combined waveforms (fitted in part), and the C64
//! board output path (analog.rs, harness-side comparison chain).
//!
//! Deliberately provisional, revisited against die docs and SOASC recordings (each site
//! is marked `PROVISIONAL` in the source):
//! - Combined waveforms. Pulse + triangle reads a table for each chip, fitted to a
//!   recording (oscillator.rs, `pulse_tri_table`); pulse + sawtooth reads it too, and on
//!   the 6581 all three together. Triangle + sawtooth reads a table of its own on each
//!   chip with the sawtooth's value, read off a recording, and on the 8580 with the
//!   pulse too (that one by distance only). Noise with anything is the AND
//!   with a two-pass neighbor pull-down (analytic stand-in). A low pulse empties the noise
//!   register on the 8580 only (measured as silence, PROVISIONAL in its mechanism).
//! - The 6581's input distortion (still the 8580's value) and its DAC ladders (linear
//!   here). Its cutoff curve, low-pass leak, high-pass gain and signal-dependent cutoff
//!   are fitted to one chip's recordings: agent_docs/architecture-chip.md, "The 6581 model".
//! - Test-bit noise behavior modeled as an instant LFSR reseed (the die fills gradually).
//! - Waveform-select 0 decays in about 1 ms on both chips (the 6581's takes seconds).
//!
//! SETTLED by measurement (2026-07-13, no longer provisional): the pulse comparator
//! polarity (high while acc >= pw; pinned by Kentilla's combined-wave arps at pw=0,
//! which collapse under the opposite polarity).
//!
//! The chip is deterministic: the same register trace must produce bit-identical output
//! everywhere (the phase 1 native-vs-wasm split asserts exact equality on this).

pub mod analog;
pub mod chip;
pub mod envelope;
pub mod filter;
pub mod guide;
pub mod oscillator;
pub mod readback;
mod resample_tables;
pub mod runner;
mod snap;
pub mod trace;
#[cfg(target_arch = "wasm32")]
pub mod wasm_abi;

pub use chip::{ChipModel, Sid, NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
pub use readback::Readback;
pub use runner::SidRunner;
pub use trace::{RegWrite, PAL_FRAME_CYCLES};
