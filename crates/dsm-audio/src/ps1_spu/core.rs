//! Clean-room PlayStation 1 SPU core (register-level emulation).
//!
//! The implementation follows the public PSX-SPX description of the SPU:
//! 24 voices, 512 KiB sound RAM, SPU-ADPCM blocks, 4-point Gaussian
//! interpolation, pitch modulation, hardware ADSR, volume sweeps, noise
//! generator, capture buffers, data transfers, IRQ9 and the stereo reverb
//! work area.  It is **not** copied from any emulator project; see
//! `docs/PS1-SPU.md` for the documentation basis and the list of known
//! timing/precision simplifications.

use super::adpcm::{decode_block, FLAG_LOOP_END, FLAG_LOOP_REPEAT, SAMPLES_PER_BLOCK};
use super::gauss::gauss;
use super::registers::*;
use super::reverb::{ReverbPreset, ReverbRegisters};
use crate::error::{AudioError, Result};

/// Native output sample rate of the PS1 SPU.
pub const SAMPLE_RATE: u32 = 44_100;
/// Number of stereo frames in one second.
pub const FRAMES_PER_SECOND: usize = SAMPLE_RATE as usize;
/// Maximum number of halfwords accepted by the manual-write FIFO.
pub const FIFO_CAPACITY: usize = 32;
/// Default value of `RAM_CTRL` for a stock 512 KiB console.
pub const RAM_CTRL_512K: u16 = 0x0004;

const ENV_MAX: i32 = 0x7FFF;
const ENV_MIN: i32 = -0x8000;

/// ADSR phase of a voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdsrPhase {
    /// Voice is silent and not producing samples (never keyed on, or keyed
    /// off long enough to finish its release).
    Off,
    /// Attack phase (linear or exponential increase towards `0x7FFF`).
    Attack,
    /// Decay phase (always exponential decrease towards the sustain level).
    Decay,
    /// Sustain phase (held at the sustain level until Key Off).
    Sustain,
    /// Release phase after Key Off or an End+Mute block.
    Release,
}

/// Cumulative statistics of a [`Ps1Spu`] instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ps1SpuStats {
    /// Number of 44.1 kHz stereo frames produced.
    pub frames: u64,
    /// Voices active in the last frame (phase not `Off`).
    pub active_voices: u8,
    /// Highest number of simultaneously active voices.
    pub peak_active_voices: u8,
    /// Number of Key On bits serviced.
    pub key_ons: u64,
    /// Number of Key Off bits serviced.
    pub key_offs: u64,
    /// Number of ADPCM blocks decoded.
    pub blocks_decoded: u64,
    /// Number of block-loop-end events (ENDX bits set).
    pub endx_events: u64,
    /// Number of 22050 Hz reverb cycles executed.
    pub reverb_cycles: u64,
    /// Number of noise LFSR clocks.
    pub noise_clocks: u64,
    /// Number of rising IRQ9 events.
    pub irq_pulses: u64,
}

impl Ps1SpuStats {
    /// Peak number of voices used during the rendered stream.
    pub fn peak_voices(&self) -> u8 {
        self.peak_active_voices
    }
}

#[derive(Clone)]
struct Voice {
    phase: AdsrPhase,
    /// Signed envelope level in `-0x8000..=0x7FFF` (ENVX).
    adsr_level: i16,
    adsr_counter: u32,
    /// Effective current voice volumes (`-0x8000..=0x7FFF`), as read through
    /// `VOLXL`/`VOLXR` (register values are doubled).
    cur_vol_l: i16,
    cur_vol_r: i16,
    sweep_counter_l: u32,
    sweep_counter_r: u32,
    /// 20-bit pitch counter: bits 12+ are the sample index in the block,
    /// bits 4..=11 the Gaussian interpolation index.
    pitch_counter: u32,
    /// Four previous samples followed by the 28 decoded samples of the
    /// current block.
    samples: [i16; 4 + SAMPLES_PER_BLOCK],
    block_flags: u8,
    next_block: u32,
    current_address: u32,
    /// Set by a write to LSAX; prevents Loop-Start flags from overwriting the
    /// repeat address until the next Key On.
    repeat_locked: bool,
    /// Previous voice output after the envelope (VxOUTX, used by PMON).
    out_x: i16,
    /// True until an End+Mute block or SPU disable kills the voice; a manual
    /// ENVX write may revive an off voice only while this flag is set.
    revivable: bool,
}

impl Voice {
    fn new() -> Self {
        Self {
            phase: AdsrPhase::Off,
            adsr_level: 0,
            adsr_counter: 0,
            cur_vol_l: 0,
            cur_vol_r: 0,
            sweep_counter_l: 0,
            sweep_counter_r: 0,
            pitch_counter: 0,
            samples: [0; 4 + SAMPLES_PER_BLOCK],
            block_flags: 0,
            next_block: 0,
            current_address: 0,
            repeat_locked: false,
            out_x: 0,
            revivable: false,
        }
    }
}

#[inline]
fn clamp_i16(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn clamp_i64(value: i64) -> i16 {
    value.clamp(i16::MIN as i64, i16::MAX as i64) as i16
}

#[inline]
fn mul_vol(sample: i16, volume: u16) -> i32 {
    ((sample as i32) * (volume as i16 as i32)) >> 15
}

/// Direct-mode volume decode: bit 15 clear means bits 0..=14 hold volume/2.
#[inline]
fn direct_volume(reg: u16) -> i16 {
    (reg << 1) as i16
}

/// One step of the documented shift/step/mode/direction envelope machinery.
///
/// Used both by the ADSR generator and by volume sweeps; `counter` is the
/// 15-bit step counter.  `level` is signed (`-0x8000..=0x7FFF`).
#[inline]
fn envelope_step(
    exponential: bool,
    decreasing: bool,
    phase_negative: bool,
    shift: i32,
    step_value: i32,
    level: &mut i32,
    counter: &mut u32,
    never_step: bool,
) {
    let mut step = 7 - step_value;
    if decreasing ^ phase_negative {
        step = !step;
    }
    if shift < 11 {
        step <<= 11 - shift;
    }
    let mut increment: u32 = if shift > 11 {
        0x8000u32 >> ((shift - 11).min(20) as u32)
    } else {
        0x8000
    };

    if exponential && !decreasing && *level > 0x6000 {
        if shift < 10 {
            step >>= 2;
        } else if shift >= 11 {
            increment >>= 2;
        } else {
            step >>= 1;
            increment >>= 1;
        }
    } else if exponential && decreasing {
        if step > 0 && *level < 0 {
            step = (step * (-*level)) >> 15;
        } else {
            step = (step * (*level).max(0)) >> 15;
        }
    }

    let all_ones_rate = (step_value | (shift << 2)) == 0x7F;
    if never_step || all_ones_rate {
        increment = 0;
    } else if increment == 0 {
        increment = 1;
    }

    *counter = (*counter & 0x7FFF) + increment;
    if *counter & 0x8000 == 0 {
        return;
    }
    *counter &= 0x7FFF;

    *level = (*level + step).clamp(ENV_MIN, ENV_MAX);
    if decreasing {
        if phase_negative {
            if *level > 0 {
                *level = 0;
            }
        } else if *level < 0 {
            *level = 0;
        }
    }
}

/// Steps one direct/sweep volume register (`VOLL`, `VOLR`, `MVOLL`, `MVOLR`).
#[inline]
fn step_volume(register: u16, current: &mut i16, counter: &mut u32) {
    if register & 0x8000 == 0 {
        *current = direct_volume(register);
        *counter = 0;
        return;
    }
    let exponential = register & 0x4000 != 0;
    let decreasing = register & 0x2000 != 0;
    let phase_negative = register & 0x1000 != 0;
    let shift = ((register >> 2) & 0x1F) as i32;
    let step_value = (register & 0x3) as i32;
    let mut level = *current as i32;
    let mut ctr = *counter;
    envelope_step(
        exponential,
        decreasing,
        phase_negative,
        shift,
        step_value,
        &mut level,
        &mut ctr,
        false,
    );
    *current = level.clamp(ENV_MIN, ENV_MAX) as i16;
    *counter = ctr;
}

/// PlayStation 1 SPU emulator core (clean-room, public documentation).
///
/// The type owns the 512 KiB sound RAM, the CPU-visible register file and
/// all internal voice/noise/reverb state.  It advances deterministically at
/// 44.1 kHz via [`Ps1Spu::step_frame`] or block helpers; no OS, UI or audio
/// device is involved.
pub struct Ps1Spu {
    ram: Vec<u16>,
    regs: [u16; REGISTER_COUNT],
    voices: [Voice; VOICE_COUNT],
    main_vol_l: i16,
    main_vol_r: i16,
    main_sweep_counter_l: u32,
    main_sweep_counter_r: u32,
    fifo: [u16; FIFO_CAPACITY],
    fifo_len: usize,
    last_data: u16,
    /// Current transfer address in halfwords (`0..0x40000`).
    transfer_addr: u32,
    irq: bool,
    endx: u32,
    capture_index: u16,
    noise_lfsr: u16,
    noise_timer: i32,
    reverb_buf_addr: u32,
    reverb_clock: bool,
    wet_hold_l: i16,
    wet_hold_r: i16,
    cd_l: i16,
    cd_r: i16,
    pio_l: i16,
    pio_r: i16,
    active_voices: u8,
    stats: Ps1SpuStats,
}

impl core::fmt::Debug for Ps1Spu {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Ps1Spu")
            .field("stats", &self.stats)
            .field("irq", &self.irq)
            .field("endx", &format_args!("0x{:06X}", self.endx))
            .finish_non_exhaustive()
    }
}

impl Default for Ps1Spu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ps1Spu {
    /// Creates a freshly reset SPU: zeroed 512 KiB RAM, all registers zero
    /// except `RAM_CTRL = 0x0004` (stock 512 KiB bank), voices off.
    pub fn new() -> Self {
        let mut regs = [0u16; REGISTER_COUNT];
        regs[register_index(RAM_CTRL).unwrap()] = RAM_CTRL_512K;
        Self {
            ram: vec![0u16; RAM_WORDS],
            regs,
            voices: core::array::from_fn(|_| Voice::new()),
            main_vol_l: 0,
            main_vol_r: 0,
            main_sweep_counter_l: 0,
            main_sweep_counter_r: 0,
            fifo: [0; FIFO_CAPACITY],
            fifo_len: 0,
            last_data: 0,
            transfer_addr: 0,
            irq: false,
            endx: 0,
            capture_index: 0,
            noise_lfsr: 0,
            noise_timer: 0,
            reverb_buf_addr: 0,
            reverb_clock: false,
            wet_hold_l: 0,
            wet_hold_r: 0,
            cd_l: 0,
            cd_r: 0,
            pio_l: 0,
            pio_r: 0,
            active_voices: 0,
            stats: Ps1SpuStats::default(),
        }
    }

    /// Resets the SPU to the power-on state (equivalent to [`Ps1Spu::new`]).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Returns cumulative emulation statistics.
    pub fn stats(&self) -> Ps1SpuStats {
        self.stats
    }

    /// Number of active voices in the most recent frame.
    pub fn active_voices(&self) -> u8 {
        self.active_voices
    }

    /// True when the SPU currently requests an IRQ9 (`STATX` bit 6).
    pub fn irq_pending(&self) -> bool {
        self.irq
    }

    // -----------------------------------------------------------------
    // SPU RAM access helpers
    // -----------------------------------------------------------------

    /// Reads a byte from sound RAM (`addr` wraps inside 512 KiB).
    #[inline]
    pub fn read_ram_byte(&self, addr: u32) -> u8 {
        let word = self.ram[((addr & RAM_BYTE_MASK) >> 1) as usize];
        if addr & 1 == 0 {
            word as u8
        } else {
            (word >> 8) as u8
        }
    }

    /// Writes a byte to sound RAM (`addr` wraps inside 512 KiB).
    #[inline]
    pub fn write_ram_byte(&mut self, addr: u32, value: u8) {
        let a = addr & RAM_BYTE_MASK;
        let word = &mut self.ram[(a >> 1) as usize];
        if a & 1 == 0 {
            *word = (*word & 0xFF00) | value as u16;
        } else {
            *word = (*word & 0x00FF) | ((value as u16) << 8);
        }
    }

    /// Reads a 16-bit halfword from sound RAM.
    #[inline]
    pub fn read_ram_word(&self, word_index: usize) -> u16 {
        self.ram[word_index & RAM_WORD_MASK]
    }

    /// Writes a 16-bit halfword into sound RAM.
    #[inline]
    pub fn write_ram_word(&mut self, word_index: usize, value: u16) {
        self.ram[word_index & RAM_WORD_MASK] = value;
    }

    /// Directly loads bytes into sound RAM (little-endian, byte granularity).
    ///
    /// This is a convenience loader for samples/tests; it does not touch the
    /// transfer FIFO or IRQ state.  Use [`Ps1Spu::write16`] to `TSA`/`DATA` or
    /// [`Ps1Spu::dma_write`] to exercise the hardware transfer path.
    pub fn load_ram_bytes(&mut self, byte_addr: u32, bytes: &[u8]) {
        for (i, &b) in bytes.iter().enumerate() {
            self.write_ram_byte(byte_addr.wrapping_add(i as u32), b);
        }
    }

    /// Copies bytes out of sound RAM.
    pub fn read_ram_bytes(&self, byte_addr: u32, out: &mut [u8]) {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = self.read_ram_byte(byte_addr.wrapping_add(i as u32));
        }
    }

    /// Zeroes `bytes` bytes of sound RAM starting at `byte_addr` (wrapping at
    /// the 512 KiB boundary), respecting even alignment.
    pub fn clear_ram(&mut self, byte_addr: u32, bytes: usize) {
        let start_word = ((byte_addr & RAM_BYTE_MASK) >> 1) as usize;
        let words = bytes.div_ceil(2);
        for i in 0..words {
            self.ram[(start_word + i) & RAM_WORD_MASK] = 0;
        }
    }

    // -----------------------------------------------------------------
    // Register file (CPU bus view)
    // -----------------------------------------------------------------

    /// Reads a 16-bit SPU register at full CPU address (e.g. `0x1F80_1D80`).
    ///
    /// Addresses outside the SPU window return 0; odd addresses are rounded
    /// down like on the 16-bit SPU bus.
    pub fn read_register(&self, address: u32) -> u16 {
        let Some(index) = register_index(address) else {
            return 0;
        };
        if index < VOICE_COUNT * 8 {
            let (voice, offset) = voice_register_of(index).expect("voice slot");
            return match offset {
                VOICE_ENVX => self.voices[voice].adsr_level as u16,
                _ => self.regs[index],
            };
        }
        if (0x100..0x130).contains(&index) {
            let rel = index - 0x100;
            let voice = rel / 2;
            return if rel & 1 == 0 {
                self.voices[voice].cur_vol_l as u16
            } else {
                self.voices[voice].cur_vol_r as u16
            };
        }
        let address = REGISTER_BASE + (index as u32) * 2;
        match address {
            ENDX0 => (self.endx & 0xFFFF) as u16,
            ENDX1 => ((self.endx >> 16) & 0xFF) as u16,
            STATX => self.statx(),
            DATA => self.last_data,
            MVOLXL => self.main_vol_l as u16,
            MVOLXR => self.main_vol_r as u16,
            _ => self.regs[index],
        }
    }

    /// Writes a 16-bit SPU register at full CPU address.
    ///
    /// Writes to read-only/internal registers are ignored as documented.
    pub fn write_register(&mut self, address: u32, value: u16) {
        let Some(index) = register_index(address) else {
            return;
        };
        let address = REGISTER_BASE + (index as u32) * 2;
        if index < VOICE_COUNT * 8 {
            let (voice, offset) = voice_register_of(index).expect("voice slot");
            self.write_voice_register(voice, offset, value);
            return;
        }
        if (0x100..0x130).contains(&index) {
            // Current volume registers are internal read-only state.
            return;
        }
        match address {
            MVOLL => {
                self.regs[index] = value;
                if value & 0x8000 == 0 {
                    self.main_vol_l = direct_volume(value);
                    self.main_sweep_counter_l = 0;
                }
            }
            MVOLR => {
                self.regs[index] = value;
                if value & 0x8000 == 0 {
                    self.main_vol_r = direct_volume(value);
                    self.main_sweep_counter_r = 0;
                }
            }
            KON0 => {
                self.regs[index] = value;
                self.key_on(value as u32);
            }
            KON1 => {
                let value = value & 0x00FF;
                self.regs[index] = value;
                self.key_on((value as u32) << 16);
            }
            KOF0 => {
                self.regs[index] = value;
                self.key_off(value as u32);
            }
            KOF1 => {
                let value = value & 0x00FF;
                self.regs[index] = value;
                self.key_off((value as u32) << 16);
            }
            PMON1 | NON1 | EON1 => {
                self.regs[index] = value & 0x00FF;
            }
            ENDX0 => {
                self.endx &= !0xFFFF;
                self.regs[index] = value;
            }
            ENDX1 => {
                self.endx &= !0x00FF_0000;
                self.regs[index] = value;
            }
            ESA => {
                self.regs[index] = value;
                self.reverb_buf_addr = ((value as u32) << 3) & 0x7FFF8;
            }
            TSA => {
                self.regs[index] = value;
                // TSA is in 8-byte units; transfer_addr counts 16-bit halfwords.
                self.transfer_addr = ((value as u32) << 2) & (RAM_WORDS as u32 - 1);
            }
            DATA => {
                self.last_data = value;
                let mode = (self.regs[register_index(ATTR).unwrap()] >> 4) & 3;
                if mode != 2 && mode != 3 && self.fifo_len < FIFO_CAPACITY {
                    self.fifo[self.fifo_len] = value;
                    self.fifo_len += 1;
                }
                self.regs[index] = value;
            }
            ATTR => self.write_attr(value),
            STATX => {
                // Read-only; writing is not meaningful on real hardware.
            }
            MVOLXL | MVOLXR => {
                // Read-only current main volume.
            }
            _ => {
                self.regs[index] = value;
            }
        }
    }

    /// Reads a 16-bit register (alias for [`Ps1Spu::read_register`]).
    #[inline]
    pub fn read16(&self, address: u32) -> u16 {
        self.read_register(address)
    }

    /// Writes a 16-bit register (alias for [`Ps1Spu::write_register`]).
    #[inline]
    pub fn write16(&mut self, address: u32, value: u16) {
        self.write_register(address, value);
    }

    /// Reads a 32-bit little-endian value as two 16-bit SPU registers.
    pub fn read32(&self, address: u32) -> u32 {
        let low = self.read16(address) as u32;
        let high = self.read16(address.wrapping_add(2)) as u32;
        low | (high << 16)
    }

    /// Writes a 32-bit value as two separate 16-bit SPU writes.
    ///
    /// The public documentation notes that 32-bit writes to the SPU can lose
    /// a halfword depending on memory-controller timing; splitting into two
    /// 16-bit writes is the documented stable sequence.
    pub fn write32(&mut self, address: u32, value: u32) {
        self.write16(address, value as u16);
        self.write16(address.wrapping_add(2), (value >> 16) as u16);
    }

    fn write_voice_register(&mut self, voice: usize, offset: u32, value: u16) {
        let index = register_index(voice_address(voice, offset)).expect("voice register");
        match offset {
            VOICE_VOLL => {
                self.regs[index] = value;
                if value & 0x8000 == 0 {
                    self.voices[voice].cur_vol_l = direct_volume(value);
                    self.voices[voice].sweep_counter_l = 0;
                }
            }
            VOICE_VOLR => {
                self.regs[index] = value;
                if value & 0x8000 == 0 {
                    self.voices[voice].cur_vol_r = direct_volume(value);
                    self.voices[voice].sweep_counter_r = 0;
                }
            }
            VOICE_ENVX => {
                self.regs[index] = value;
                let v = &mut self.voices[voice];
                v.adsr_level = value as i16;
                if v.phase == AdsrPhase::Off && v.revivable {
                    // A manual ENVX write can revive a keyed-off voice whose
                    // release had already reached zero.  Voices ended by
                    // End+Mute or SPU disable stay silent until Key On.
                    v.phase = AdsrPhase::Release;
                    v.adsr_counter = 0;
                }
            }
            VOICE_LSAX => {
                self.regs[index] = value;
                self.voices[voice].repeat_locked = true;
            }
            _ => {
                self.regs[index] = value;
            }
        }
    }

    /// `STATX` value computed from the live state.
    pub fn statx(&self) -> u16 {
        let attr = self.regs[register_index(ATTR).unwrap()];
        let mode = attr & 0x3F;
        let mut status = mode;
        if self.irq {
            status |= 0x0040;
        }
        match (mode >> 4) & 3 {
            2 => status |= 0x0280, // DMA write request (bits 7 + 9)
            3 => status |= 0x0180, // DMA read request (bits 7 + 8)
            _ => {}
        }
        status |= ((self.capture_index >> 8) & 1) << 11;
        status
    }

    fn write_attr(&mut self, value: u16) {
        let attr_index = register_index(ATTR).unwrap();
        self.regs[attr_index] = value;
        // Bit 6 = IRQ9 enable; writing 0 also acknowledges a pending IRQ.
        if value & 0x0040 == 0 {
            self.irq = false;
        }
        match (value >> 4) & 3 {
            0 => {}
            1 => self.manual_write_fifo(),
            2 | 3 => self.fifo_len = 0,
            _ => {}
        }
        if value & 0x8000 == 0 {
            // Clearing SPU enable ends all voices and keeps them silent until
            // the next Key On.
            for voice in &mut self.voices {
                voice.phase = AdsrPhase::Off;
                voice.adsr_level = 0;
                voice.adsr_counter = 0;
                voice.out_x = 0;
                voice.revivable = false;
            }
            self.active_voices = 0;
            self.wet_hold_l = 0;
            self.wet_hold_r = 0;
        }
    }

    // -----------------------------------------------------------------
    // Transfers, FIFO, DMA helpers
    // -----------------------------------------------------------------

    fn manual_write_fifo(&mut self) {
        let len = self.fifo_len;
        if len == 0 {
            return;
        }
        let mut fifo = [0u16; FIFO_CAPACITY];
        fifo[..len].copy_from_slice(&self.fifo[..len]);
        for &word in &fifo[..len] {
            let target = (self.transfer_addr as usize) & RAM_WORD_MASK;
            self.ram[target] = word;
            self.check_irq_addr((target as u32) * 2);
            self.transfer_addr = ((target + 1) & RAM_WORD_MASK) as u32;
        }
        self.fifo_len = 0;
    }

    /// Writes `words` into SPU RAM through the DMA-write path starting at the
    /// current transfer address (`TSA`), auto-incrementing it.
    ///
    /// This synchronous helper models the logical DMA transfer (the CPU-side
    /// request/grant timing is not cycle-accurate).  Callers normally select
    /// `ATTR` transfer mode 2 first; this method only performs the RAM copy
    /// and IRQ checks.
    pub fn dma_write(&mut self, words: &[u16]) {
        for &word in words {
            let target = (self.transfer_addr as usize) & RAM_WORD_MASK;
            self.ram[target] = word;
            self.check_irq_addr((target as u32) * 2);
            self.transfer_addr = ((target + 1) & RAM_WORD_MASK) as u32;
        }
    }

    /// Reads `out.len()` halfwords from SPU RAM through the DMA-read path
    /// starting at the current transfer address, auto-incrementing it.
    pub fn dma_read(&mut self, out: &mut [u16]) {
        for slot in out.iter_mut() {
            let source = (self.transfer_addr as usize) & RAM_WORD_MASK;
            *slot = self.ram[source];
            self.check_irq_addr((source as u32) * 2);
            self.transfer_addr = ((source + 1) & RAM_WORD_MASK) as u32;
        }
    }

    /// Current transfer address in halfwords (`TSA * 8 + transferred`).
    pub fn transfer_address(&self) -> u32 {
        self.transfer_addr
    }

    /// Number of halfwords currently waiting in the manual-write FIFO.
    pub fn fifo_len(&self) -> usize {
        self.fifo_len
    }

    // -----------------------------------------------------------------
    // IRQ
    // -----------------------------------------------------------------

    #[inline]
    fn check_irq_addr(&mut self, byte_addr: u32) {
        let attr = self.regs[register_index(ATTR).unwrap()];
        if attr & 0x8040 != 0x8040 {
            return;
        }
        let irqa = ((self.regs[register_index(IRQA).unwrap()] as u32) << 3) & 0x7FFFF;
        if (byte_addr & 0x7FFFE) == irqa && (byte_addr & 1 == 0 || irqa & 1 == 0) {
            if !self.irq {
                self.stats.irq_pulses += 1;
            }
            self.irq = true;
        }
    }

    // -----------------------------------------------------------------
    // Voice control
    // -----------------------------------------------------------------

    fn voice_reg(&self, voice: usize, offset: u32) -> u16 {
        self.regs[register_index(voice_address(voice, offset)).expect("voice register")]
    }

    /// `PMON0/1` combined mask.
    fn pmon_mask(&self) -> u32 {
        let pmon0 = self.regs[register_index(PMON0).unwrap()] as u32;
        let pmon1 = self.regs[register_index(PMON1).unwrap()] as u32;
        pmon0 | ((pmon1 & 0xFF) << 16)
    }

    fn non_mask(&self) -> u32 {
        let non0 = self.regs[register_index(NON0).unwrap()] as u32;
        let non1 = self.regs[register_index(NON1).unwrap()] as u32;
        non0 | ((non1 & 0xFF) << 16)
    }

    fn eon_mask(&self) -> u32 {
        let eon0 = self.regs[register_index(EON0).unwrap()] as u32;
        let eon1 = self.regs[register_index(EON1).unwrap()] as u32;
        eon0 | ((eon1 & 0xFF) << 16)
    }

    fn key_on(&mut self, mask: u32) {
        for voice in 0..VOICE_COUNT {
            if mask & (1u32 << voice) == 0 {
                continue;
            }
            self.endx &= !(1u32 << voice);
            let start = ((self.voice_reg(voice, VOICE_SSA) as u32) << 3) & 0x7FFFE;
            {
                let v = &mut self.voices[voice];
                v.phase = AdsrPhase::Attack;
                v.adsr_level = 0;
                v.adsr_counter = 0;
                v.pitch_counter = 0;
                v.samples = [0; 4 + SAMPLES_PER_BLOCK];
                v.block_flags = 0;
                v.next_block = (start + 16) & 0x7FFFF;
                v.current_address = start;
                v.repeat_locked = false;
                v.out_x = 0;
                v.revivable = true;
            }
            self.stats.key_ons += 1;
            self.fetch_block(voice, start);
        }
    }

    fn key_off(&mut self, mask: u32) {
        for voice in 0..VOICE_COUNT {
            if mask & (1u32 << voice) == 0 {
                continue;
            }
            let v = &mut self.voices[voice];
            if v.phase != AdsrPhase::Off {
                v.phase = AdsrPhase::Release;
                self.stats.key_offs += 1;
            }
        }
    }

    /// Fetches and decodes the block at `address`, updating the voice's
    /// current buffer, flags, loop-start address and IRQ state.
    fn fetch_block(&mut self, voice: usize, address: u32) {
        let addr = address & 0x7FFFE;
        let mut block = [0u8; 16];
        for (i, slot) in block.iter_mut().enumerate() {
            *slot = self.read_ram_byte((addr + i as u32) & 0x7FFFF);
        }
        self.check_irq_addr(addr);

        let (old_prev1, old_prev2, history) = {
            let v = &self.voices[voice];
            (
                v.samples[31],
                v.samples[30],
                [v.samples[28], v.samples[29], v.samples[30], v.samples[31]],
            )
        };
        let mut prev1 = old_prev1;
        let mut prev2 = old_prev2;
        let mut decoded = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut prev1, &mut prev2, &mut decoded);

        {
            let v = &mut self.voices[voice];
            v.samples[0..4].copy_from_slice(&history);
            v.samples[4..4 + SAMPLES_PER_BLOCK].copy_from_slice(&decoded);
            v.block_flags = header.flags;
            v.current_address = addr;
            v.next_block = (addr + 16) & 0x7FFFF;
        }
        self.stats.blocks_decoded += 1;

        if header.loop_start() && !self.voices[voice].repeat_locked {
            let lsax_index = register_index(voice_address(voice, VOICE_LSAX)).unwrap();
            self.regs[lsax_index] = ((addr >> 3) & 0xFFFF) as u16;
        }
    }

    /// Called when the voice has consumed all 28 samples of its current block.
    fn advance_block(&mut self, voice: usize) {
        let flags = self.voices[voice].block_flags;
        let next = self.voices[voice].next_block;
        let target = if flags & FLAG_LOOP_END != 0 {
            self.endx |= 1u32 << voice;
            self.stats.endx_events += 1;
            if flags & FLAG_LOOP_REPEAT == 0 {
                // End+Mute: jump to the repeat address, release and zero ENVX.
                let v = &mut self.voices[voice];
                if v.phase != AdsrPhase::Off {
                    v.phase = AdsrPhase::Release;
                }
                v.adsr_level = 0;
                v.adsr_counter = 0;
                v.revivable = false;
            }
            ((self.voice_reg(voice, VOICE_LSAX) as u32) << 3) & 0x7FFFE
        } else {
            next
        };
        self.fetch_block(voice, target);
    }

    #[inline]
    fn gaussian_sample(&self, voice: usize) -> i16 {
        let v = &self.voices[voice];
        let position = ((v.pitch_counter >> 12) as usize).min(SAMPLES_PER_BLOCK - 1);
        let i = ((v.pitch_counter >> 4) & 0xFF) as usize;
        let base = 1 + position;
        let oldest = v.samples[base] as i32;
        let older = v.samples[base + 1] as i32;
        let old = v.samples[base + 2] as i32;
        let new = v.samples[base + 3] as i32;
        let out = ((gauss(0x0FF - i) * oldest) >> 15)
            + ((gauss(0x1FF - i) * older) >> 15)
            + ((gauss(0x100 + i) * old) >> 15)
            + ((gauss(i) * new) >> 15);
        out.clamp(i16::MIN as i32, i16::MAX as i32) as i16
    }

    /// Computes the pitch step for `voice`, including pitch modulation by the
    /// previous voice (documented PMON formula with the 16-bit pitch glitch).
    #[inline]
    fn pitch_step(&self, voice: usize) -> u32 {
        let pitch = self.voice_reg(voice, VOICE_PITCH) as u32;
        let mut step = pitch;
        if voice > 0 && self.pmon_mask() & (1u32 << voice) != 0 {
            let factor = (self.voices[voice - 1].out_x as i32 + 0x8000) as i64; // 0..=0xFFFF
            let signed_pitch = (pitch as u16 as i16) as i64;
            let product = (signed_pitch * factor) >> 15;
            step = (product & 0xFFFF) as u32;
        }
        if step > 0x3FFF {
            step = 0x4000;
        }
        step
    }

    fn advance_pitch(&mut self, voice: usize) {
        let step = self.pitch_step(voice);
        let mut counter = self.voices[voice].pitch_counter + step;
        while (counter >> 12) >= SAMPLES_PER_BLOCK as u32 {
            counter -= (SAMPLES_PER_BLOCK as u32) << 12;
            self.voices[voice].pitch_counter = counter;
            self.advance_block(voice);
        }
        self.voices[voice].pitch_counter = counter;
    }

    fn step_voice_volumes(&mut self, voice: usize) {
        let reg_l = self.voice_reg(voice, VOICE_VOLL);
        let reg_r = self.voice_reg(voice, VOICE_VOLR);
        let v = &mut self.voices[voice];
        step_volume(reg_l, &mut v.cur_vol_l, &mut v.sweep_counter_l);
        step_volume(reg_r, &mut v.cur_vol_r, &mut v.sweep_counter_r);
    }

    fn step_adsr(&mut self, voice: usize) {
        let adsr1 = self.voice_reg(voice, VOICE_ADSR1);
        let adsr2 = self.voice_reg(voice, VOICE_ADSR2);
        let v = &mut self.voices[voice];
        if v.phase == AdsrPhase::Off {
            return;
        }

        // Release that has reached zero keeps the voice idle until the next
        // Key On (or a manual ENVX write).
        if v.phase == AdsrPhase::Release && v.adsr_level <= 0 {
            v.phase = AdsrPhase::Off;
            v.adsr_level = 0;
            return;
        }

        // Phase changes are evaluated before each step.
        match v.phase {
            AdsrPhase::Attack if v.adsr_level == ENV_MAX as i16 => {
                v.phase = AdsrPhase::Decay;
            }
            AdsrPhase::Decay => {
                let sustain_level = (adsr1 & 0x0F) as i32;
                if v.adsr_level != ENV_MAX as i16
                    && (((v.adsr_level as i32) >> 11) & 0x0F) <= sustain_level
                {
                    v.phase = AdsrPhase::Sustain;
                }
            }
            _ => {}
        }

        let (exponential, decreasing, shift, step_value, never_step) = match v.phase {
            AdsrPhase::Attack => (
                adsr1 & 0x8000 != 0,
                false,
                ((adsr1 >> 10) & 0x1F) as i32,
                ((adsr1 >> 8) & 0x03) as i32,
                false,
            ),
            AdsrPhase::Decay => (
                true,
                true,
                ((adsr1 >> 4) & 0x0F) as i32,
                0,
                false,
            ),
            AdsrPhase::Sustain => (
                adsr2 & 0x8000 != 0,
                adsr2 & 0x4000 != 0,
                ((adsr2 >> 8) & 0x1F) as i32,
                ((adsr2 >> 6) & 0x03) as i32,
                false,
            ),
            AdsrPhase::Release => (
                adsr2 & 0x0020 != 0,
                true,
                (adsr2 & 0x1F) as i32,
                0,
                true,
            ),
            AdsrPhase::Off => return,
        };

        let mut level = v.adsr_level as i32;
        let mut counter = v.adsr_counter;
        let never = never_step && shift == 0x1F;
        envelope_step(
            exponential,
            decreasing,
            false,
            shift,
            step_value,
            &mut level,
            &mut counter,
            never,
        );
        v.adsr_level = level.clamp(ENV_MIN, ENV_MAX) as i16;
        v.adsr_counter = counter;
    }

    // -----------------------------------------------------------------
    // Noise generator
    // -----------------------------------------------------------------

    fn step_noise(&mut self) {
        let attr = self.regs[register_index(ATTR).unwrap()];
        let shift = ((attr >> 10) & 0x0F) as u32;
        let step = 4 + ((attr >> 8) & 0x03) as i32;
        self.noise_timer -= step;
        if self.noise_timer < 0 {
            let parity = (((self.noise_lfsr >> 15)
                ^ (self.noise_lfsr >> 12)
                ^ (self.noise_lfsr >> 11)
                ^ (self.noise_lfsr >> 10)
                ^ 1)
                & 1) as u16;
            self.noise_lfsr = (self.noise_lfsr << 1) | parity;
            let period = 0x20000i32 >> shift;
            self.noise_timer += period;
            if self.noise_timer < 0 {
                self.noise_timer += period;
            }
            self.stats.noise_clocks += 1;
        }
    }

    /// Current noise LFSR output (signed 16-bit level).
    pub fn noise_level(&self) -> i16 {
        self.noise_lfsr as i16
    }

    // -----------------------------------------------------------------
    // Reverb
    // -----------------------------------------------------------------

    /// Configures the 32 reverb registers and `ESA` from a documented preset
    /// and zeroes the preset's reverb work area (`ESA*8..0x80000`).
    ///
    /// The caller still has to set `EVOLL/EVOLR`, `EON0/1` and `ATTR` reverb
    /// bits as usual; this matches the public initialization sequence.
    pub fn configure_reverb_preset(&mut self, preset: ReverbPreset) {
        let base = register_index(REVERB_BASE).unwrap();
        let registers = preset.registers();
        self.regs[base..base + REVERB_COUNT].copy_from_slice(&registers);

        let esa = preset.esa();
        self.regs[register_index(ESA).unwrap()] = esa;
        let start_byte = ((esa as u32) << 3) & 0x7FFF8;
        self.reverb_buf_addr = start_byte;
        let start_word = (start_byte >> 1) as usize;
        for word in &mut self.ram[start_word.min(RAM_WORDS)..] {
            *word = 0;
        }
    }

    /// Current reverb buffer address (byte address, advances by 2 bytes per
    /// 22050 Hz reverb cycle).
    pub fn reverb_buffer_address(&self) -> u32 {
        self.reverb_buf_addr
    }

    #[inline]
    fn reverb_address(&self, offset_bytes: i64) -> u32 {
        let esa_bytes = (((self.regs[register_index(ESA).unwrap()] as u32) << 3) & 0x7FFF8) as i64;
        let size = (0x80000 - esa_bytes).max(2);
        let rel = (self.reverb_buf_addr as i64 + offset_bytes - esa_bytes).rem_euclid(size);
        let address = (esa_bytes + rel) as u32;
        (address & 0x7FFFF) & !1
    }

    #[inline]
    fn rev_read(&mut self, offset_bytes: i64) -> i16 {
        let address = self.reverb_address(offset_bytes);
        self.check_irq_addr(address);
        self.ram[((address & RAM_BYTE_MASK) >> 1) as usize] as i16
    }

    #[inline]
    fn rev_write(&mut self, offset_bytes: i64, value: i16) {
        let address = self.reverb_address(offset_bytes);
        self.check_irq_addr(address);
        self.ram[((address & RAM_BYTE_MASK) >> 1) as usize] = value as u16;
    }

    #[inline]
    fn rev_read_reg(&mut self, register_value: u16) -> i16 {
        self.rev_read((register_value as i64) * 8)
    }

    #[inline]
    fn rev_write_reg(&mut self, register_value: u16, value: i16) {
        self.rev_write((register_value as i64) * 8, value);
    }

    #[inline]
    fn rev_read_minus_two_words(&mut self, register_value: u16) -> i16 {
        self.rev_read((register_value as i64) * 8 - 4)
    }

    /// Runs one stereo reverb cycle (22050 Hz, public Schroeder formula).
    fn process_reverb(&mut self, input_l: i16, input_r: i16) -> (i16, i16) {
        let cfg = ReverbRegisters::from_register_file(&self.regs);
        let evol_l = self.regs[register_index(EVOLL).unwrap()];
        let evol_r = self.regs[register_index(EVOLR).unwrap()];
        let v_iir = cfg.v_iir as i16 as i64;
        let v_wall = cfg.v_wall as i16 as i64;

        let lin = (input_l as i64 * cfg.v_lin as i16 as i64) >> 15;
        let rin = (input_r as i64 * cfg.v_rin as i16 as i64) >> 15;

        // Same-side reflections.
        let old = self.rev_read_minus_two_words(cfg.m_lsame) as i64;
        let delayed = self.rev_read_reg(cfg.d_lsame) as i64;
        let inner = lin + ((delayed * v_wall) >> 15) - old;
        let new_lsame = clamp_i64(((inner * v_iir) >> 15) + old);
        self.rev_write_reg(cfg.m_lsame, new_lsame);

        let old = self.rev_read_minus_two_words(cfg.m_rsame) as i64;
        let delayed = self.rev_read_reg(cfg.d_rsame) as i64;
        let inner = rin + ((delayed * v_wall) >> 15) - old;
        let new_rsame = clamp_i64(((inner * v_iir) >> 15) + old);
        self.rev_write_reg(cfg.m_rsame, new_rsame);

        // Different-side reflections (left uses dRDIFF, right uses dLDIFF).
        let old = self.rev_read_minus_two_words(cfg.m_ldiff) as i64;
        let delayed = self.rev_read_reg(cfg.d_rdiff) as i64;
        let inner = lin + ((delayed * v_wall) >> 15) - old;
        let new_ldiff = clamp_i64(((inner * v_iir) >> 15) + old);
        self.rev_write_reg(cfg.m_ldiff, new_ldiff);

        let old = self.rev_read_minus_two_words(cfg.m_rdiff) as i64;
        let delayed = self.rev_read_reg(cfg.d_ldiff) as i64;
        let inner = rin + ((delayed * v_wall) >> 15) - old;
        let new_rdiff = clamp_i64(((inner * v_iir) >> 15) + old);
        self.rev_write_reg(cfg.m_rdiff, new_rdiff);

        // Early echo comb filters.
        let lout = ((self.rev_read_reg(cfg.m_lcomb1) as i64 * cfg.v_comb1 as i16 as i64) >> 15)
            + ((self.rev_read_reg(cfg.m_lcomb2) as i64 * cfg.v_comb2 as i16 as i64) >> 15)
            + ((self.rev_read_reg(cfg.m_lcomb3) as i64 * cfg.v_comb3 as i16 as i64) >> 15)
            + ((self.rev_read_reg(cfg.m_lcomb4) as i64 * cfg.v_comb4 as i16 as i64) >> 15);
        let rout = ((self.rev_read_reg(cfg.m_rcomb1) as i64 * cfg.v_comb1 as i16 as i64) >> 15)
            + ((self.rev_read_reg(cfg.m_rcomb2) as i64 * cfg.v_comb2 as i16 as i64) >> 15)
            + ((self.rev_read_reg(cfg.m_rcomb3) as i64 * cfg.v_comb3 as i16 as i64) >> 15)
            + ((self.rev_read_reg(cfg.m_rcomb4) as i64 * cfg.v_comb4 as i16 as i64) >> 15);

        // Late reverb: APF1 then APF2, left and right.
        let out_l = self.reverb_allpass(lout, cfg.v_apf1, cfg.v_apf2, cfg.d_apf1, cfg.d_apf2, cfg.m_lapf1, cfg.m_lapf2);
        let out_r = self.reverb_allpass(rout, cfg.v_apf1, cfg.v_apf2, cfg.d_apf1, cfg.d_apf2, cfg.m_rapf1, cfg.m_rapf2);

        let wet_l = clamp_i16(((out_l as i64 * evol_l as i16 as i64) >> 15) as i32);
        let wet_r = clamp_i16(((out_r as i64 * evol_r as i16 as i64) >> 15) as i32);

        // Advance the work-area pointer and wrap inside [ESA*8, 0x80000).
        let esa_bytes = ((self.regs[register_index(ESA).unwrap()] as u32) << 3) & 0x7FFF8;
        let next = (self.reverb_buf_addr + 2) & 0x7FFFE;
        self.reverb_buf_addr = next.max(esa_bytes);
        self.stats.reverb_cycles += 1;

        (wet_l, wet_r)
    }

    #[allow(clippy::too_many_arguments)]
    fn reverb_allpass(
        &mut self,
        input: i64,
        v_apf1: u16,
        v_apf2: u16,
        d_apf1: u16,
        d_apf2: u16,
        m_apf1: u16,
        m_apf2: u16,
    ) -> i64 {
        let a = self.rev_read((m_apf1 as i64 - d_apf1 as i64) * 8) as i64;
        let mut out = clamp_i64(input - (((v_apf1 as i16 as i64) * a) >> 15)) as i64;
        self.rev_write_reg(m_apf1, out as i16);
        out = clamp_i64(((out * v_apf1 as i16 as i64) >> 15) + a) as i64;

        let b = self.rev_read((m_apf2 as i64 - d_apf2 as i64) * 8) as i64;
        out = clamp_i64(out - (((v_apf2 as i16 as i64) * b) >> 15)) as i64;
        self.rev_write_reg(m_apf2, out as i16);
        out = clamp_i64(((out * v_apf2 as i16 as i64) >> 15) + b) as i64;
        out
    }

    // -----------------------------------------------------------------
    // Capture buffers
    // -----------------------------------------------------------------

    fn write_capture(&mut self, amp_v1: i16, amp_v3: i16, cd_l: i16, cd_r: i16) {
        let ram_ctrl = self.regs[register_index(RAM_CTRL).unwrap()];
        let chip_size = (ram_ctrl >> 2) & 0x03;
        if chip_size != 1 && chip_size != 2 {
            // Invalid RAM size settings freeze the capture pointers.
            return;
        }
        // Each of the four 1 KiB capture buffers holds 0x200 samples; the
        // buffer is written as two 0x100-sample halves selected by STATX
        // bit 11, so a full cycle is 0x200 samples (≈86.13 Hz IRQ rate).
        let index = self.capture_index as usize & 0x1FF;
        let half_offset = if index & 0x100 != 0 { 0x200 } else { 0 };
        let sample_offset = (index & 0xFF) as u32 * 2;
        let entries = [
            (0x000u32 + half_offset + sample_offset, cd_l),
            (0x400u32 + half_offset + sample_offset, cd_r),
            (0x800u32 + half_offset + sample_offset, amp_v1),
            (0xC00u32 + half_offset + sample_offset, amp_v3),
        ];
        for (address, sample) in entries {
            let addr = address & 0x7FFFF;
            self.ram[(addr >> 1) as usize] = sample as u16;
            self.check_irq_addr(addr);
        }
        self.capture_index = (self.capture_index + 1) & 0x1FF;
    }

    /// Sample index inside the current capture-buffer sweep (`0..0x200`).
    /// Bit 8 selects the first/second half (mirrored in `STATX` bit 11).
    pub fn capture_index(&self) -> u16 {
        self.capture_index
    }

    // -----------------------------------------------------------------
    // CD / external audio inputs
    // -----------------------------------------------------------------

    /// Sets the current CD-DA / XA stereo input sample (`-32768..=32767`).
    ///
    /// Inputs are mixed into the dry output when `ATTR` bit 0 is set and into
    /// the reverb send when `ATTR` bit 2 is set.  CD input is captured into
    /// sound RAM offsets `0x000`/`0x400` regardless of `ATTR`.
    pub fn set_cd_input(&mut self, left: i16, right: i16) {
        self.cd_l = left;
        self.cd_r = right;
    }

    /// Sets the current external (PIO) stereo input sample.
    pub fn set_pio_input(&mut self, left: i16, right: i16) {
        self.pio_l = left;
        self.pio_r = right;
    }

    /// Current CD input values.
    pub fn cd_input(&self) -> (i16, i16) {
        (self.cd_l, self.cd_r)
    }

    // -----------------------------------------------------------------
    // Sample generation
    // -----------------------------------------------------------------

    /// Produces one 44.1 kHz stereo frame using the complete SPU pipeline:
    /// noise generator, 24 voices, capture buffers, reverb send/return, CD/PIO
    /// input and main volume.
    pub fn step_frame(&mut self) -> (i16, i16) {
        self.step_noise();

        // Main volume registers are sampled once per frame (sweeps step here).
        let mvol_l_reg = self.regs[register_index(MVOLL).unwrap()];
        let mvol_r_reg = self.regs[register_index(MVOLR).unwrap()];
        step_volume(mvol_l_reg, &mut self.main_vol_l, &mut self.main_sweep_counter_l);
        step_volume(mvol_r_reg, &mut self.main_vol_r, &mut self.main_sweep_counter_r);

        let attr = self.regs[register_index(ATTR).unwrap()];
        let enabled = attr & 0x8000 != 0;
        let unmuted = attr & 0x4000 != 0;
        let mut mix_l = 0i64;
        let mut mix_r = 0i64;
        let mut rev_l = 0i32;
        let mut rev_r = 0i32;
        let mut amps = [0i16; VOICE_COUNT];
        let mut active = 0u8;

        if enabled {
            let noise = self.noise_lfsr as i16;
            let pmon = self.pmon_mask();
            let non = self.non_mask();
            let eon = self.eon_mask();
            let _ = pmon; // PMON is evaluated per voice in pitch_step().

            for voice in 0..VOICE_COUNT {
                if self.voices[voice].phase == AdsrPhase::Off {
                    self.voices[voice].out_x = 0;
                    continue;
                }
                self.step_voice_volumes(voice);
                self.step_adsr(voice);
                if self.voices[voice].phase == AdsrPhase::Off {
                    self.voices[voice].out_x = 0;
                    continue;
                }
                active = active.saturating_add(1);

                let raw = if non & (1u32 << voice) != 0 {
                    noise
                } else {
                    self.gaussian_sample(voice)
                };
                let env = self.voices[voice].adsr_level as i32;
                let amp = clamp_i16(((raw as i32) * env) >> 15);
                self.voices[voice].out_x = amp;
                amps[voice] = amp;

                let vl = ((amp as i32) * (self.voices[voice].cur_vol_l as i32)) >> 15;
                let vr = ((amp as i32) * (self.voices[voice].cur_vol_r as i32)) >> 15;
                if unmuted {
                    mix_l += vl as i64;
                    mix_r += vr as i64;
                    if eon & (1u32 << voice) != 0 {
                        rev_l = rev_l.wrapping_add(vl);
                        rev_r = rev_r.wrapping_add(vr);
                    }
                }

                self.advance_pitch(voice);
            }
        } else {
            // SPU disabled (ATTR bit 15 = 0): voices are ended and remain
            // silent until the next Key On after re-enabling.
            for voice in &mut self.voices {
                voice.phase = AdsrPhase::Off;
                voice.adsr_level = 0;
                voice.adsr_counter = 0;
                voice.out_x = 0;
                voice.revivable = false;
            }
        }
        self.active_voices = active;
        if active > self.stats.peak_active_voices {
            self.stats.peak_active_voices = active;
        }

        // CD and external (PIO) inputs: dry paths (ATTR bits 0/1) and reverb
        // sends (ATTR bits 2/3).
        let avoll = self.regs[register_index(AVOLL).unwrap()];
        let avolr = self.regs[register_index(AVOLR).unwrap()];
        let bvoll = self.regs[register_index(BVOLL).unwrap()];
        let bvolr = self.regs[register_index(BVOLR).unwrap()];
        if attr & 0x0001 != 0 {
            mix_l += mul_vol(self.cd_l, avoll) as i64;
            mix_r += mul_vol(self.cd_r, avolr) as i64;
        }
        if attr & 0x0002 != 0 {
            mix_l += mul_vol(self.pio_l, bvoll) as i64;
            mix_r += mul_vol(self.pio_r, bvolr) as i64;
        }
        if attr & 0x0004 != 0 {
            rev_l = rev_l.wrapping_add(mul_vol(self.cd_l, avoll));
            rev_r = rev_r.wrapping_add(mul_vol(self.cd_r, avolr));
        }
        if attr & 0x0008 != 0 {
            rev_l = rev_l.wrapping_add(mul_vol(self.pio_l, bvoll));
            rev_r = rev_r.wrapping_add(mul_vol(self.pio_r, bvolr));
        }

        // Capture buffers always record CD L/R and voices 1/3 (mono amps).
        self.write_capture(amps[1], amps[3], self.cd_l, self.cd_r);

        // Reverb runs at 22050 Hz (every second frame) with a zero-order hold
        // for the second output sample.
        self.reverb_clock = !self.reverb_clock;
        if attr & 0x0080 == 0 {
            self.wet_hold_l = 0;
            self.wet_hold_r = 0;
        } else if self.reverb_clock {
            let input_l = clamp_i16(rev_l);
            let input_r = clamp_i16(rev_r);
            let (wet_l, wet_r) = self.process_reverb(input_l, input_r);
            self.wet_hold_l = wet_l;
            self.wet_hold_r = wet_r;
        }

        // Final mix: sum, single saturation, then main volume (which may be
        // negative / phase-inverted).
        mix_l += self.wet_hold_l as i64;
        mix_r += self.wet_hold_r as i64;
        let sum_l = clamp_i64(mix_l);
        let sum_r = clamp_i64(mix_r);
        let out_l = ((sum_l as i32 * self.main_vol_l as i32) >> 15).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let out_r = ((sum_r as i32 * self.main_vol_r as i32) >> 15).clamp(i16::MIN as i32, i16::MAX as i32) as i16;

        self.stats.frames += 1;
        (out_l, out_r)
    }

    /// Renders `frames` stereo frames into an interleaved `i16` buffer.
    ///
    /// `out` must hold at least `frames * 2` samples.
    pub fn render_i16(&mut self, frames: usize, out: &mut [i16]) -> Result<()> {
        let needed = frames
            .checked_mul(2)
            .ok_or_else(|| AudioError::InvalidArgument("frame count overflow".into()))?;
        if out.len() < needed {
            return Err(AudioError::InvalidArgument(format!(
                "output buffer too small: need {needed} i16 samples, got {}",
                out.len()
            )));
        }
        for frame in 0..frames {
            let (left, right) = self.step_frame();
            out[frame * 2] = left;
            out[frame * 2 + 1] = right;
        }
        Ok(())
    }

    /// Renders `frames` stereo frames into an interleaved `f32` buffer,
    /// scaled to `-1.0..≈1.0` (`i16 / 32768`).
    pub fn render_f32(&mut self, frames: usize, out: &mut [f32]) -> Result<()> {
        let needed = frames
            .checked_mul(2)
            .ok_or_else(|| AudioError::InvalidArgument("frame count overflow".into()))?;
        if out.len() < needed {
            return Err(AudioError::InvalidArgument(format!(
                "output buffer too small: need {needed} f32 samples, got {}",
                out.len()
            )));
        }
        for frame in 0..frames {
            let (left, right) = self.step_frame();
            out[frame * 2] = left as f32 / 32768.0;
            out[frame * 2 + 1] = right as f32 / 32768.0;
        }
        Ok(())
    }

    /// Renders `frames` stereo frames and returns them as interleaved `i16`.
    pub fn render_to_vec_i16(&mut self, frames: usize) -> Vec<i16> {
        let mut out = vec![0i16; frames * 2];
        for frame in 0..frames {
            let (left, right) = self.step_frame();
            out[frame * 2] = left;
            out[frame * 2 + 1] = right;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_state_is_silent_and_ram_ctrl_is_stock_value() {
        let mut spu = Ps1Spu::new();
        assert_eq!(spu.read16(RAM_CTRL), 0x0004);
        assert_eq!(spu.read16(STATX) & 0x3F, 0);
        for _ in 0..64 {
            assert_eq!(spu.step_frame(), (0, 0));
        }
        assert_eq!(spu.stats().frames, 64);
    }

    #[test]
    fn register_readback_for_stored_registers_and_32bit_split() {
        let mut spu = Ps1Spu::new();
        spu.write16(0x1F80_1C00, 0x1234); // VOLL of voice 0
        spu.write16(0x1F80_1C04, 0x1000); // PITCH of voice 0
        assert_eq!(spu.read16(0x1F80_1C00), 0x1234);
        assert_eq!(spu.read16(0x1F80_1C04), 0x1000);
        spu.write32(0x1F80_1C00, 0xAABB_CCDD);
        assert_eq!(spu.read16(0x1F80_1C00), 0xCCDD);
        assert_eq!(spu.read16(0x1F80_1C02), 0xAABB);
        assert_eq!(spu.read32(0x1F80_1C00), 0xAABB_CCDD);
        // Out-of-window reads return 0.
        assert_eq!(spu.read16(0x1F80_1BFE), 0);
        assert_eq!(spu.read16(0x1F80_2000), 0);
    }

    #[test]
    fn direct_volume_doubles_and_negative_phase_inverts() {
        assert_eq!(direct_volume(0x3FFF), 0x7FFE);
        assert_eq!(direct_volume(0x4000), i16::MIN);
        assert_eq!(direct_volume(0x0000), 0);
    }
}
