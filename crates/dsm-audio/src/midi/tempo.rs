//! Tempo map: converts MIDI ticks to seconds and sample frames.
//!
//! The map is built from tempo meta events (`FF 51 03`) using the SMF PPQN
//! resolution. A default tempo of 500 000 µs per quarter note (120 BPM) is
//! used at tick 0 unless a tempo event overrides it. When several tempo events
//! share the same tick, the later one (higher track index, then later event in
//! the track) wins.

use crate::error::{AudioError, Result};
use crate::midi::smf::{Smf, SmfEvent, DEFAULT_TEMPO_US_PER_QUARTER};

/// One effective tempo change on the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoPoint {
    /// Absolute tick at which this tempo becomes active.
    pub tick: u64,
    /// Tempo in microseconds per quarter note.
    pub microseconds_per_quarter: u32,
    /// Timeline position of this point in seconds (computed incrementally).
    pub seconds_at_tick: f64,
}

/// Effective tempo map for a sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct TempoMap {
    ppqn: u16,
    points: Vec<TempoPoint>,
}

impl TempoMap {
    /// Builds a tempo map from `(tick, microseconds_per_quarter)` events.
    ///
    /// `ppqn` must be in `1..=32767`; every tempo must be in `1..=0xFFFFFF`.
    /// Events need not be sorted; equal ticks keep the last event in the input.
    pub fn new(ppqn: u16, tempo_events: &[(u64, u32)]) -> Result<Self> {
        if ppqn == 0 || ppqn >= 0x8000 {
            return Err(AudioError::InvalidArgument(format!(
                "PPQN {ppqn} is outside the supported range 1..=32767"
            )));
        }
        let mut raw: Vec<(u64, u32)> = Vec::with_capacity(tempo_events.len() + 1);
        raw.push((0, DEFAULT_TEMPO_US_PER_QUARTER));
        for &(tick, tempo) in tempo_events {
            if tempo == 0 {
                return Err(AudioError::InvalidArgument(format!(
                    "tempo at tick {tick} is 0 microseconds per quarter"
                )));
            }
            if tempo > 0x00FF_FFFF {
                return Err(AudioError::InvalidArgument(format!(
                    "tempo {tempo} at tick {tick} does not fit in the 24-bit SMF tempo field"
                )));
            }
            raw.push((tick, tempo));
        }
        // Stable sort: the default stays first among tick-0 entries, so any
        // explicit tick-0 tempo overrides it when collapsed.
        raw.sort_by_key(|&(tick, _)| tick);
        let mut collapsed: Vec<(u64, u32)> = Vec::with_capacity(raw.len());
        for (tick, tempo) in raw {
            if let Some(last) = collapsed.last_mut() {
                if last.0 == tick {
                    last.1 = tempo;
                    continue;
                }
            }
            collapsed.push((tick, tempo));
        }

        let mut points = Vec::with_capacity(collapsed.len());
        let mut seconds = 0.0_f64;
        for (index, &(tick, tempo)) in collapsed.iter().enumerate() {
            if index > 0 {
                let (prev_tick, prev_tempo) = collapsed[index - 1];
                seconds += (tick - prev_tick) as f64 * prev_tempo as f64
                    / (1_000_000.0 * ppqn as f64);
            }
            points.push(TempoPoint {
                tick,
                microseconds_per_quarter: tempo,
                seconds_at_tick: seconds,
            });
        }
        Ok(Self { ppqn, points })
    }

    /// Builds the tempo map for an SMF (tempo events from all tracks).
    pub fn from_smf(smf: &Smf) -> Result<Self> {
        let mut tempos = Vec::new();
        for track in &smf.tracks {
            for event in &track.events {
                if let SmfEvent::Tempo {
                    microseconds_per_quarter,
                } = event.event
                {
                    tempos.push((event.tick, microseconds_per_quarter));
                }
            }
        }
        Self::new(smf.ppqn, &tempos)
    }

    /// Ticks per quarter note used by this map.
    pub fn ppqn(&self) -> u16 {
        self.ppqn
    }

    /// Effective tempo points (always starts at tick 0).
    pub fn points(&self) -> &[TempoPoint] {
        &self.points
    }

    fn point_for_tick(&self, tick: u64) -> &TempoPoint {
        let index = self
            .points
            .partition_point(|point| point.tick <= tick)
            .saturating_sub(1);
        &self.points[index]
    }

    /// Effective tempo in microseconds per quarter note at `tick`.
    pub fn tempo_at_tick(&self, tick: u64) -> u32 {
        self.point_for_tick(tick).microseconds_per_quarter
    }

    /// Absolute timeline position of `tick` in seconds.
    pub fn seconds_at_tick(&self, tick: u64) -> f64 {
        let point = self.point_for_tick(tick);
        point.seconds_at_tick
            + (tick - point.tick) as f64 * point.microseconds_per_quarter as f64
                / (1_000_000.0 * self.ppqn as f64)
    }

    /// Sample frame of `tick` at `sample_rate`: `round(seconds_at_tick × rate)`.
    ///
    /// Rounding is applied once to the absolute time (not accumulated per
    /// event), so positions do not drift across tempo changes.
    pub fn frame_at_tick(&self, tick: u64, sample_rate: u32) -> u64 {
        let seconds = self.seconds_at_tick(tick);
        if !(seconds > 0.0) {
            return 0;
        }
        (seconds * sample_rate as f64).round().min(u64::MAX as f64) as u64
    }

    /// Duration in seconds from tick 0 to `end_tick`.
    pub fn duration_seconds(&self, end_tick: u64) -> f64 {
        self.seconds_at_tick(end_tick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tempo_is_120_bpm() {
        let map = TempoMap::new(480, &[]).unwrap();
        assert_eq!(map.points().len(), 1);
        assert_eq!(map.points()[0].tick, 0);
        assert_eq!(map.ppqn(), 480);
        assert_eq!(map.tempo_at_tick(0), 500_000);
        assert!((map.seconds_at_tick(480) - 0.5).abs() < 1e-12);
        assert!((map.seconds_at_tick(960) - 1.0).abs() < 1e-12);
        assert_eq!(map.frame_at_tick(480, 48_000), 24_000);
        assert_eq!(map.frame_at_tick(480, 44_100), 22_050);
    }

    #[test]
    fn tempo_changes_accumulate_correctly() {
        // 480 PPQN: 120 BPM for one beat (tick 0..480 = 0.5 s), then 60 BPM
        // (1 000 000 µs/quarter) for one beat (tick 480..960 = 1.0 s).
        let map = TempoMap::new(480, &[(480, 1_000_000)]).unwrap();
        assert_eq!(map.points().len(), 2);
        assert!((map.seconds_at_tick(0) - 0.0).abs() < 1e-12);
        assert!((map.seconds_at_tick(480) - 0.5).abs() < 1e-12);
        assert!((map.seconds_at_tick(720) - 1.0).abs() < 1e-12);
        assert!((map.seconds_at_tick(960) - 1.5).abs() < 1e-12);
        assert_eq!(map.frame_at_tick(960, 48_000), 72_000);
        assert_eq!(map.tempo_at_tick(479), 500_000);
        assert_eq!(map.tempo_at_tick(480), 1_000_000);
    }

    #[test]
    fn same_tick_events_use_the_last_one_and_tick_zero_overrides_default() {
        let map = TempoMap::new(
            96,
            &[(0, 600_000), (96, 400_000), (96, 250_000), (192, 500_000)],
        )
        .unwrap();
        // Default (500 000) -> explicit (600 000) at tick 0.
        assert_eq!(map.points()[0].tick, 0);
        assert_eq!(map.tempo_at_tick(0), 600_000);
        // Two tempos at tick 96: the later 250 000 wins.
        assert_eq!(map.points().len(), 3);
        assert_eq!(map.tempo_at_tick(96), 250_000);
        assert_eq!(map.tempo_at_tick(95), 600_000);
        // tick 96 at 600 000 µs = 0.6 s; from 96 to 192 at 250 000 = 0.25 s.
        assert!((map.seconds_at_tick(192) - 0.85).abs() < 1e-12);
    }

    #[test]
    fn unsorted_input_is_sorted() {
        let map = TempoMap::new(96, &[(192, 250_000), (96, 1_000_000)]).unwrap();
        let ticks: Vec<u64> = map.points().iter().map(|p| p.tick).collect();
        assert_eq!(ticks, vec![0, 96, 192]);
    }

    #[test]
    fn from_smf_collects_tempo_events_from_all_tracks_in_order() {
        let mut smf = Smf::new(1, 480).unwrap();
        smf.tracks.push(crate::midi::smf::SmfTrack {
            events: vec![
                crate::midi::smf::TrackEvent::new(
                    0,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 500_000,
                    },
                ),
                crate::midi::smf::TrackEvent::new(
                    480,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 300_000,
                    },
                ),
            ],
        });
        smf.tracks.push(crate::midi::smf::SmfTrack {
            events: vec![crate::midi::smf::TrackEvent::new(
                480,
                SmfEvent::Tempo {
                    microseconds_per_quarter: 750_000,
                },
            )],
        });
        let map = TempoMap::from_smf(&smf).unwrap();
        // Later track wins at tick 480.
        assert_eq!(map.tempo_at_tick(480), 750_000);
        assert!((map.seconds_at_tick(480) - 0.5).abs() < 1e-12);
        assert!((map.seconds_at_tick(960) - 1.25).abs() < 1e-12);
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert!(matches!(TempoMap::new(0, &[]), Err(AudioError::InvalidArgument(_))));
        assert!(matches!(TempoMap::new(0x8000, &[]), Err(AudioError::InvalidArgument(_))));
        assert!(matches!(
            TempoMap::new(480, &[(0, 0)]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            TempoMap::new(480, &[(0, 0x0100_0000)]),
            Err(AudioError::InvalidArgument(_))
        ));
    }
}
