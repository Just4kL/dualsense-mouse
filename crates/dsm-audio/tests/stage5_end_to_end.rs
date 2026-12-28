//! Stage-5 end-to-end check: SPU-inspired ADPCM bank → note render → WAV in
//! all four formats → read back; plus a custom sample encoded from a PCM
//! [`AudioBuffer`] and looped through the bank.

use std::fs;
use std::path::{Path, PathBuf};

use dsm_audio::spu::SpuReverbOptions;
use dsm_audio::{
    read_wav, read_wav_file, render_spu_notes_to_wav, render_spu_notes_with_stats, Adsr,
    AudioBuffer, Dither, Limiter, SampleFormat, SpuBank, SpuInstrument, SpuNote, SpuRenderOptions,
    SpuSample, SPU_BASE_RATE, SPU_RAM_BYTES,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "dsm-audio-stage5-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[test]
fn stage5_retro_bank_exports_all_formats_deterministically() {
    let dir = TempDir::new("retro");
    let bank = SpuBank::retro_default().unwrap();
    assert_eq!(bank.len(), 13);
    assert!(bank.total_ram_bytes() < SPU_RAM_BYTES);
    assert_eq!(bank.name(0), Some("Pluck"));
    assert_eq!(bank.name(61), Some("Kick"));

    let notes = [
        SpuNote::new(0, 4_000, 0, 69, 110).with_pan(-0.1),
        SpuNote::new(1_000, 3_000, 48, 57, 85).with_pan(-0.3),
        SpuNote::new(2_000, 2_000, 14, 60, 100).with_pan(0.2),
        SpuNote::new(1_500, 2_500, 80, 76, 95).with_pan(0.3),
        SpuNote::new(0, 4_000, 33, 45, 100),
    ];
    let options = SpuRenderOptions {
        sample_rate: 8_000,
        max_voices: 24,
        tail_seconds: 0.1,
        gain: 1.25,
        reverb: SpuReverbOptions::new(0.2, 0.8).unwrap(),
    };
    let (raw, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
    assert_eq!(raw.frames(), 4_000 + 800);
    assert_eq!(raw.sample_rate(), 8_000);
    assert_eq!(raw.channels(), 2);
    assert_eq!(stats.notes_started, 5);
    assert_eq!(stats.voices_stolen, 0);
    assert_eq!(stats.peak_active_voices, 5);
    assert!(stats.blocks_decoded > 0);
    assert!(raw.peak() > 0.05);
    assert!((stats.sample_peak - raw.peak()).abs() < 1e-6);
    assert!(stats.integrated_lufs.is_some());
    assert!(stats.integrated_lufs.unwrap() < 0.0);

    let limiter = Limiter::new(0.93, 5.0, 60.0).unwrap();
    let mastered = limiter.process(&raw, 1.0).unwrap();
    assert!(mastered.peak() <= 0.93 + 1e-6);

    for format in SampleFormat::ALL {
        let wav = render_spu_notes_to_wav(&notes, &bank, &options, format, &limiter, Dither::None)
            .unwrap();
        let wav_again =
            render_spu_notes_to_wav(&notes, &bank, &options, format, &limiter, Dither::None)
                .unwrap();
        assert_eq!(wav, wav_again, "{format:?} not deterministic");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u16_at(&wav, 20), format.wav_format_tag());
        assert_eq!(u16_at(&wav, 22), 2);
        assert_eq!(u32_at(&wav, 24), 8_000);
        let expected_data = raw.frames() * 2 * format.bytes_per_sample();
        assert_eq!(u32_at(&wav, 40) as usize, expected_data);
        assert_eq!(u32_at(&wav, 4) as usize + 8, wav.len());

        let decoded = read_wav(wav.as_slice()).unwrap();
        assert_eq!(decoded.sample_rate(), 8_000);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.frames(), raw.frames());
        assert!(decoded.peak() > 0.05);
        let leeway = match format {
            SampleFormat::U8 => 0.5 / 127.0 + 1e-5,
            SampleFormat::I16 => 0.5 / 32_767.0 + 1e-5,
            SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-5,
            SampleFormat::F32 => 1e-5,
        };
        assert!(
            decoded.peak() <= 0.93 + leeway,
            "{format:?} peak {}",
            decoded.peak()
        );

        if format == SampleFormat::I16 {
            let path = dir.path().join("spu.wav");
            fs::write(&path, &wav).unwrap();
            let from_disk = read_wav_file(&path).unwrap();
            assert_eq!(from_disk, decoded);
        }
    }

    // Dither for 16-bit export is deterministic for a fixed seed.
    let d1 = render_spu_notes_to_wav(
        &notes,
        &bank,
        &options,
        SampleFormat::I16,
        &limiter,
        Dither::Tpdf { seed: 7 },
    )
    .unwrap();
    let d2 = render_spu_notes_to_wav(
        &notes,
        &bank,
        &options,
        SampleFormat::I16,
        &limiter,
        Dither::Tpdf { seed: 7 },
    )
    .unwrap();
    assert_eq!(d1, d2);
}

#[test]
fn stage5_custom_audio_buffer_sample_loop_and_bank_accounting() {
    // Original 0.1 s "pluck" at 44.1 kHz mono -> ADPCM sample looped as a whole.
    let frames = 4_410_usize;
    let samples: Vec<f32> = (0..frames)
        .map(|i| {
            let t = i as f64 / SPU_BASE_RATE as f64;
            let env = (-t * 18.0).exp();
            (0.6 * env * (2.0 * std::f64::consts::PI * 441.0 * t).sin()) as f32
        })
        .collect();
    let buffer = AudioBuffer::mono(SPU_BASE_RATE, samples).unwrap();
    let sample = SpuSample::from_audio_buffer(&buffer, 69, true).unwrap();
    let blocks = 4410_usize.div_ceil(28);
    assert_eq!(sample.blocks(), blocks);
    assert_eq!(sample.ram_bytes(), blocks * 16);

    let instrument = SpuInstrument::new(
        sample,
        Adsr::new(0.002, 0.2, 0.4, 0.15).unwrap(),
        0.9,
        -0.2,
    )
    .unwrap();
    let mut bank = SpuBank::new();
    bank.insert(5, instrument).unwrap();
    assert_eq!(bank.len(), 1);
    assert_eq!(bank.total_ram_bytes(), blocks * 16);

    let notes = [
        SpuNote::new(0, 8_000, 5, 69, 110),
        SpuNote::new(2_000, 6_000, 5, 81, 100).with_pan(0.2),
    ];
    let options = SpuRenderOptions {
        sample_rate: 44_100,
        max_voices: 24,
        tail_seconds: 0.2,
        gain: 1.0,
        ..SpuRenderOptions::default()
    };
    let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
    assert_eq!(out.frames(), 8_000 + 8_820);
    assert_eq!(stats.notes_started, 2);
    assert_eq!(stats.peak_active_voices, 2);
    // Two notes: key 69 at 1x step and key 81 at 2x step -> many block decodes.
    assert!(stats.blocks_decoded > 200);
    assert!(out.peak() > 0.05);
    // Rendering is deterministic.
    let (again, _) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
    assert_eq!(out, again);
    // Looped sample keeps sounding until the note ends even though the source
    // is only 0.1 s long (notes last ~0.18 s and ~0.14 s).
    let late = (7_000..7_900)
        .map(|frame| out.samples()[frame * 2].abs())
        .fold(0.0_f32, f32::max);
    assert!(late > 0.02, "looped sample should still be sounding, peak {late}");
}
