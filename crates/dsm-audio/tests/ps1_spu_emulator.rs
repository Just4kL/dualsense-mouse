//! Integration tests for the clean-room PS1 SPU emulator (`ps1_spu`).
//!
//! All test audio data is generated in code (constant/ramp/square ADPCM
//! blocks); no external samples, ROMs or emulator code are used.

use dsm_audio::ps1_spu::*;

fn vaddr(voice: usize, offset: u32) -> u32 {
    voice_address(voice, offset)
}

fn set_voice_volume(spu: &mut Ps1Spu, voice: usize, left: u16, right: u16) {
    spu.write16(vaddr(voice, VOICE_VOLL), left);
    spu.write16(vaddr(voice, VOICE_VOLR), right);
}

fn set_main_volume(spu: &mut Ps1Spu, left: u16, right: u16) {
    spu.write16(MVOLL, left);
    spu.write16(MVOLR, right);
}

fn make_block(header: u8, flags: u8, packed: u8) -> [u8; 16] {
    let mut block = [0u8; 16];
    block[0] = header;
    block[1] = flags;
    for byte in &mut block[2..] {
        *byte = packed;
    }
    block
}

/// Attack rate `shift=31, step=3` (0x7F) never steps, so a manually written
/// ENVX value stays constant while the voice stays in Attack.
fn constant_attack_adsr1() -> u16 {
    0x8000 | (31 << 10) | (3 << 8)
}

fn install_constant_sample(spu: &mut Ps1Spu, byte_addr: u32, blocks: usize, nibble: u8, flags_last: u8) -> u16 {
    let mut bytes = Vec::with_capacity(blocks * 16);
    for block in 0..blocks {
        let mut flags = 0u8;
        if block == 0 {
            flags |= FLAG_LOOP_START;
        }
        if block + 1 == blocks {
            flags |= flags_last;
        }
        let packed = (nibble & 0x0F) | ((nibble & 0x0F) << 4);
        bytes.extend_from_slice(&make_block(0x00, flags, packed)); // filter 0, shift 0
    }
    spu.load_ram_bytes(byte_addr, &bytes);
    (byte_addr >> 3) as u16
}

#[test]
fn adpcm_voice_loops_mixes_and_feeds_capture_buffers() {
    let mut spu = Ps1Spu::new();
    // Two blocks looping: +1 nibble block then -1 nibble block.
    let base = 0x1000u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_START, 0x11));
    bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_END | FLAG_LOOP_REPEAT, 0x99));
    spu.load_ram_bytes(base, &bytes);

    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    // Voice 1 is used so its post-envelope output lands in capture 0x800.
    set_voice_volume(&mut spu, 1, 0x3FFF, 0x3FFF);
    spu.write16(vaddr(1, VOICE_PITCH), 0x1000); // 44.1 kHz
    spu.write16(vaddr(1, VOICE_SSA), (base >> 3) as u16);
    spu.write16(vaddr(1, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(vaddr(1, VOICE_ADSR2), 0x0000);
    spu.write16(ATTR, 0xC000); // SPU enable + unmute
    spu.write16(KON0, 0x0002); // voices 0..15 live in KON0; voice 1 is bit 1
    spu.write16(vaddr(1, VOICE_ENVX), 0x6000); // constant envelope via never-step rate
    assert_eq!(spu.read16(vaddr(1, VOICE_ENVX)), 0x6000);

    let mut frames = Vec::with_capacity(700 * 2);
    for _ in 0..700 {
        let (l, r) = spu.step_frame();
        assert_eq!(l, r, "identical L/R volumes must produce identical channels");
        frames.push(l);
    }
    let peak = frames.iter().map(|&s| (s as i32).abs()).max().unwrap();
    let positive = frames.iter().filter(|&&s| s > 200).count();
    let negative = frames.iter().filter(|&&s| s < -200).count();
    assert!(peak > 1_000, "voice should produce audible signal, peak={peak}");
    assert!(positive > 50 && negative > 50, "loop should alternate +1 and -1 samples: +{positive} -{negative}");

    let stats = spu.stats();
    assert!(stats.blocks_decoded >= 20, "loop should decode many blocks: {}", stats.blocks_decoded);
    assert!(stats.endx_events > 0);
    assert_eq!(spu.read16(ENDX0) & 0x0002, 0x0002, "ENDX bit 1 must latch at loop end");
    assert!(stats.peak_active_voices >= 1);

    // Capture buffer for voice 1 (0x800..0xBFF) holds the mono post-envelope
    // output; voice 3 capture (0xC00..) stays silent.
    let mut cap_first = [0u8; 512];
    spu.read_ram_bytes(0x800, &mut cap_first); // first 0x100-sample half
    let peak_i16 = |bytes: &[u8]| {
        bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .map(|s| (s as i32).abs())
            .max()
            .unwrap_or(0)
    };
    let mut cap_second = [0u8; 512];
    spu.read_ram_bytes(0xA00, &mut cap_second); // second 0x100-sample half
    assert!(peak_i16(&cap_first) > 1_000, "voice 1 first-half capture should be non-silent");
    assert!(peak_i16(&cap_second) > 1_000, "voice 1 second-half capture should be non-silent");
    let mut cap3 = [0u8; 64];
    spu.read_ram_bytes(0xC00, &mut cap3);
    assert!(cap3.iter().all(|&b| b == 0), "voice 3 capture must stay silent");

    // 700 frames advance the 0x200-sample capture cycle to index 188
    // (first half, STATX bit 11 = 0).
    assert_eq!(spu.capture_index(), 700 & 0x1FF);
    assert_eq!(spu.read16(STATX) & 0x0800, 0);
}

#[test]
fn voice1_uses_kon0_bit1() {
    let mut spu = Ps1Spu::new();
    let ssa = install_constant_sample(&mut spu, 0x1000, 1, 1, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 1, 0x3FFF, 0x3FFF);
    spu.write16(ATTR, 0xC000);
    spu.write16(vaddr(1, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(1, VOICE_SSA), ssa);
    spu.write16(vaddr(1, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(KON0, 0x0002);
    spu.write16(vaddr(1, VOICE_ENVX), 0x6000);
    let _ = spu.step_frame();
    assert_eq!(spu.active_voices(), 1);

    // KON1 bits 0..=7 address voices 16..=23.
    let mut spu17 = Ps1Spu::new();
    let ssa17 = install_constant_sample(&mut spu17, 0x1000, 1, 1, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    spu17.write16(ATTR, 0xC000);
    spu17.write16(vaddr(17, VOICE_SSA), ssa17);
    spu17.write16(vaddr(17, VOICE_ADSR1), constant_attack_adsr1());
    spu17.write16(KON1, 0x0002);
    let _ = spu17.step_frame();
    assert_eq!(spu17.active_voices(), 1);
}

#[test]
fn noise_mode_uses_documented_mixer_arithmetic() {
    let mut spu = Ps1Spu::new();
    let ssa = install_constant_sample(&mut spu, 0x1000, 1, 0, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    set_main_volume(&mut spu, 0x3FFF, 0x2000);
    set_voice_volume(&mut spu, 0, 0x3FFF, 0x2000);
    spu.write16(vaddr(0, VOICE_SSA), ssa);
    spu.write16(vaddr(0, VOICE_PITCH), 0x0000);
    spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(vaddr(0, VOICE_ADSR2), 0x0000);
    spu.write16(NON0, 0x0001); // voice 0 uses the shared noise generator
    spu.write16(PMON0, 0);
    spu.write16(EON0, 0);
    spu.write16(ATTR, 0xC000 | (8 << 10) | (3 << 8)); // enable, unmute, noise rate
    spu.write16(KON0, 0x0001);
    spu.write16(vaddr(0, VOICE_ENVX), 0x6000);

    for _ in 0..32 {
        let _ = spu.step_frame();
    }
    let (l, r) = spu.step_frame();
    // The noise generator steps before the voices in step_frame, so the LFSR
    // read after the call is the sample value used by this frame.
    let noise = spu.noise_level() as i32;
    let amp = ((noise * 0x6000) >> 15).clamp(-32768, 32767);
    let vl = (amp * 0x7FFE) >> 15;
    let vr = (amp * 0x4000) >> 15;
    let expected_l = ((vl.clamp(-32768, 32767) * 0x7FFE) >> 15) as i16;
    let expected_r = ((vr.clamp(-32768, 32767) * 0x4000) >> 15) as i16;
    assert_eq!(l, expected_l);
    assert_eq!(r, expected_r);
    assert!(spu.stats().noise_clocks > 0);
}

#[test]
fn pitch_register_changes_playback_speed() {
    fn transitions(pitch: u16) -> (usize, u64) {
        let mut spu = Ps1Spu::new();
        // Square-ish loop: +7 nibble block then -8 nibble block.
        let base = 0x2000u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_START, 0x77));
        bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_END | FLAG_LOOP_REPEAT, 0x88));
        spu.load_ram_bytes(base, &bytes);
        set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
        set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
        spu.write16(vaddr(0, VOICE_PITCH), pitch);
        spu.write16(vaddr(0, VOICE_SSA), (base >> 3) as u16);
        spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
        spu.write16(ATTR, 0xC000);
        spu.write16(KON0, 0x0001);
        spu.write16(vaddr(0, VOICE_ENVX), 0x6000);

        let mut prev = 0i16;
        let mut sign_changes = 0usize;
        let mut peak = 0i32;
        for _ in 0..896 {
            let (l, _) = spu.step_frame();
            peak = peak.max((l as i32).abs());
            if (l as i32).abs() > 500 {
                if prev != 0 && (prev > 0) != (l > 0) {
                    sign_changes += 1;
                }
                prev = l;
            }
        }
        assert!(peak > 5_000, "square loop should be loud: {peak}");
        (sign_changes, spu.stats().blocks_decoded)
    }

    let (slow_changes, _slow_blocks) = transitions(0x1000);
    let (fast_changes, _fast_blocks) = transitions(0x2000);
    assert!(slow_changes >= 20, "expected many edges at 44.1 kHz: {slow_changes}");
    let ratio = fast_changes as f64 / slow_changes as f64;
    assert!((1.7..=2.3).contains(&ratio), "pitch 0x2000 should be ~2x faster: {slow_changes} vs {fast_changes}");

    // PITCH = 0 stops the pitch counter.
    let mut spu = Ps1Spu::new();
    let base = 0x2000u32;
    let ssa = install_constant_sample(&mut spu, base, 1, 3, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
    spu.write16(ATTR, 0xC000);
    spu.write16(vaddr(0, VOICE_PITCH), 0x0000);
    spu.write16(vaddr(0, VOICE_SSA), ssa);
    spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(KON0, 0x0001);
    spu.write16(vaddr(0, VOICE_ENVX), 0x6000);
    for _ in 0..300 {
        let _ = spu.step_frame();
    }
    assert_eq!(spu.stats().blocks_decoded, 1);
}

#[test]
fn adsr_attack_decay_sustain_release_and_key_off() {
    let mut spu = Ps1Spu::new();
    let ssa = install_constant_sample(&mut spu, 0x1000, 1, 2, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
    spu.write16(vaddr(0, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(0, VOICE_SSA), ssa);
    // Attack: linear, shift 0, step 0 (+7*2048 per sample).
    // Decay: shift 1 (fast exponential), sustain level 4.
    let adsr1 = (0 << 15) | (0 << 10) | (0 << 8) | (1 << 4) | 4;
    // Sustain: linear, decrease (bit14 = 1), shift 10, step 0 (-14 per step);
    // Release: linear (bit5 = 0), shift 0.
    let adsr2 = (0 << 15) | (1 << 14) | (10 << 8) | (0 << 6);
    spu.write16(vaddr(0, VOICE_ADSR1), adsr1);
    spu.write16(vaddr(0, VOICE_ADSR2), adsr2);
    spu.write16(ATTR, 0xC000);
    spu.write16(KON0, 0x0001);
    assert_eq!(spu.read16(vaddr(0, VOICE_ENVX)), 0);

    let mut levels = Vec::new();
    for _ in 0..12 {
        let _ = spu.step_frame();
        levels.push(spu.read16(vaddr(0, VOICE_ENVX)) as i16);
    }
    assert!(levels[0] > 0, "attack must start on the first sample");
    assert!(levels[0] < levels[1] && levels[1] <= levels[2], "attack increases: {levels:?}");
    assert_eq!(*levels.iter().max().unwrap(), 0x7FFF, "attack must reach 0x7FFF");
    assert!(levels.iter().any(|&l| l < 0x7FFF), "decay must begin after attack: {levels:?}");

    // Let decay and early sustain run: level should be positive and no
    // longer at the attack peak, in the neighbourhood of the sustain area.
    for _ in 0..60 {
        let _ = spu.step_frame();
    }
    let sustain_level = spu.read16(vaddr(0, VOICE_ENVX)) as i16;
    assert!(sustain_level > 0, "voice should be sustaining: {sustain_level}");
    assert!(sustain_level <= 0x3000, "sustain should be near the configured 0x2800 area: {sustain_level}");
    spu.write16(KOF0, 0x0001);
    assert_eq!(spu.stats().key_offs, 1);
    let mut prev = sustain_level;
    let mut released_to_zero = false;
    for _ in 0..2_000 {
        let _ = spu.step_frame();
        let now = spu.read16(vaddr(0, VOICE_ENVX)) as i16;
        assert!(now <= prev, "release must not rise: {prev} -> {now}");
        prev = now;
        if now == 0 {
            released_to_zero = true;
            break;
        }
    }
    assert!(released_to_zero, "release should reach zero, last={prev}");
    // After release reaches zero the voice is Off and output is silent.
    for _ in 0..4 {
        assert_eq!(spu.step_frame(), (0, 0));
    }
    assert_eq!(spu.active_voices(), 0);
}

#[test]
fn volume_sweep_steps_each_frame_and_can_be_read_back() {
    // Main volume sweeps are updated every frame even without voices.
    let mut spu = Ps1Spu::new();
    spu.write16(MVOLL, 0x0000); // direct zero -> current 0
    assert_eq!(spu.read16(MVOLXL), 0);
    // Sweep: bit15=1, linear increase, positive phase, shift 11, step 0:
    // +7 per 44.1 kHz sample.
    spu.write16(MVOLL, 0x8000 | (11 << 2) | 0);
    for expected in [7u16, 14, 21, 28] {
        let _ = spu.step_frame();
        assert_eq!(spu.read16(MVOLXL), expected);
    }

    // Voice volume sweep: the same rate machine on VOLL, while the voice runs.
    let mut voice = Ps1Spu::new();
    let ssa = install_constant_sample(&mut voice, 0x1000, 1, 1, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    set_main_volume(&mut voice, 0x3FFF, 0x3FFF);
    voice.write16(vaddr(0, VOICE_VOLL), 0x0000);
    voice.write16(vaddr(0, VOICE_SSA), ssa);
    voice.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    voice.write16(ATTR, 0xC000);
    voice.write16(KON0, 0x0001);
    voice.write16(vaddr(0, VOICE_ENVX), 0x6000);
    voice.write16(vaddr(0, VOICE_VOLL), 0x8000 | (11 << 2) | 0);
    for expected in [7u16, 14, 21, 28] {
        let _ = voice.step_frame();
        assert_eq!(voice.read16(voice_current_volume_address(0, false)), expected);
    }
}

#[test]
fn key_on_off_endx_one_shot_and_manual_lsax_lock() {
    let mut spu = Ps1Spu::new();
    // One-shot: block at 0x1000 has LOOP_START, block at 0x1010 ends without
    // repeat. A zero mute loop lives at 0x1400.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_START, 0x11));
    bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_END, 0x11));
    spu.load_ram_bytes(0x1000, &bytes);
    spu.load_ram_bytes(0x1400, &make_block(0x00, FLAG_LOOP_START | FLAG_LOOP_END | FLAG_LOOP_REPEAT, 0x00));

    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
    spu.write16(vaddr(0, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(0, VOICE_SSA), 0x1000 >> 3);
    spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(vaddr(0, VOICE_ADSR2), 0x0000);
    spu.write16(ATTR, 0xC000);
    spu.write16(KON0, 0x0001);
    // The first block's Loop-Start flag latched 0x1000/8 at Key On; a manual
    // LSAX write now redirects the one-shot end to the mute loop and locks
    // the register against later Loop-Start flags until the next Key On.
    assert_eq!(spu.read16(vaddr(0, VOICE_LSAX)), 0x1000 >> 3);
    spu.write16(vaddr(0, VOICE_LSAX), 0x1400 >> 3);
    spu.write16(vaddr(0, VOICE_ENVX), 0x6000);
    assert_eq!(spu.read16(vaddr(0, VOICE_LSAX)), 0x1400 >> 3, "LSAX lock must keep manual value");

    let mut heard_signal = false;
    let mut ended_at = None;
    for frame in 0..200 {
        let (l, _) = spu.step_frame();
        if l != 0 {
            heard_signal = true;
        }
        if spu.read16(ENDX0) & 0x0001 != 0 && ended_at.is_none() {
            ended_at = Some(frame);
        }
    }
    assert!(heard_signal, "one-shot should be audible first");
    let ended_at = ended_at.expect("one-shot END flag must set ENDX bit 0");
    assert!(ended_at >= 40, "ENDX should only fire near the end of 56 samples: frame {ended_at}");
    // After the end event the mute loop is decoded and output stays silent.
    let tail = (0..32).map(|_| spu.step_frame().0).collect::<Vec<_>>();
    assert!(tail.iter().all(|&s| s == 0), "voice must be silent after End+Mute: {tail:?}");
    assert_eq!(spu.active_voices(), 0, "End+Mute ends the voice until next Key On");

    // Writing ENDX clears the register; a new Key On clears it too.
    spu.write16(ENDX0, 0);
    assert_eq!(spu.read16(ENDX0), 0);
    spu.write16(KON0, 0x0001);
    assert_eq!(spu.read16(ENDX0) & 0x0001, 0);
    assert_eq!(spu.read16(vaddr(0, VOICE_ENVX)), 0);

    // Without a manual LSAX write, the first block's Loop-Start flag latches
    // its own address.
    let mut spu2 = Ps1Spu::new();
    spu2.load_ram_bytes(0x1000, &bytes);
    spu2.load_ram_bytes(0x1400, &make_block(0x00, FLAG_LOOP_START | FLAG_LOOP_END | FLAG_LOOP_REPEAT, 0x00));
    spu2.write16(vaddr(0, VOICE_SSA), 0x1000 >> 3);
    spu2.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    spu2.write16(ATTR, 0xC000);
    spu2.write16(KON0, 0x0001);
    assert_eq!(spu2.read16(vaddr(0, VOICE_LSAX)), 0x1000 >> 3);
}

#[test]
fn manual_fifo_tsa_dma_and_irq_follow_documented_sequences() {
    let mut spu = Ps1Spu::new();
    // Manual write: TSA in 8-byte units, DATA FIFO, ATTR transfer mode 1.
    spu.write16(TSA, 0x0020); // byte address 0x100
    assert_eq!(spu.transfer_address(), 0x80); // halfword index
    for value in [0x1111u16, 0x2222, 0x3333, 0x4444] {
        spu.write16(DATA, value);
    }
    assert_eq!(spu.fifo_len(), 4);
    spu.write16(ATTR, 0xC000 | 0x0010); // enable + unmute + ManualWrite
    assert_eq!(spu.fifo_len(), 0);
    assert_eq!(spu.read_ram_word(0x80), 0x1111);
    assert_eq!(spu.read_ram_word(0x81), 0x2222);
    assert_eq!(spu.read_ram_word(0x82), 0x3333);
    assert_eq!(spu.read_ram_word(0x83), 0x4444);
    assert_eq!(spu.read16(TSA), 0x0020, "TSA register itself does not increment");
    assert_eq!(spu.transfer_address(), 0x84);
    let mut bytes = [0u8; 8];
    spu.read_ram_bytes(0x100, &mut bytes);
    assert_eq!(bytes, [0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0x44, 0x44]);

    // FIFO holds at most 32 halfwords.
    spu.write16(ATTR, 0xC000); // stop
    for i in 0..40u16 {
        spu.write16(DATA, i);
    }
    assert_eq!(spu.fifo_len(), FIFO_CAPACITY);

    // IRQ on a data transfer: IRQA is in 8-byte units, ATTR bit6 enables IRQ.
    spu.reset();
    spu.write16(TSA, 0x0040); // byte 0x200, halfword 0x100
    spu.write16(IRQA, 0x0040);
    assert_eq!(spu.irq_pending(), false);
    spu.write16(ATTR, 0xC000 | 0x0040 | 0x0020); // enable, unmute, IRQ enable, DMA write mode
    let mut out = [0u16; 4];
    spu.dma_write(&[0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD]);
    assert_eq!(spu.read_ram_word(0x100), 0xAAAA);
    assert_eq!(spu.read_ram_word(0x103), 0xDDDD);
    assert!(spu.irq_pending());
    assert_eq!(spu.read16(STATX) & 0x0040, 0x0040);
    assert_eq!(spu.stats().irq_pulses, 1);

    // DMA read returns the same data; writing ATTR with bit6=0 acknowledges.
    spu.write16(TSA, 0x0040);
    spu.write16(ATTR, 0xC000 | 0x0030); // DMA read mode, IRQ disabled/ack
    assert!(!spu.irq_pending());
    spu.dma_read(&mut out);
    assert_eq!(out, [0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD]);

    // DMA read request bits in STATX (bit 7 + bit 8 for read, 7 + 9 for write).
    assert_eq!(spu.read16(STATX) & 0x0180, 0x0180);
    spu.write16(ATTR, 0xC000 | 0x0020);
    assert_eq!(spu.read16(STATX) & 0x0280, 0x0280);
    spu.write16(ATTR, 0xC000);
    assert_eq!(spu.read16(STATX) & 0x0380, 0);

    // IRQ pulses again when the same IRQA is read by a DMA read.
    spu.write16(TSA, 0x0040);
    spu.write16(ATTR, 0xC000 | 0x0040 | 0x0030);
    let mut two = [0u16; 2];
    spu.dma_read(&mut two);
    assert!(spu.irq_pending());
    assert_eq!(spu.stats().irq_pulses, 2);
}

#[test]
fn voice_block_read_irq_pulses_on_loop_and_acknowledges() {
    let mut spu = Ps1Spu::new();
    let base = 0x1000u32;
    let ssa = install_constant_sample(&mut spu, base, 1, 1, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    spu.write16(vaddr(0, VOICE_SSA), ssa);
    spu.write16(vaddr(0, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(IRQA, (base >> 3) as u16);
    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
    spu.write16(ATTR, 0xC000 | 0x0040); // enable + unmute + IRQ enable
    spu.write16(KON0, 0x0001); // fetches block at IRQA -> IRQ
    assert!(spu.irq_pending());
    assert_eq!(spu.stats().irq_pulses, 1);
    // Acknowledge by writing ATTR with bit6 clear; loop fetch fires again.
    spu.write16(ATTR, 0xC000);
    assert!(!spu.irq_pending());
    spu.write16(vaddr(0, VOICE_ENVX), 0x6000);
    spu.write16(ATTR, 0xC000 | 0x0040);
    for _ in 0..200 {
        let _ = spu.step_frame();
        if spu.irq_pending() {
            break;
        }
    }
    assert!(spu.irq_pending(), "looping voice must re-trigger IRQ at block address");
    assert!(spu.stats().irq_pulses >= 2);
}

#[test]
fn reverb_preset_tail_and_work_area() {
    let mut spu = Ps1Spu::new();
    // A short audible ADPCM tone sent through EON0 -> reverb.
    let ssa = install_constant_sample(&mut spu, 0x1000, 1, 2, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    spu.configure_reverb_preset(ReverbPreset::StudioSmall);
    assert_eq!(spu.read16(ESA), ReverbPreset::StudioSmall.esa());
    assert_eq!(spu.reverb_buffer_address(), (ReverbPreset::StudioSmall.esa() as u32) << 3);
    spu.write16(EVOLL, 0x7FFF);
    spu.write16(EVOLR, 0x7FFF);
    spu.write16(EON0, 0x0001);
    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
    spu.write16(vaddr(0, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(0, VOICE_SSA), ssa);
    spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(ATTR, 0xC000 | 0x0080); // enable, unmute, reverb master enable
    spu.write16(KON0, 0x0001);
    spu.write16(vaddr(0, VOICE_ENVX), 0x6000);

    let mut dry_peak = 0i32;
    let mut wet_peak = 0i32;
    for _ in 0..300 {
        let (l, _) = spu.step_frame();
        dry_peak = dry_peak.max((l as i32).abs());
        wet_peak = wet_peak.max((l as i32).abs());
    }
    assert!(dry_peak > 1_000, "voice should be audible: {dry_peak}");
    assert!(wet_peak > 1_000);

    // Key off; let release finish, then check reverb keeps producing a tail
    // after dry voice was stopped by disabling the SPU enable? Use Key Off +
    // drain, then measure residual with a second SPU forced dry for comparison.
    spu.write16(KOF0, 0x0001);
    let mut tail_peak = 0i32;
    for _ in 0..6_000 {
        let (l, _) = spu.step_frame();
        tail_peak = tail_peak.max((l as i32).abs());
    }
    let stats = spu.stats();
    assert!(stats.reverb_cycles >= 3_000, "reverb must run at 22050 Hz: {}", stats.reverb_cycles);
    let esa = ReverbPreset::StudioSmall.esa() as u32;
    assert!(spu.reverb_buffer_address() >= (esa << 3));
    assert!(spu.reverb_buffer_address() < 0x80000);
    assert!(tail_peak > 0, "reverb/voice output should contain signal during drain");

    // Reverb work area was zeroed by preset setup: bytes just after ESA are
    // either zero or already written by the reverb unit; untouched high region
    // remains zero before its first use. A fresh preset must zero old garbage.
    let mut dirty = Ps1Spu::new();
    dirty.load_ram_bytes(0x7_F000, &[0xA5; 256]);
    dirty.configure_reverb_preset(ReverbPreset::StudioSmall);
    let mut check = [0u8; 256];
    dirty.read_ram_bytes(0x7_F000, &mut check);
    assert!(check.iter().all(|&b| b == 0), "preset setup must zero its work area");

    // Invalid RAM_CTRL (chip size bits 0) freezes capture pointers.
    let mut frozen = Ps1Spu::new();
    frozen.write16(RAM_CTRL, 0x0000);
    let _ = frozen.step_frame();
    assert_eq!(frozen.capture_index(), 0);
    // Reverb preset "Off" has the documented dummy size.
    assert_eq!(ReverbPreset::Off.esa(), 0xFFFE);
}

#[test]
fn mute_silences_voices_but_not_capture_or_cd_and_disable_ends_voices() {
    let mut spu = Ps1Spu::new();
    let ssa = install_constant_sample(&mut spu, 0x1000, 1, 1, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
    set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
    set_voice_volume(&mut spu, 1, 0x3FFF, 0x3FFF);
    spu.write16(vaddr(1, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(1, VOICE_SSA), ssa);
    spu.write16(vaddr(1, VOICE_ADSR1), constant_attack_adsr1());
    spu.write16(ATTR, 0xC000);
    spu.write16(KON0, 0x0002); // voice 1
    spu.write16(vaddr(1, VOICE_ENVX), 0x6000);
    let mut loud = 0i32;
    for _ in 0..64 {
        loud = loud.max((spu.step_frame().0 as i32).abs());
    }
    assert!(loud > 500, "voice 1 should be audible: {loud}");

    // Mute SPU (ATTR bit14 = 0): dry voices disappear, capture still records.
    spu.write16(ATTR, 0x8000); // enable, muted
    assert_eq!(spu.capture_index(), 64);
    for _ in 0..64 {
        assert_eq!(spu.step_frame(), (0, 0), "muted SPU must not output voices");
    }
    let mut cap_after = [0u8; 64];
    // 64 muted frames were captured at samples 64..127 -> 0x800 + 128.
    spu.read_ram_bytes(0x880, &mut cap_after);
    let cap_peak = cap_after
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as i32)
        .map(|s| s.abs())
        .max()
        .unwrap();
    assert!(cap_peak > 0, "capture buffers still receive muted voices");

    // Disabling SPU (ATTR bit15 = 0) ends voices; re-enabling does not revive
    // them until the next Key On.
    spu.write16(ATTR, 0x4000); // bit15 = 0: SPU disabled, mute bit set
    assert_eq!(spu.active_voices(), 0);
    spu.write16(ATTR, 0xC000); // re-enable
    for _ in 0..16 {
        assert_eq!(spu.step_frame(), (0, 0));
    }
    assert_eq!(spu.active_voices(), 0);
    spu.write16(KON0, 0x0002);
    let _ = spu.step_frame();
    assert_eq!(spu.active_voices(), 1);

    // CD input can be mixed dry and captured independently of voices.
    let mut cd = Ps1Spu::new();
    cd.write16(AVOLL, 0x7FFF);
    cd.write16(AVOLR, 0x4000);
    set_main_volume(&mut cd, 0x3FFF, 0x3FFF);
    cd.write16(ATTR, 0xC001); // enable, unmute, CD input enable
    cd.set_cd_input(10_000, -10_000);
    let (l, r) = cd.step_frame();
    let expected_l = ((10_000i64 * 0x7FFF) >> 15) as i32;
    let expected_r = ((-10_000i64 * 0x4000) >> 15) as i32;
    let expected_l = ((expected_l.clamp(-32768, 32767) as i64 * 0x7FFE) >> 15) as i16;
    let expected_r = ((expected_r.clamp(-32768, 32767) as i64 * 0x7FFE) >> 15) as i16;
    assert_eq!(l, expected_l);
    assert_eq!(r, expected_r);
    // CD capture buffer at 0x000/0x400 stores the raw input sample.
    let mut left_cap = [0u8; 2];
    cd.read_ram_bytes(0x000, &mut left_cap);
    assert_eq!(i16::from_le_bytes(left_cap), 10_000);
    let mut right_cap = [0u8; 2];
    cd.read_ram_bytes(0x400, &mut right_cap);
    assert_eq!(i16::from_le_bytes(right_cap), -10_000);
}

#[test]
fn emulation_is_deterministic_and_reset_reproduces_output() {
    fn setup() -> Ps1Spu {
        let mut spu = Ps1Spu::new();
        let base = 0x3000u32;
        let ssa = install_constant_sample(&mut spu, base, 2, 5, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
        spu.configure_reverb_preset(ReverbPreset::Room);
        spu.write16(EVOLL, 0x7FFF);
        spu.write16(EVOLR, 0x7FFF);
        spu.write16(EON0, 0x0001);
        set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
        set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
        spu.write16(vaddr(0, VOICE_PITCH), 0x1400);
        spu.write16(vaddr(0, VOICE_SSA), ssa);
        spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
        spu.write16(ATTR, 0xC000 | 0x0080);
        spu.write16(KON0, 0x0001);
        spu.write16(vaddr(0, VOICE_ENVX), 0x6000);
        spu
    }
    let mut a = setup();
    let mut b = setup();
    let mut first = Vec::with_capacity(2000);
    for _ in 0..2000 {
        let fa = a.step_frame();
        let fb = b.step_frame();
        assert_eq!(fa, fb);
        first.push(fa);
    }
    a.reset();
    let mut fresh = setup();
    for (i, expected) in first.iter().enumerate() {
        let actual = fresh.step_frame();
        assert_eq!(actual, *expected, "frame {i} differs after reset");
    }
    assert_eq!(a.stats().frames, 0);
}

#[test]
fn pmon_uses_previous_voice_amplitude_to_modulate_pitch() {
    fn run(pmon: bool) -> u64 {
        let mut spu = Ps1Spu::new();
        let ssa0 = install_constant_sample(&mut spu, 0x1000, 1, 7, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
        let ssa1 = install_constant_sample(&mut spu, 0x2000, 1, 1, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
        set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
        set_voice_volume(&mut spu, 0, 0x0000, 0x0000); // modulator: silent dry
        set_voice_volume(&mut spu, 1, 0x0000, 0x0000);
        spu.write16(vaddr(0, VOICE_SSA), ssa0);
        spu.write16(vaddr(0, VOICE_PITCH), 0x1000); // settles to a loud constant VxOUTX
        spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
        spu.write16(vaddr(1, VOICE_SSA), ssa1);
        spu.write16(vaddr(1, VOICE_PITCH), 0x1000);
        spu.write16(vaddr(1, VOICE_ADSR1), constant_attack_adsr1());
        spu.write16(PMON0, if pmon { 0x0002 } else { 0x0000 });
        spu.write16(ATTR, 0xC000);
        spu.write16(KON0, 0x0003);
        spu.write16(vaddr(0, VOICE_ENVX), 0x7FFE); // loud modulator (VxOUTX)
        spu.write16(vaddr(1, VOICE_ENVX), 0x6000);
        for _ in 0..1000 {
            let _ = spu.step_frame();
        }
        spu.stats().blocks_decoded
    }
    let without = run(false);
    let with = run(true);
    // Voice 0 decodes the same blocks in both runs; the extra block decodes
    // come from voice 1 running at ~1.875x pitch (0x1000 -> ~0x1DFF).
    assert!(without >= 60, "unmodulated voices should decode their loops: {without}");
    let extra = with.saturating_sub(without);
    assert!(
        (25..=40).contains(&extra),
        "PMON should add ~32 voice-1 block decodes over 1000 frames: without={without}, with={with}, extra={extra}"
    );
}

#[test]
fn reverb_tail_outlasts_the_dry_voice_and_triggers_irq() {
    fn run(reverb: bool) -> (usize, u64, Ps1Spu) {
        let mut spu = Ps1Spu::new();
        let ssa = install_constant_sample(&mut spu, 0x1000, 1, 2, FLAG_LOOP_END | FLAG_LOOP_REPEAT);
        spu.configure_reverb_preset(ReverbPreset::StudioSmall);
        spu.write16(EVOLL, 0x7FFF);
        spu.write16(EVOLR, 0x7FFF);
        spu.write16(EON0, if reverb { 0x0001 } else { 0x0000 });
        set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
        set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
        spu.write16(vaddr(0, VOICE_PITCH), 0x1000);
        spu.write16(vaddr(0, VOICE_SSA), ssa);
        spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
        spu.write16(ATTR, 0xC000 | if reverb { 0x0080 } else { 0 });
        spu.write16(KON0, 0x0001);
        spu.write16(vaddr(0, VOICE_ENVX), 0x6000);
        for _ in 0..300 {
            let _ = spu.step_frame();
        }
        spu.write16(KOF0, 0x0001);
        let mut last_nonzero = 0usize;
        for frame in 0..3_000 {
            let (l, _) = spu.step_frame();
            if l != 0 {
                last_nonzero = frame;
            }
        }
        (last_nonzero, spu.stats().reverb_cycles, spu)
    }
    let (dry_last, dry_cycles, _) = run(false);
    let (wet_last, wet_cycles, _) = run(true);
    assert_eq!(dry_cycles, 0, "reverb cycles must not run when ATTR bit 7 is clear");
    assert!(wet_cycles >= 1_500);
    assert!(dry_last < 300, "dry voice should finish release early: last nonzero frame {dry_last}");
    assert!(
        wet_last > dry_last + 100,
        "reverb tail ({wet_last}) should outlast the dry voice ({dry_last})"
    );

    // IRQ9 from reverb work-area accesses: point IRQA at the first mLsAME
    // write address (ESA + mLSAME) and enable IRQ + reverb.
    let mut spu = Ps1Spu::new();
    spu.configure_reverb_preset(ReverbPreset::StudioSmall);
    let esa = ReverbPreset::StudioSmall.esa() as u32;
    let m_lsame = ReverbPreset::StudioSmall.registers()[10] as u32; // offset/2 == 10
    spu.write16(IRQA, ((esa + m_lsame) & 0xFFFF) as u16);
    spu.write16(EVOLL, 0x7FFF);
    spu.write16(EVOLR, 0x7FFF);
    spu.write16(ATTR, 0xC000 | 0x0080 | 0x0040);
    for _ in 0..8 {
        let _ = spu.step_frame();
        if spu.irq_pending() {
            break;
        }
    }
    assert!(spu.irq_pending(), "reverb work-area access at IRQA must raise IRQ9");
}

#[test]
fn capture_buffer_irq_rate_is_about_86_hz() {
    let mut spu = Ps1Spu::new();
    spu.write16(IRQA, 0x0000); // start of CD-left capture buffer
    spu.write16(ATTR, 0xC000 | 0x0040); // enable, unmute, IRQ enable
    let mut pulses = 0;
    for _ in 0..0x400 {
        let _ = spu.step_frame();
        if spu.irq_pending() {
            pulses += 1;
            spu.write16(ATTR, 0xC000); // acknowledge (bit 6 = 0)
            spu.write16(ATTR, 0xC000 | 0x0040);
        }
    }
    // 0x400 frames = two complete 0x200-sample capture sweeps.
    assert_eq!(pulses, 2, "IRQA at buffer start should fire once per 0x200 samples");
    assert_eq!(spu.stats().irq_pulses, 2);
}

#[test]
fn looped_sine_plays_at_the_expected_frequency() {
    use dsm_audio::spu::adpcm::encode_adpcm_looped;

    fn render_sine(pitch: u16) -> Vec<i16> {
        let blocks = 50usize; // 1400 samples = 50 ADPCM blocks
        let pcm: Vec<i16> = (0..blocks * 28)
            .map(|i| {
                let t = i as f32 / 44_100.0;
                (0.7 * 32767.0 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()) as i16
            })
            .collect();
        let encoded = encode_adpcm_looped(&pcm);
        assert_eq!(encoded.len(), blocks * 16);
        let mut spu = Ps1Spu::new();
        spu.load_ram_bytes(0x1000, &encoded);
        set_main_volume(&mut spu, 0x3FFF, 0x3FFF);
        set_voice_volume(&mut spu, 0, 0x3FFF, 0x3FFF);
        spu.write16(vaddr(0, VOICE_SSA), 0x1000 >> 3);
        spu.write16(vaddr(0, VOICE_PITCH), pitch);
        spu.write16(vaddr(0, VOICE_ADSR1), constant_attack_adsr1());
        spu.write16(ATTR, 0xC000);
        spu.write16(KON0, 0x0001);
        spu.write16(vaddr(0, VOICE_ENVX), 0x6000);
        let mut out = Vec::with_capacity(44_100);
        for _ in 0..44_100 {
            out.push(spu.step_frame().0);
        }
        out
    }

    fn zero_crossing_hz(samples: &[i16]) -> f64 {
        let mut crossings = 0usize;
        for pair in samples[2000..samples.len() - 2000].windows(2) {
            if pair[0] <= 0 && pair[1] > 0 {
                crossings += 1;
            }
        }
        let seconds = (samples.len() - 4000) as f64 / 44_100.0;
        crossings as f64 / seconds
    }

    let normal = render_sine(0x1000);
    let octave = render_sine(0x2000);
    let slow = render_sine(0x0800);
    let hz_normal = zero_crossing_hz(&normal);
    let hz_octave = zero_crossing_hz(&octave);
    let hz_slow = zero_crossing_hz(&slow);
    assert!((437.0..=443.0).contains(&hz_normal), "pitch 0x1000 should be ~440 Hz: {hz_normal}");
    assert!((875.0..=885.0).contains(&hz_octave), "pitch 0x2000 should be ~880 Hz: {hz_octave}");
    assert!((217.0..=223.0).contains(&hz_slow), "pitch 0x0800 should be ~220 Hz: {hz_slow}");
}

#[test]
fn golden_hash_of_standard_voice_noise_and_reverb_configuration() {
    // A fixed, self-contained configuration used as a regression fingerprint:
    // voice 0: looped ADPCM pattern, voice 1: noise-mode percussion voice,
    // Studio Small reverb, 4410 frames (0.1 s). FNV-1a over little-endian i16
    // stereo samples.
    let mut spu = Ps1Spu::new();
    let base = 0x1000u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&make_block(0x00, FLAG_LOOP_START, 0x13));
    bytes.extend_from_slice(&make_block(0x0C, 0, 0x24));
    bytes.extend_from_slice(&make_block(0x10, FLAG_LOOP_END | FLAG_LOOP_REPEAT, 0x55));
    spu.load_ram_bytes(base, &bytes);
    let mute = make_block(0x0C, FLAG_LOOP_START | FLAG_LOOP_END | FLAG_LOOP_REPEAT, 0x00);
    spu.load_ram_bytes(base + 0x100, &mute);
    spu.configure_reverb_preset(ReverbPreset::StudioSmall);
    spu.write16(EVOLL, 0x6000);
    spu.write16(EVOLR, 0x6000);
    spu.write16(EON0, 0x0001);
    set_main_volume(&mut spu, 0x3400, 0x3400);
    // Voice 0: looped ADPCM.
    set_voice_volume(&mut spu, 0, 0x3000, 0x2800);
    spu.write16(vaddr(0, VOICE_SSA), (base >> 3) as u16);
    spu.write16(vaddr(0, VOICE_PITCH), 0x1234);
    spu.write16(vaddr(0, VOICE_ADSR1), (2 << 10) | (6 << 4) | 9);
    spu.write16(vaddr(0, VOICE_ADSR2), (0x4000) | (11 << 8) | (2 << 6) | (10));
    // Voice 1: noise mode through the LFSR.
    set_voice_volume(&mut spu, 1, 0x2400, 0x2400);
    spu.write16(vaddr(1, VOICE_SSA), ((base + 0x100) >> 3) as u16);
    spu.write16(vaddr(1, VOICE_PITCH), 0x1000);
    spu.write16(vaddr(1, VOICE_ADSR1), (0 << 10) | (1 << 4) | 3);
    spu.write16(vaddr(1, VOICE_ADSR2), (0x4000) | (12 << 8) | 9);
    spu.write16(NON0, 0x0002);
    spu.write16(ATTR, 0xC000 | 0x0080 | (11 << 10) | (2 << 8));
    spu.write16(KON0, 0x0003);
    // Second voice gets a Key Off after 2205 frames.
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    let unmix = |h: &mut u64, value: i16| {
        for byte in value.to_le_bytes() {
            *h ^= byte as u64;
            *h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    };
    for frame in 0..4410u32 {
        if frame == 2205 {
            spu.write16(KOF0, 0x0002);
        }
        let (l, r) = spu.step_frame();
        unmix(&mut hash, l);
        unmix(&mut hash, r);
    }
    let stats = spu.stats();
    assert_eq!(stats.frames, 4410);
    assert_eq!(stats.blocks_decoded, 259);
    assert_eq!(stats.endx_events, 137);
    assert_eq!(stats.reverb_cycles, 2205);
    // Fixed fingerprint of the documented pipeline for this configuration;
    // changes to any modelled stage alter this hash and must be reviewed.
    assert_eq!(hash, 0x4A6E_D50F_513F_BFB0);
}

#[test]
fn render_helpers_validate_buffers_and_scale_f32() {
    let mut spu = Ps1Spu::new();
    let mut too_small = [0i16; 3];
    assert!(spu.render_i16(2, &mut too_small).is_err());
    let mut buf = [0i16; 8];
    spu.render_i16(4, &mut buf).unwrap();
    let mut fbuf = [0f32; 4];
    spu.render_f32(2, &mut fbuf).unwrap();
    assert!(fbuf.iter().all(|v| *v == 0.0));
    assert_eq!(spu.stats().frames, 6);
}
