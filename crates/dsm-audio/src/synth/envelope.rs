//! ADSR envelope shared by the MIDI renderer and the SPU-inspired engine.
//!
//! Linear mode keeps the exact sample-by-sample ramp used since v0.1.1.
//! [`EnvelopeCurve::Exponential`] (alpha.2) shapes each segment with a
//! normalized exponential ease: attack rises quickly and eases into 1.0,
//! decay and release fall quickly and ease into the target/zero.

use crate::synth::preset::{Adsr, EnvelopeCurve};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnvStage {
    Attack,
    Decay,
    Sustain,
    Release,
    Finished,
}

#[derive(Clone, Debug)]
pub(crate) struct Envelope {
    curve: EnvelopeCurve,
    stage: EnvStage,
    level: f32,
    sustain: f32,
    attack_step: f32,
    decay_step: f32,
    release_step: f32,
    // Exponential-mode timing (in samples at the voice sample rate).
    attack_len: f32,
    decay_len: f32,
    release_len_per_level: f32,
    stage_pos: f32,
    release_start: f32,
}

fn exp_fall(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    let decayed = (-5.0 * p).exp();
    let floor = (-5.0_f32).exp();
    ((decayed - floor) / (1.0 - floor)).clamp(0.0, 1.0)
}

impl Envelope {
    pub(crate) fn new(adsr: &Adsr, sample_rate: u32) -> Self {
        Self::new_with_curve(adsr, sample_rate, EnvelopeCurve::Linear)
    }

    pub(crate) fn new_with_curve(adsr: &Adsr, sample_rate: u32, curve: EnvelopeCurve) -> Self {
        let rate = sample_rate as f32;
        let attack_step = if adsr.attack > 0.0 {
            1.0 / (adsr.attack * rate)
        } else {
            1.0
        };
        let decay_step = if adsr.decay > 0.0 {
            (1.0 - adsr.sustain) / (adsr.decay * rate)
        } else {
            1.0 - adsr.sustain
        };
        let release_step = if adsr.release > 0.0 {
            1.0 / (adsr.release * rate)
        } else {
            1.0
        };
        let attack_len = (adsr.attack * rate).max(0.0);
        let decay_len = (adsr.decay * rate).max(0.0);
        let release_len_per_level = (adsr.release * rate).max(0.0);
        Self {
            curve,
            stage: EnvStage::Attack,
            level: 0.0,
            sustain: adsr.sustain.clamp(0.0, 1.0),
            attack_step,
            decay_step,
            release_step,
            attack_len,
            decay_len,
            release_len_per_level,
            stage_pos: 0.0,
            release_start: 0.0,
        }
    }

    /// Advances one sample and returns the new envelope level.
    #[inline(always)]
    pub(crate) fn next_value(&mut self) -> f32 {
        if self.curve == EnvelopeCurve::Exponential {
            return self.next_exponential();
        }
        match self.stage {
            EnvStage::Attack => {
                self.level += self.attack_step;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = EnvStage::Decay;
                }
                self.level
            }
            EnvStage::Decay => {
                self.level -= self.decay_step;
                if self.level <= self.sustain {
                    self.level = self.sustain;
                    if self.sustain <= 0.0 {
                        self.level = 0.0;
                        self.stage = EnvStage::Finished;
                    } else {
                        self.stage = EnvStage::Sustain;
                    }
                }
                self.level
            }
            EnvStage::Sustain => {
                if self.sustain <= 0.0 {
                    self.level = 0.0;
                    self.stage = EnvStage::Finished;
                } else {
                    self.level = self.sustain;
                }
                self.level
            }
            EnvStage::Release => {
                self.level -= self.release_step;
                if self.level <= 0.0 {
                    self.level = 0.0;
                    self.stage = EnvStage::Finished;
                }
                self.level
            }
            EnvStage::Finished => 0.0,
        }
    }

    fn next_exponential(&mut self) -> f32 {
        match self.stage {
            EnvStage::Attack => {
                if self.attack_len <= 0.0 {
                    self.level = 1.0;
                    self.stage = EnvStage::Decay;
                    self.stage_pos = 0.0;
                    return self.level;
                }
                self.stage_pos += 1.0;
                let p = (self.stage_pos / self.attack_len).min(1.0);
                self.level = 1.0 - exp_fall(p);
                if p >= 1.0 {
                    self.level = 1.0;
                    self.stage = EnvStage::Decay;
                    self.stage_pos = 0.0;
                }
                self.level
            }
            EnvStage::Decay => {
                if self.decay_len <= 0.0 {
                    self.level = self.sustain;
                    if self.sustain <= 0.0 {
                        self.level = 0.0;
                        self.stage = EnvStage::Finished;
                    } else {
                        self.stage = EnvStage::Sustain;
                    }
                    return self.level;
                }
                self.stage_pos += 1.0;
                let p = (self.stage_pos / self.decay_len).min(1.0);
                self.level = self.sustain + (1.0 - self.sustain) * exp_fall(p);
                if p >= 1.0 {
                    self.level = self.sustain;
                    self.stage_pos = 0.0;
                    if self.sustain <= 0.0 {
                        self.level = 0.0;
                        self.stage = EnvStage::Finished;
                    } else {
                        self.stage = EnvStage::Sustain;
                    }
                }
                self.level
            }
            EnvStage::Sustain => {
                if self.sustain <= 0.0 {
                    self.level = 0.0;
                    self.stage = EnvStage::Finished;
                } else {
                    self.level = self.sustain;
                }
                self.level
            }
            EnvStage::Release => {
                let total = self.release_start * self.release_len_per_level;
                if total <= 0.0 {
                    self.level = 0.0;
                    self.stage = EnvStage::Finished;
                    return 0.0;
                }
                self.stage_pos += 1.0;
                let p = (self.stage_pos / total).min(1.0);
                self.level = self.release_start * exp_fall(p);
                if p >= 1.0 {
                    self.level = 0.0;
                    self.stage = EnvStage::Finished;
                }
                self.level
            }
            EnvStage::Finished => 0.0,
        }
    }

    pub(crate) fn note_off(&mut self) {
        if matches!(
            self.stage,
            EnvStage::Attack | EnvStage::Decay | EnvStage::Sustain
        ) {
            self.release_start = self.level;
            self.stage = EnvStage::Release;
            self.stage_pos = 0.0;
        }
    }

    pub(crate) fn is_releasing(&self) -> bool {
        matches!(self.stage, EnvStage::Release | EnvStage::Finished)
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.stage == EnvStage::Finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_envelope_matches_the_original_ramp() {
        let adsr = Adsr::new(0.010, 0.020, 0.5, 0.050).unwrap();
        let mut env = Envelope::new(&adsr, 1_000);
        // Attack: 10 frames, (n + 1) / 10.
        for frame in 0..10 {
            let v = env.next_value();
            assert!((v - (frame + 1) as f32 / 10.0).abs() < 1e-6);
        }
        // Decay: 20 frames from 1.0 to 0.5, step 0.025.
        for frame in 0..20 {
            let v = env.next_value();
            let expected = 1.0 - 0.5 * (frame + 1) as f32 / 20.0;
            assert!((v - expected).abs() < 1e-6);
        }
        for _ in 0..5 {
            assert!((env.next_value() - 0.5).abs() < 1e-6);
        }
        env.note_off();
        assert!(env.is_releasing());
        // Release step 0.02: finishes after 25 frames.
        let mut last = 1.0;
        for _ in 0..25 {
            last = env.next_value();
        }
        assert_eq!(last, 0.0);
        assert!(env.is_finished());
    }

    #[test]
    fn exponential_envelope_is_monotonic_and_finishes() {
        let adsr = Adsr::new(0.020, 0.030, 0.4, 0.040).unwrap();
        let mut env = Envelope::new_with_curve(&adsr, 1_000, EnvelopeCurve::Exponential);
        let mut previous = 0.0_f32;
        let mut attack_peak = 0.0_f32;
        for _ in 0..20 {
            let v = env.next_value();
            assert!(v >= previous - 1e-6, "attack not monotonic: {previous} -> {v}");
            assert!(v <= 1.0 + 1e-6);
            previous = v;
            attack_peak = v;
        }
        assert!((attack_peak - 1.0).abs() < 1e-4, "attack peak {attack_peak}");
        let mut previous = 1.0_f32;
        for _ in 0..30 {
            let v = env.next_value();
            assert!(v <= previous + 1e-6, "decay not monotonic: {previous} -> {v}");
            previous = v;
        }
        assert!((previous - 0.4).abs() < 1e-3, "sustain {previous}");
        for _ in 0..5 {
            assert!((env.next_value() - 0.4).abs() < 1e-6);
        }
        env.note_off();
        let mut previous = 0.4_f32;
        let mut nonzero_frames = 0;
        loop {
            let v = env.next_value();
            assert!(v <= previous + 1e-6);
            assert!(v >= -1e-6);
            if v > 0.0 {
                nonzero_frames += 1;
            }
            previous = v;
            if env.is_finished() {
                break;
            }
            assert!(nonzero_frames < 100, "release did not finish");
        }
        assert_eq!(previous, 0.0);
        // Release duration from 0.4 should be 0.4 * 40 ms = 16 frames.
        assert_eq!(nonzero_frames, 15);
    }

    #[test]
    fn exponential_zero_times_are_instant_and_finite() {
        let mut env = Envelope::new_with_curve(
            &Adsr::new(0.0, 0.0, 0.5, 0.0).unwrap(),
            1_000,
            EnvelopeCurve::Exponential,
        );
        assert_eq!(env.next_value(), 1.0);
        assert_eq!(env.next_value(), 0.5);
        assert_eq!(env.next_value(), 0.5);
        env.note_off();
        assert_eq!(env.next_value(), 0.0);
        assert!(env.is_finished());

        // Decay to zero sustain finishes; release zero slope finishes on the
        // first sample after Note Off even from a nonzero sustain level.
        let mut env = Envelope::new_with_curve(
            &Adsr::new(0.001, 0.002, 0.0, 0.0).unwrap(),
            1_000,
            EnvelopeCurve::Exponential,
        );
        for _ in 0..10 {
            let v = env.next_value();
            assert!(v.is_finite() && (0.0..=1.0).contains(&v));
        }
        assert!(env.is_finished());
    }
}
