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
//! the shared multimode filter (filter.rs: two-integrator loop, 8580-first parameter
//! set fitted via the SOASC harness), a combined-waveform analytic model, and the C64
//! board output path (analog.rs, harness-side comparison chain).
//!
//! Deliberately provisional, revisited against die docs and SOASC recordings (each site
//! is marked `PROVISIONAL` in the source):
//! - Combined waveforms: AND + two-pass neighbor pull-down (analytic stand-in, depth
//!   set by SOASC measurement); LFSR corruption when noise is combined is not modeled.
//! - The 6581 filter S-curve, distortion, and DAC ladders (first linear personality is
//!   fitted; 8580 DACs are near-ideal, so linear is faithful there).
//! - Test-bit noise behavior modeled as an instant LFSR reseed (the die fills gradually).
//! - Waveform-select 0 holds the last DAC value forever (the real bus decays over ms..s).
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
pub mod oscillator;
mod resample_tables;
pub mod runner;
mod snap;
pub mod trace;
#[cfg(target_arch = "wasm32")]
pub mod wasm_abi;

pub use chip::{ChipModel, Sid, PAL_CLOCK_HZ};
pub use runner::SidRunner;
pub use trace::{RegWrite, PAL_FRAME_CYCLES};
