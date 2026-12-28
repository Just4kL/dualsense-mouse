//! "SPU-inspired" retro mode (stage 5, route A): original PS1-style ADPCM
//! codec + 24-voice step engine with a 512 KiB ADPCM budget and optional simple
//! reverb. This is explicitly **not** a PS1 SPU emulator and makes no claim of
//! hardware accuracy.

pub mod adpcm;
pub mod bank;
pub mod engine;
pub mod reverb;

pub use adpcm::{
    decode_block, encode_adpcm, encode_adpcm_blocks, encode_adpcm_looped, AdpcmBlockHeader,
    AdpcmState, BLOCK_BYTES, FLAG_END, FLAG_LOOP_START, FLAG_REPEAT, SAMPLES_PER_BLOCK,
};
pub use bank::{SpuBank, SpuInstrument, SpuSample, SPU_BASE_RATE, SPU_RAM_BYTES};
pub use engine::{
    pitch_q12_for_key, render_spu_notes, render_spu_notes_to_wav, render_spu_notes_to_wav_mastered,
    render_spu_notes_with_stats, SpuNote, SpuRenderOptions, SpuRenderStats, SPU_MAX_VOICES,
    SPU_PITCH_MAX, SPU_PITCH_UNITY,
};
pub use reverb::{SpuReverbOptions, MAX_REVERB_FEEDBACK, MAX_REVERB_WET};
