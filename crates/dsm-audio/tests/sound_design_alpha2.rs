//! End-to-end checks for v0.2.0-alpha.2 sound design (SD-01…SD-07):
//! 64 factory timbres, drum kit, filter, exponential envelope, LFO/mod wheel,
//! RPN articulation, curves, sample layers, loop crossfade, reverb and master
//! statistics/export.

use dsm_audio::quality::integrated_lufs;
use dsm_audio::synth::{
    DrumPad, DynamicCurve, EnvelopeCurve, FilterMode, FilterSettings, LfoSettings, LfoWaveform,
    ReverbOptions,
};
use dsm_audio::{
    read_wav, render_smf, render_smf_to_wav_mastered, render_smf_with_stats, Adsr, AudioBuffer,
    ChannelMessage, Dither, InstrumentBank, Limiter, RenderOptions, SampleFormat,
    SampleInstrument, Smf, SmfEvent, SmfTrack, SynthPreset, TrackEvent, Waveform,
};

fn smf0(ppqn: u16, events: Vec<(u64, SmfEvent)>) -> Smf {
    let mut smf = Smf::new(0, ppqn).unwrap();
    smf.tracks.push(SmfTrack {
        events: events
            .into_iter()
            .map(|(tick, event)| TrackEvent::new(tick, event))
            .collect(),
    });
    smf
}

fn note_on(tick: u64, channel: u8, key: u8, velocity: u8) -> (u64, SmfEvent) {
    (
        tick,
        SmfEvent::Channel(ChannelMessage::NoteOn {
            channel,
            key,
            velocity,
        }),
    )
}

fn note_off(tick: u64, channel: u8, key: u8) -> (u64, SmfEvent) {
    (
        tick,
        SmfEvent::Channel(ChannelMessage::NoteOff {
            channel,
            key,
            velocity: 0,
        }),
    )
}

fn cc(tick: u64, channel: u8, controller: u8, value: u8) -> (u64, SmfEvent) {
    (
        tick,
        SmfEvent::Channel(ChannelMessage::ControlChange {
            channel,
            controller,
            value,
        }),
    )
}

fn bend(tick: u64, channel: u8, value: u16) -> (u64, SmfEvent) {
    (
        tick,
        SmfEvent::Channel(ChannelMessage::PitchBend { channel, value }),
    )
}

fn program_change(tick: u64, channel: u8, program: u8) -> (u64, SmfEvent) {
    (
        tick,
        SmfEvent::Channel(ChannelMessage::ProgramChange { channel, program }),
    )
}

fn instant_sine() -> SynthPreset {
    SynthPreset::new(
        Waveform::Sine,
        Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
        1.0,
        0.0,
    )
    .unwrap()
}

fn fnv_hash(samples: &[f32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for sample in samples {
        hash ^= sample.to_bits() as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

fn positive_crossings(samples: &[f32]) -> usize {
    samples
        .windows(2)
        .filter(|window| window[0] <= 0.0 && window[1] > 0.0)
        .count()
}

#[test]
fn factory_library_renders_64_distinct_timbres() {
    let bank = InstrumentBank::default();
    assert_eq!(bank.unique_preset_count(), 64);
    let mut hashes = std::collections::BTreeSet::new();
    for program in (0..=127_u8).step_by(2) {
        let info = bank.preset_info(program);
        let smf = smf0(
            480,
            vec![
                program_change(0, 0, program),
                note_on(0, 0, 60, 100),
                note_off(240, 0, 60),
            ],
        );
        let options = RenderOptions {
            sample_rate: 8_000,
            max_voices: 24,
            tail_seconds: 0.2,
            gain: 1.0,
            reverb: ReverbOptions::new(0.15, 0.72, 0.35).unwrap(),
            volume_curve: DynamicCurve::Linear,
            expression_curve: DynamicCurve::Linear,
        };
        let (buffer, stats) = render_smf_with_stats(&smf, &bank, &options).unwrap();
        assert!(
            buffer.samples().iter().all(|v| v.is_finite()),
            "{} produced non-finite samples",
            info.name
        );
        assert!(buffer.peak() > 0.01, "{} is silent (peak {})", info.name, buffer.peak());
        assert_eq!(stats.notes_started, 1);
        hashes.insert(fnv_hash(buffer.samples()));
    }
    assert_eq!(hashes.len(), 64, "all 64 factory presets must sound different");
}

#[test]
fn exponential_envelope_filter_lfo_and_mod_wheel_work() {
    let adsr = Adsr::new(0.020, 0.030, 0.5, 0.050).unwrap();
    let linear = SynthPreset::new(Waveform::Sine, adsr, 1.0, 0.0).unwrap();
    let exponential = linear.with_envelope_curve(EnvelopeCurve::Exponential).unwrap();
    let tempo = SmfEvent::Tempo {
        microseconds_per_quarter: 60_000, // 1 ms per tick at PPQN 60
    };
    let render_preset = |preset: SynthPreset, reverb: ReverbOptions| {
        let bank = InstrumentBank::new().with_program(0, preset).unwrap();
        let smf = smf0(
            60,
            vec![(0, tempo), note_on(0, 0, 69, 127), note_off(100, 0, 69)],
        );
        render_smf(
            &smf,
            &bank,
            &RenderOptions {
                sample_rate: 1_000,
                max_voices: 24,
                tail_seconds: 0.1,
                gain: 1.0,
                reverb,
                volume_curve: DynamicCurve::Linear,
                expression_curve: DynamicCurve::Linear,
            },
        )
        .unwrap()
    };
    let lin = render_preset(linear, ReverbOptions::default());
    let exp = render_preset(exponential, ReverbOptions::default());
    assert_eq!(lin.frames(), exp.frames());
    // Exponential attack rises much faster in the first milliseconds
    // (frame 1, left channel; frame 0 is the zero crossing of the sine).
    assert!(
        exp.samples()[2].abs() > lin.samples()[2].abs() * 2.0,
        "exp {} vs lin {}",
        exp.samples()[2],
        lin.samples()[2]
    );
    assert_ne!(lin.samples(), exp.samples());
    // Both envelopes finish at the same release time (zero after frame 130).
    for frame in 130..lin.frames() {
        assert_eq!(lin.samples()[frame * 2], 0.0, "linear tail at {frame}");
        assert_eq!(exp.samples()[frame * 2], 0.0, "exp tail at {frame}");
    }

    // Filter: a non-resonant low-pass at 300 Hz clearly removes energy from a
    // 440 Hz saw (all fundamentals and harmonics are above the cutoff).
    let saw = SynthPreset::new(
        Waveform::Saw,
        Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
        0.8,
        0.0,
    )
    .unwrap();
    let low_pass = saw
        .with_filter(FilterSettings::new(FilterMode::LowPass, 300.0, 0.0, 0.0).unwrap())
        .unwrap();
    let saw_bank = InstrumentBank::new().with_program(0, saw).unwrap();
    let lp_bank = InstrumentBank::new().with_program(0, low_pass).unwrap();
    let smf = smf0(60, vec![note_on(0, 0, 69, 127), note_off(300, 0, 69)]);
    let opts = RenderOptions::for_rate(48_000);
    let dry = render_smf(&smf, &saw_bank, &opts).unwrap();
    let off_again = render_smf(
        &smf,
        &InstrumentBank::new()
            .with_program(0, saw.with_filter(FilterSettings::default()).unwrap())
            .unwrap(),
        &opts,
    )
    .unwrap();
    assert_eq!(dry, off_again);
    let filtered = render_smf(&smf, &lp_bank, &opts).unwrap();
    assert_ne!(dry, filtered);
    assert!(filtered.rms() < dry.rms() * 0.85, "filtered RMS {} vs dry {}", filtered.rms(), dry.rms());

    // LFO vibrato + mod wheel: both change the output, while the neutral case
    // stays identical to the dry sine.
    let lfo_preset = instant_sine()
        .with_lfo(LfoSettings::new(LfoWaveform::Sine, 5.0, 0.5, 0.0).unwrap())
        .unwrap();
    let lfo_bank = InstrumentBank::new().with_program(0, lfo_preset).unwrap();
    let plain_bank = InstrumentBank::new().with_program(0, instant_sine()).unwrap();
    let long_note = |extra: Vec<(u64, SmfEvent)>| {
        let mut events = vec![note_on(0, 0, 69, 127), note_off(500, 0, 69)];
        events.extend(extra);
        smf0(60, events)
    };
    let opts_long = RenderOptions {
        sample_rate: 8_000,
        tail_seconds: 0.01,
        ..RenderOptions::default()
    };
    let plain = render_smf(&long_note(vec![]), &plain_bank, &opts_long).unwrap();
    let vibrato = render_smf(&long_note(vec![]), &lfo_bank, &opts_long).unwrap();
    assert_ne!(plain, vibrato);
    let wheel_on_lfo = render_smf(&long_note(vec![cc(0, 0, 1, 127)]), &lfo_bank, &opts_long).unwrap();
    let wheel_on_plain = render_smf(&long_note(vec![cc(0, 0, 1, 127)]), &plain_bank, &opts_long).unwrap();
    assert_ne!(vibrato, wheel_on_lfo);
    assert_ne!(plain, wheel_on_plain);
    assert_eq!(plain, render_smf(&long_note(vec![cc(0, 0, 1, 0)]), &plain_bank, &opts_long).unwrap());
}

#[test]
fn rpn_bend_range_tuning_and_controller_curves_work() {
    let bank = InstrumentBank::new().with_program(0, instant_sine()).unwrap();
    // PPQN 60 with 60 ms quarters: one tick = 1 ms = one frame at 1 kHz.
    let tempo = SmfEvent::Tempo {
        microseconds_per_quarter: 60_000,
    };
    // 4 kHz keeps 440..880 Hz well below the 0.49 x sample_rate clamp.
    let opts = RenderOptions {
        sample_rate: 4_000,
        tail_seconds: 0.0,
        ..RenderOptions::default()
    };
    let render = |events: Vec<(u64, SmfEvent)>| -> Vec<f32> {
        let mut all = vec![(0, tempo)];
        all.extend(events);
        let out = render_smf(&smf0(60, all), &bank, &opts).unwrap();
        out.samples().iter().step_by(2).copied().collect()
    };
    let center = render(vec![note_on(0, 0, 69, 127), note_off(999, 0, 69)]);
    let base_crossings = positive_crossings(&center);
    assert!((438..=442).contains(&base_crossings), "center crossings {base_crossings}");

    let default_bend = render(vec![
        bend(0, 0, 16_383),
        note_on(0, 0, 69, 127),
        note_off(999, 0, 69),
    ]);
    let bent_crossings = positive_crossings(&default_bend);
    assert!(
        (488..=499).contains(&bent_crossings),
        "default ±2 bend crossings {bent_crossings}"
    );

    let rpn_12 = render(vec![
        cc(0, 0, 101, 0),
        cc(0, 0, 100, 0),
        cc(0, 0, 6, 12),
        cc(0, 0, 38, 0),
        bend(0, 0, 16_383),
        note_on(0, 0, 69, 127),
        note_off(999, 0, 69),
    ]);
    let rpn12_crossings = positive_crossings(&rpn_12);
    assert!(
        rpn12_crossings >= 875 && rpn12_crossings <= 885,
        "RPN 12-semitone bend crossings {rpn12_crossings} (default ±2: {bent_crossings})"
    );

    // Coarse tuning RPN 2: +12 semitones at center bend doubles the pitch.
    let coarse = render(vec![
        cc(0, 0, 101, 0),
        cc(0, 0, 100, 2),
        cc(0, 0, 6, 76),
        note_on(0, 0, 69, 127),
        note_off(999, 0, 69),
    ]);
    let coarse_crossings = positive_crossings(&coarse);
    assert!(
        coarse_crossings >= 875 && coarse_crossings <= 885,
        "coarse +12 crossings {coarse_crossings}"
    );

    // Fine tuning RPN 1: half a semitone up from center (data 12288).
    let fine = render(vec![
        cc(0, 0, 101, 0),
        cc(0, 0, 100, 1),
        cc(0, 0, 6, 96),
        cc(0, 0, 38, 0),
        note_on(0, 0, 69, 127),
        note_off(999, 0, 69),
    ]);
    let fine_crossings = positive_crossings(&fine);
    assert!(
        fine_crossings >= 450 && fine_crossings <= 456,
        "fine +0.5 crossing {fine_crossings}"
    );

    // Dynamic curves: square curve at CC value 64 multiplies gain by 64/127
    // relative to the linear curve (midi value / 127).
    let curve_bank = InstrumentBank::new().with_program(0, instant_sine()).unwrap();
    let render_curve = |volume_curve: DynamicCurve, expression_curve: DynamicCurve| {
        let smf = smf0(
            60,
            vec![
                (0, tempo),
                cc(0, 0, 7, 64),
                cc(0, 0, 11, 32),
                note_on(0, 0, 69, 127),
                note_off(200, 0, 69),
            ],
        );
        render_smf(
            &smf,
            &curve_bank,
            &RenderOptions {
                sample_rate: 1_000,
                tail_seconds: 0.0,
                volume_curve,
                expression_curve,
                ..RenderOptions::default()
            },
        )
        .unwrap()
    };
    let linear_lin = render_curve(DynamicCurve::Linear, DynamicCurve::Linear);
    let square_lin = render_curve(DynamicCurve::Square, DynamicCurve::Linear);
    let lin_square = render_curve(DynamicCurve::Linear, DynamicCurve::Square);
    let v = 64.0_f32 / 127.0;
    let e = 32.0_f32 / 127.0;
    for frame in 0..200 {
        let base = linear_lin.samples()[frame * 2];
        assert!((square_lin.samples()[frame * 2] - base * v).abs() < 2e-5);
        assert!((lin_square.samples()[frame * 2] - base * e).abs() < 2e-5);
    }
    assert!(linear_lin.peak() > 0.05);
}

#[test]
fn drum_kit_maps_gm_notes_ignores_note_off_and_supports_custom_pads() {
    let bank = InstrumentBank::default();
    let opts = RenderOptions {
        sample_rate: 8_000,
        tail_seconds: 0.5,
        ..RenderOptions::default()
    };
    let mut hashes = std::collections::BTreeSet::new();
    for (note, label) in [(36, "kick"), (38, "snare"), (42, "closed hat"), (46, "open hat"), (49, "crash"), (39, "clap"), (56, "cowbell")] {
        let smf = smf0(480, vec![note_on(0, 9, note, 120), note_off(480, 9, note)]);
        let (out, stats) = render_smf_with_stats(&smf, &bank, &opts).unwrap();
        assert!(out.peak() > 0.02, "{label} is silent");
        assert!(out.samples().iter().all(|v| v.is_finite()));
        assert_eq!(stats.notes_started, 1);
        hashes.insert(fnv_hash(out.samples()));
    }
    assert_eq!(hashes.len(), 7, "drum pads must be distinct");

    // Drum pads ignore Note Off: releasing 1 ms after Note On does not cut the hit.
    let early_off = smf0(480, vec![note_on(0, 9, 36, 120), note_off(1, 9, 36)]);
    let late_off = smf0(480, vec![note_on(0, 9, 36, 120), note_off(480, 9, 36)]);
    let a = render_smf(&early_off, &bank, &opts).unwrap();
    let b = render_smf(&late_off, &bank, &opts).unwrap();
    let common = a.frames().min(b.frames());
    assert!(common > 100);
    assert_eq!(&a.samples()[..common * 2], &b.samples()[..common * 2]);

    // Unmapped note falls back to the legacy percussion preset.
    let fallback = smf0(480, vec![note_on(0, 9, 60, 120), note_off(480, 9, 60)]);
    let fallback_out = render_smf(&fallback, &bank, &opts).unwrap();
    assert!(fallback_out.peak() > 0.01);

    // Custom pad mapped to note 60 replaces the fallback.
    let custom_sample = AudioBuffer::mono(
        44_100,
        (0..441).map(|i| 0.5 * (i as f32 * 0.2).sin()).collect(),
    )
    .unwrap();
    let custom = SampleInstrument::new(custom_sample, 60).unwrap();
    let mut custom_bank = bank.clone();
    custom_bank
        .set_drum_pad(DrumPad::new(60, "Custom Pad", custom))
        .unwrap();
    let custom_out = render_smf(&fallback, &custom_bank, &opts).unwrap();
    assert_ne!(fallback_out, custom_out);
    assert!(custom_out.peak() > 0.05);
}

fn constant_instrument(value: f32, rate: u32, frames: usize) -> SampleInstrument {
    SampleInstrument::new(AudioBuffer::mono(rate, vec![value; frames]).unwrap(), 60)
        .unwrap()
        .with_adsr(Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap())
        .unwrap()
        .with_pan(0.0)
        .unwrap()
}

#[test]
fn sample_layers_select_by_key_and_velocity_and_loop_crossfade_is_smooth() {
    let rate = 1_000_u32;
    let mut bank = InstrumentBank::new();
    let layers = [
        (0, 59, 1, 63, 0.10),
        (0, 59, 64, 127, 0.20),
        (60, 127, 1, 63, 0.40),
        (60, 127, 64, 127, 0.80),
    ];
    for (key_low, key_high, velocity_low, velocity_high, value) in layers {
        let layer = constant_instrument(value, rate, 100)
            .with_key_range(key_low, key_high)
            .unwrap()
            .with_velocity_range(velocity_low, velocity_high)
            .unwrap();
        bank.add_sample_layer(0, layer).unwrap();
    }
    assert_eq!(bank.samples().layers(0).len(), 4);
    assert_eq!(bank.samples().total_layers(), 4);
    assert_eq!(bank.samples().layer_for(0, 48, 40).unwrap().gain, 1.0);
    let layer_value = |key: u8, velocity: u8| -> f32 {
        bank.samples().layer_for(0, key, velocity).unwrap().sample.peak()
    };
    assert_eq!(layer_value(48, 40), 0.10);
    assert_eq!(layer_value(48, 100), 0.20);
    assert_eq!(layer_value(72, 40), 0.40);
    assert_eq!(layer_value(72, 100), 0.80);

    let tempo = SmfEvent::Tempo {
        microseconds_per_quarter: 60_000,
    };
    let opts = RenderOptions {
        sample_rate: rate,
        tail_seconds: 0.01,
        ..RenderOptions::default()
    };
    let center = std::f32::consts::FRAC_1_SQRT_2;
    for (key, velocity, expected) in [(48, 40, 0.10), (48, 100, 0.20), (72, 40, 0.40), (72, 100, 0.80)] {
        let smf = smf0(60, vec![(0, tempo), note_on(0, 0, key, velocity), note_off(3, 0, key)]);
        let out = render_smf(&smf, &bank, &opts).unwrap();
        let actual = out.samples()[2]; // frame 1, left channel
        // Sample layers use linear velocity: expected * velocity/127 * equal-power center.
        let expected = expected * (velocity as f32 / 127.0) * center;
        assert!(
            (actual - expected).abs() < 1e-5,
            "key {key} velocity {velocity}: {actual} vs {expected}"
        );
    }

    // Loop crossfade: a linear ramp looped over [4, 12) with a 4-frame
    // crossfade holds the value at the seam instead of jumping 12 -> 4.
    let ramp: Vec<f32> = (0..16).map(|i| i as f32 / 15.0).collect();
    let base = SampleInstrument::new(AudioBuffer::mono(rate, ramp).unwrap(), 60)
        .unwrap()
        .with_adsr(Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap())
        .unwrap()
        .with_loop(4, 12)
        .unwrap();
    let hard_bank = InstrumentBank::new().with_sample(0, base.clone()).unwrap();
    let xfade_bank = InstrumentBank::new()
        .with_sample(0, base.with_loop_crossfade(4).unwrap())
        .unwrap();
    let smf = smf0(60, vec![(0, tempo), note_on(0, 0, 60, 127), note_off(30, 0, 60)]);
    let hard = render_smf(&smf, &hard_bank, &opts).unwrap();
    let xfade = render_smf(&smf, &xfade_bank, &opts).unwrap();
    let max_step = |samples: &[f32], from: usize, to: usize| -> f32 {
        (from..to)
            .map(|frame| (samples[(frame + 1) * 2] - samples[frame * 2]).abs())
            .fold(0.0_f32, f32::max)
    };
    let hard_jump = max_step(hard.samples(), 8, 20);
    let xfade_jump = max_step(xfade.samples(), 8, 20);
    assert!(hard_jump > 0.25, "hard loop jump {hard_jump} should be large");
    assert!(xfade_jump < 0.02, "crossfaded loop jump {xfade_jump} should be tiny");
    assert_ne!(hard, xfade);
}

#[test]
fn reverb_send_tail_stats_and_safe_mastered_export_work() {
    let preset = instant_sine()
        .with_reverb_send(0.5)
        .unwrap();
    let preset = SynthPreset {
        gain: 0.5,
        ..preset
    };
    let bank = InstrumentBank::new().with_program(0, preset).unwrap();
    // PPQN 60, tempo 60 ms/quarter -> 1 tick = 1 ms = 48 frames at 48 kHz.
    let tempo = SmfEvent::Tempo {
        microseconds_per_quarter: 60_000,
    };
    let smf = smf0(
        60,
        vec![
            (0, tempo),
            note_on(0, 0, 69, 110),
            note_off(100, 0, 69), // 100 ms note
        ],
    );
    let dry_opts = RenderOptions {
        sample_rate: 48_000,
        tail_seconds: 0.3,
        ..RenderOptions::default()
    };
    let wet_opts = RenderOptions {
        reverb: ReverbOptions::new(0.5, 0.8, 0.3).unwrap(),
        ..dry_opts
    };
    let dry = render_smf(&smf, &bank, &dry_opts).unwrap();
    let wet = render_smf(&smf, &bank, &wet_opts).unwrap();
    let wet_again = render_smf(&smf, &bank, &wet_opts).unwrap();
    assert_eq!(wet, wet_again);
    assert_eq!(dry.frames(), wet.frames());
    assert_ne!(dry, wet);
    // After the note ends (frame 4800), dry is silent while the reverb rings.
    let after_note = 4_800_usize;
    let dry_tail: f32 = dry.samples()[after_note * 2..].iter().map(|v| v.abs()).sum();
    let wet_tail: f32 = wet.samples()[after_note * 2..].iter().map(|v| v.abs()).sum();
    assert_eq!(dry_tail, 0.0);
    assert!(wet_tail > 0.05, "wet reverb tail should be audible ({wet_tail})");

    // RenderStats: peak and LUFS match the buffer-level metrics.
    let (buffer, stats) = render_smf_with_stats(&smf, &bank, &dry_opts).unwrap();
    assert!((stats.sample_peak - buffer.peak()).abs() < 1e-6);
    let direct_lufs = integrated_lufs(&buffer).unwrap();
    let stats_lufs = stats.integrated_lufs.unwrap();
    assert!((stats_lufs - direct_lufs).abs() < 1e-9, "{stats_lufs} vs {direct_lufs}");

    // Short renders (< 400 ms) have no integrated loudness.
    let short = smf0(60, vec![(0, tempo), note_on(0, 0, 69, 100), note_off(100, 0, 69)]);
    let (_, short_stats) = render_smf_with_stats(
        &short,
        &bank,
        &RenderOptions {
            sample_rate: 1_000,
            tail_seconds: 0.0,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(short_stats.integrated_lufs, None);
    assert!(short_stats.sample_peak > 0.0);

    // Safe master export: loud chord peaks above 1.0 raw, stays within 0.95.
    let loud_bank = InstrumentBank::new();
    let chord = smf0(
        480,
        vec![
            note_on(0, 0, 60, 127),
            note_on(0, 0, 64, 127),
            note_on(0, 0, 67, 127),
            note_off(480, 0, 60),
            note_off(480, 0, 64),
            note_off(480, 0, 67),
        ],
    );
    let loud_opts = RenderOptions {
        sample_rate: 8_000,
        gain: 4.0,
        tail_seconds: 0.1,
        ..RenderOptions::default()
    };
    let raw = render_smf(&chord, &loud_bank, &loud_opts).unwrap();
    assert!(raw.peak() > 1.0);
    let wav = render_smf_to_wav_mastered(
        &chord,
        &loud_bank,
        &loud_opts,
        SampleFormat::F32,
        Dither::None,
    )
    .unwrap();
    let mastered = read_wav(wav.as_slice()).unwrap();
    assert!(mastered.peak() <= 0.95 + 1e-4, "mastered peak {}", mastered.peak());
    assert!(mastered.peak() > 0.5);
    let limiter = Limiter::safe_master();
    assert_eq!(limiter.ceiling, 0.95);
    assert!(limiter.true_peak);
    assert_eq!(limiter.lookahead_ms, 5.0);
    assert_eq!(limiter.release_ms, 50.0);
}
