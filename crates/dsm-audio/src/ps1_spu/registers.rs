//! PlayStation 1 SPU register map (public PSX-SPX description).
//!
//! All CPU-visible SPU registers live in `0x1F80_1C00..=0x1F80_1FFF` and are
//! 16 bits wide.  The helpers here map full 32-bit CPU addresses to indices
//! of the emulator's register file and provide named constants for callers.

/// First SPU register on the CPU bus.
pub const REGISTER_BASE: u32 = 0x1F80_1C00;
/// Last SPU register on the CPU bus.
pub const REGISTER_END: u32 = 0x1F80_1FFF;
/// Number of 16-bit register slots (`0x400` bytes / 2).
pub const REGISTER_COUNT: usize = 512;

/// Number of hardware voices.
pub const VOICE_COUNT: usize = 24;
/// Voice register block stride in bytes.
pub const VOICE_STRIDE: u32 = 0x10;

/// Size of SPU RAM in bytes (512 KiB).
pub const RAM_BYTES: usize = 0x80000;
/// Size of SPU RAM in 16-bit halfwords.
pub const RAM_WORDS: usize = RAM_BYTES / 2;
/// Mask for a byte address inside SPU RAM.
pub const RAM_BYTE_MASK: u32 = (RAM_BYTES as u32) - 1;
/// Mask for a halfword index inside SPU RAM.
pub const RAM_WORD_MASK: usize = RAM_WORDS - 1;

// Voice register offsets inside each 16-byte voice block.
pub const VOICE_VOLL: u32 = 0x0;
pub const VOICE_VOLR: u32 = 0x2;
pub const VOICE_PITCH: u32 = 0x4;
pub const VOICE_SSA: u32 = 0x6;
pub const VOICE_ADSR1: u32 = 0x8;
pub const VOICE_ADSR2: u32 = 0xA;
pub const VOICE_ENVX: u32 = 0xC;
pub const VOICE_LSAX: u32 = 0xE;

// Global control registers.
pub const MVOLL: u32 = 0x1F80_1D80;
pub const MVOLR: u32 = 0x1F80_1D82;
pub const EVOLL: u32 = 0x1F80_1D84;
pub const EVOLR: u32 = 0x1F80_1D86;
pub const KON0: u32 = 0x1F80_1D88;
pub const KON1: u32 = 0x1F80_1D8A;
pub const KOF0: u32 = 0x1F80_1D8C;
pub const KOF1: u32 = 0x1F80_1D8E;
pub const PMON0: u32 = 0x1F80_1D90;
pub const PMON1: u32 = 0x1F80_1D92;
pub const NON0: u32 = 0x1F80_1D94;
pub const NON1: u32 = 0x1F80_1D96;
pub const EON0: u32 = 0x1F80_1D98;
pub const EON1: u32 = 0x1F80_1D9A;
pub const ENDX0: u32 = 0x1F80_1D9C;
pub const ENDX1: u32 = 0x1F80_1D9E;
pub const ESA: u32 = 0x1F80_1DA2;
pub const IRQA: u32 = 0x1F80_1DA4;
pub const TSA: u32 = 0x1F80_1DA6;
pub const DATA: u32 = 0x1F80_1DA8;
pub const ATTR: u32 = 0x1F80_1DAA;
pub const RAM_CTRL: u32 = 0x1F80_1DAC;
pub const STATX: u32 = 0x1F80_1DAE;
pub const AVOLL: u32 = 0x1F80_1DB0;
pub const AVOLR: u32 = 0x1F80_1DB2;
pub const BVOLL: u32 = 0x1F80_1DB4;
pub const BVOLR: u32 = 0x1F80_1DB6;
pub const MVOLXL: u32 = 0x1F80_1DB8;
pub const MVOLXR: u32 = 0x1F80_1DBA;

/// First reverb configuration register (`dAPF1`).
pub const REVERB_BASE: u32 = 0x1F80_1DC0;
/// Last reverb configuration register (`vRIN`).
pub const REVERB_END: u32 = 0x1F80_1DFE;
/// Number of reverb configuration registers.
pub const REVERB_COUNT: usize = 32;

// Named reverb configuration registers (offsets from REVERB_BASE).
pub const REV_DAPF1: u32 = 0x00;
pub const REV_DAPF2: u32 = 0x02;
pub const REV_VIIR: u32 = 0x04;
pub const REV_VCOMB1: u32 = 0x06;
pub const REV_VCOMB2: u32 = 0x08;
pub const REV_VCOMB3: u32 = 0x0A;
pub const REV_VCOMB4: u32 = 0x0C;
pub const REV_VWALL: u32 = 0x0E;
pub const REV_VAPF1: u32 = 0x10;
pub const REV_VAPF2: u32 = 0x12;
pub const REV_MLSAME: u32 = 0x14;
pub const REV_MRSAME: u32 = 0x16;
pub const REV_MLCOMB1: u32 = 0x18;
pub const REV_MRCOMB1: u32 = 0x1A;
pub const REV_MLCOMB2: u32 = 0x1C;
pub const REV_MRCOMB2: u32 = 0x1E;
pub const REV_DLSAME: u32 = 0x20;
pub const REV_DRSAME: u32 = 0x22;
pub const REV_MLDIFF: u32 = 0x24;
pub const REV_MRDIFF: u32 = 0x26;
pub const REV_MLCOMB3: u32 = 0x28;
pub const REV_MRCOMB3: u32 = 0x2A;
pub const REV_MLCOMB4: u32 = 0x2C;
pub const REV_MRCOMB4: u32 = 0x2E;
pub const REV_DLDIFF: u32 = 0x30;
pub const REV_DRDIFF: u32 = 0x32;
pub const REV_MLAPF1: u32 = 0x34;
pub const REV_MRAPF1: u32 = 0x36;
pub const REV_MLAPF2: u32 = 0x38;
pub const REV_MRAPF2: u32 = 0x3A;
pub const REV_VLIN: u32 = 0x3C;
pub const REV_VRIN: u32 = 0x3E;

/// CPU address of register `offset` of voice `voice` (`0..24`).
#[inline]
pub const fn voice_address(voice: usize, offset: u32) -> u32 {
    REGISTER_BASE + (voice as u32) * VOICE_STRIDE + offset
}

/// CPU address of current volume `left`/`right` of voice `voice`.
#[inline]
pub const fn voice_current_volume_address(voice: usize, right: bool) -> u32 {
    0x1F80_1E00 + (voice as u32) * 4 + if right { 2 } else { 0 }
}

/// Maps a CPU register address to its halfword slot in the register file.
///
/// Addresses are 16-bit aligned on the SPU bus; odd addresses are rounded
/// down.  Returns `None` outside `0x1F80_1C00..=0x1F80_1FFF`.
#[inline]
pub fn register_index(address: u32) -> Option<usize> {
    if !(REGISTER_BASE..=REGISTER_END).contains(&(address & !1)) {
        return None;
    }
    Some((((address & !1) - REGISTER_BASE) >> 1) as usize)
}

/// Decodes register slot `index` as a voice register `(voice, byte_offset)`.
#[inline]
pub fn voice_register_of(index: usize) -> Option<(usize, u32)> {
    if index < VOICE_COUNT * 8 {
        let voice = index / 8;
        let offset = ((index % 8) as u32) * 2;
        Some((voice, offset))
    } else {
        None
    }
}

/// True when `address` is one of the 24 voice register blocks.
#[inline]
pub fn is_voice_register(address: u32) -> bool {
    (voice_address(0, 0)..voice_address(VOICE_COUNT, 0)).contains(&(address & !1))
}

/// True when `address` is a reverb configuration register.
#[inline]
pub fn is_reverb_register(address: u32) -> bool {
    (REVERB_BASE..=REVERB_END).contains(&(address & !1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_window_mapping() {
        assert_eq!(register_index(REGISTER_BASE), Some(0));
        assert_eq!(register_index(REGISTER_END), Some(REGISTER_COUNT - 1));
        assert_eq!(register_index(REGISTER_BASE - 2), None);
        assert_eq!(register_index(REGISTER_END + 2), None);
        assert_eq!(register_index(MVOLL), Some(0xC0));
        assert_eq!(register_index(REVERB_BASE), Some(0xE0));
        assert_eq!(register_index(voice_current_volume_address(23, true)), Some(0x12F));
    }

    #[test]
    fn voice_register_ranges() {
        assert!(is_voice_register(voice_address(0, 0)));
        assert!(is_voice_register(voice_address(23, VOICE_LSAX)));
        assert!(!is_voice_register(MVOLL));
        assert_eq!(voice_register_of(0), Some((0, VOICE_VOLL)));
        assert_eq!(voice_register_of(7), Some((0, VOICE_LSAX)));
        assert_eq!(voice_register_of(8), Some((1, VOICE_VOLL)));
        assert_eq!(voice_register_of(24 * 8), None);
    }
}
