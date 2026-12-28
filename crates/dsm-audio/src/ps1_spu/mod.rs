//! Clean-room PlayStation 1 SPU emulation (R1, `v0.2.0-alpha.3`).
//!
//! This module is a register-level emulation of the Sony CXD8530/CXD2938
//! Sound Processing Unit built from public documentation (PSX-SPX and the
//! public SPU register/ADPCM/reverb descriptions).  It is intentionally kept
//! separate from [`crate::spu`], the original *SPU-inspired* synthesizer:
//!
//! - [`ps1_spu`](self) — real SPU hardware model: 512 KiB sound RAM, 24
//!   voices, 8 registers per voice, SPU-ADPCM blocks with the documented
//!   prediction arithmetic, 4-point Gaussian interpolation, pitch counter and
//!   PMON, hardware ADSR + volume sweeps, shared noise generator, capture
//!   buffers, manual-write FIFO / DMA helpers, IRQ9 and the stereo reverb
//!   work area with documented presets.
//! - [`crate::spu`] — original retro-styled synthesizer that merely borrows
//!   PS1-style ADPCM containers; it is **not** an emulator.
//!
//! No source code from GPL/CC emulators was used.  See `docs/PS1-SPU.md` for
//! the specification log, clean-room provenance and the explicitly listed
//! simplifications (cycle-exact register-write timing, 39-tap reverb FIR,
//! and hardware-capture validation are not claimed).

pub mod adpcm;
pub mod core;
pub mod gauss;
pub mod registers;
pub mod reverb;

pub use adpcm::{
    decode_block, normalize_filter, normalize_shift, DecodedBlockHeader, BLOCK_BYTES,
    FILTER_COEFFS, FLAG_LOOP_END, FLAG_LOOP_REPEAT, FLAG_LOOP_START, SAMPLES_PER_BLOCK,
};
pub use core::{
    AdsrPhase, Ps1Spu, Ps1SpuStats, FIFO_CAPACITY, FRAMES_PER_SECOND, RAM_CTRL_512K, SAMPLE_RATE,
};
pub use gauss::{gauss, GAUSS_TABLE};
pub use registers::*;
pub use reverb::{ReverbPreset, ReverbRegisters};
