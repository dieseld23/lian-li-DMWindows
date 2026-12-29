//! Turns recorded samples into the few figures the app keeps, and judges
//! whether a microphone hears well enough to be used.

use crate::loudness::{a_weighted_level_db, db_to_power, power_to_db, summarize};
use crate::spectrum::{spectrum_of, CloseLook, Spectrum};
use lianli_shared::tuning::SoundMoment;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const WINDOWS_PER_SECOND: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    /// A-weighted, over the quieter half of the recording.
    pub level_db: f32,
    pub spread_db: f32,
    pub spectrum: Spectrum,
    /// The level of every quarter of a second, in order.
    pub series_db: Vec<f32>,
    /// Empty where nobody asked for them.
    pub moments: Vec<SoundMoment>,
    pub close: CloseLook,
}

/// A fan sounds the same all the time, and what passes by adds to it. So the
/// quieter half of the recording is the fan's, and a cough or a door in the
/// other half is left out. `None` when there is too little sound to say.
pub fn reduce(samples: &[f32], sample_rate: u32) -> Option<Heard> {
    let window = (sample_rate as usize / WINDOWS_PER_SECOND).max(1);
    let levels: Vec<f32> = samples
        .chunks_exact(window)
        .map(|chunk| a_weighted_level_db(chunk, sample_rate))
        .collect();
    if levels.len() < 2 {
        return None;
    }
    let mut order: Vec<usize> = (0..levels.len()).collect();
    order.sort_by(|a, b| levels[*a].total_cmp(&levels[*b]));
    order.truncate(levels.len().div_ceil(2));
    order.sort_unstable();
    let kept: Vec<f32> = order.iter().map(|index| levels[*index]).collect();
    let power = kept.iter().map(|level| db_to_power(*level)).sum::<f32>() / kept.len() as f32;

    let mut stretches: Vec<&[f32]> = Vec::new();
    let mut from = 0;
    for at in 1..=order.len() {
        if at == order.len() || order[at] != order[at - 1] + 1 {
            stretches.push(&samples[order[from] * window..(order[at - 1] + 1) * window]);
            from = at;
        }
    }
    Some(Heard {
        level_db: power_to_db(power),
        spread_db: summarize(&kept).1,
        spectrum: spectrum_of(&stretches, sample_rate),
        series_db: levels,
        moments: Vec::new(),
        close: CloseLook::default(),
    })
}

const MOMENTS_PER_SECOND: usize = 2;

/// Every half second of a recording by itself, over the second around it.
pub fn moments(samples: &[f32], sample_rate: u32) -> Vec<SoundMoment> {
    let window = sample_rate as usize;
    if window == 0 || samples.len() < window {
        return Vec::new();
    }
    let step = (window / MOMENTS_PER_SECOND).max(1);
    samples
        .windows(window)
        .step_by(step)
        .enumerate()
        .map(|(index, second)| {
            let spectrum = spectrum_of(&[second], sample_rate);
            SoundMoment {
                at_s: index as f32 / MOMENTS_PER_SECOND as f32 + 0.5,
                level_db: a_weighted_level_db(second, sample_rate),
                tones: spectrum.tones,
                spectrum_db: spectrum.picture_db,
            }
        })
        .collect()
}

/// How much louder a sound got on its way than it was in the end, in
/// decibels. `None` when it is too short to tell.
pub fn overshoot_db(series_db: &[f32]) -> Option<f32> {
    let end = series_db.len().checked_sub(WINDOWS_PER_SECOND * 2)?;
    let mut last: Vec<f32> = series_db[end..].to_vec();
    last.sort_by(f32::total_cmp);
    let settled = last[last.len() / 2];
    // Three windows together, so that a click does not count.
    let peak = series_db
        .windows(3)
        .map(|near| near.iter().copied().fold(f32::INFINITY, f32::min))
        .fold(f32::MIN, f32::max);
    (peak > f32::MIN).then(|| (peak - settled).max(0.0))
}

/// The samples of the channel that carries the most sound. A plug with one
/// contact leaves the other channel of a stereo input empty, and averaging
/// the two would halve what the microphone heard.
pub fn loudest_channel(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let channels = channels.max(1);
    let energy = |channel: usize| {
        interleaved
            .iter()
            .skip(channel)
            .step_by(channels)
            .map(|sample| f64::from(*sample) * f64::from(*sample))
            .sum::<f64>()
    };
    let loudest = (0..channels)
        .max_by(|a, b| energy(*a).total_cmp(&energy(*b)))
        .unwrap_or(0);
    interleaved
        .iter()
        .skip(loudest)
        .step_by(channels)
        .copied()
        .collect()
}

/// How long one reading of the live meter covers.
pub const METER_WINDOW_SECONDS: f32 = 0.2;
const METER_MEMORY: usize = 50;
const NOTHING_DB: f32 = -110.0;
const FAINT_DB: f32 = -75.0;
const CLAP_DB: f32 = 15.0;
/// Readings without a clap before a faint microphone is called out.
const PATIENCE: usize = 40;
const CLIPPED_PEAK: f32 = 0.99;
/// How many readings a distorted one is remembered for.
const CLIPPED_MEMORY: usize = 15;
const UNSTEADY_DB: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HearingVerdict {
    /// Not a single sound arrives.
    Nothing,
    /// Hardly more than the input's own noise, and no clap got through.
    AlmostNothing,
    WaitingForClap,
    Distorted,
    /// The room keeps changing, so a fan could not be told from it.
    Unsteady,
    Good,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HearingView {
    pub level_db: f32,
    pub background_db: f32,
    pub clap_heard: bool,
    pub verdict: HearingVerdict,
}

/// Follows a live microphone and says what is wrong with it, if anything.
#[derive(Debug, Clone, Default)]
pub struct Hearing {
    levels: VecDeque<f32>,
    fed: usize,
    clap_heard: bool,
    since_clipped: Option<usize>,
}

impl Hearing {
    /// Takes in one window: its A-weighted level and highest sample.
    pub fn feed(&mut self, level_db: f32, peak: f32) {
        let background = self.background_db();
        // A dead input that comes alive, as on unmuting, is no clap.
        let live = background > NOTHING_DB;
        if live && self.levels.len() >= WINDOWS_PER_SECOND && level_db >= background + CLAP_DB {
            self.clap_heard = true;
        }
        self.since_clipped = if peak >= CLIPPED_PEAK {
            Some(0)
        } else {
            self.since_clipped
                .map(|ago| ago + 1)
                .filter(|ago| *ago < CLIPPED_MEMORY)
        };
        self.levels.push_back(level_db);
        if self.levels.len() > METER_MEMORY {
            self.levels.pop_front();
        }
        self.fed += 1;
    }

    fn at(&self, fraction: f32) -> Option<f32> {
        let mut sorted: Vec<f32> = self.levels.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        let index = (sorted.len().checked_sub(1)? as f32 * fraction).round() as usize;
        sorted.get(index).copied()
    }

    fn background_db(&self) -> f32 {
        self.at(0.2).unwrap_or(f32::MAX)
    }

    /// `None` until something was fed.
    pub fn view(&self) -> Option<HearingView> {
        let level_db = *self.levels.back()?;
        let background_db = self.background_db();
        let wobble = self.at(0.5)? - self.at(0.1)?;
        let verdict = if background_db <= NOTHING_DB && !self.clap_heard {
            HearingVerdict::Nothing
        } else if self.since_clipped.is_some() {
            HearingVerdict::Distorted
        } else if !self.clap_heard {
            if background_db < FAINT_DB && self.fed > PATIENCE {
                HearingVerdict::AlmostNothing
            } else {
                HearingVerdict::WaitingForClap
            }
        } else if wobble > UNSTEADY_DB && self.levels.len() == METER_MEMORY {
            HearingVerdict::Unsteady
        } else {
            HearingVerdict::Good
        };
        Some(HearingView {
            level_db,
            background_db,
            clap_heard: self.clap_heard,
            verdict,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    #[test]
    fn each_moment_tells_its_own_second() {
        let seconds = 6;
        let samples: Vec<f32> = (0..seconds * RATE)
            .map(|index| {
                let at = index as f32 / RATE as f32;
                let gain = if at < 3.0 { 0.001 } else { 0.1 };
                gain * (2.0 * std::f32::consts::PI * 1000.0 * at).sin()
            })
            .collect();
        let heard = moments(&samples, RATE);
        assert_eq!(heard.len(), 11);
        assert_eq!((heard[0].at_s, heard[10].at_s), (0.5, 5.5));
        let rise = heard[8].level_db - heard[1].level_db;
        assert!((rise - 40.0).abs() < 1.0, "{rise}");
        assert!((heard[8].tones[0].hz - 1000.0).abs() < 10.0);
        assert!(moments(&samples[..100], RATE).is_empty());
    }

    fn noise(seconds: f32, gain: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut seed = 7u32;
        (0..(RATE as f32 * seconds) as usize)
            .map(|index| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 16) as f32 / 32_768.0 - 1.0) * gain(index as f32 / RATE as f32)
            })
            .collect()
    }

    #[test]
    fn a_noise_that_passes_does_not_change_what_was_heard() {
        let calm = reduce(&noise(8.0, |_| 0.01), RATE).unwrap();
        let door = reduce(
            &noise(8.0, |at| if (2.0..5.0).contains(&at) { 0.3 } else { 0.01 }),
            RATE,
        )
        .unwrap();
        assert!(
            (calm.level_db - door.level_db).abs() < 0.5,
            "{} against {}",
            calm.level_db,
            door.level_db
        );
        let band = |heard: &Heard| heard.spectrum.bands_db[14];
        assert!((band(&calm) - band(&door)).abs() < 1.5);
    }

    #[test]
    fn a_sound_that_stays_is_heard() {
        let quiet = reduce(&noise(8.0, |_| 0.01), RATE).unwrap();
        let loud = reduce(&noise(8.0, |_| 0.02), RATE).unwrap();
        assert!((loud.level_db - quiet.level_db - 6.0).abs() < 0.3);
        assert!(loud.spread_db < 1.0);
    }

    #[test]
    fn an_overshoot_is_told_from_a_click_and_from_a_plain_rise() {
        let rise = |over: &[f32]| -> Vec<f32> {
            let mut series = vec![-66.0; 12];
            series.extend(over);
            series.extend([-55.0; 12]);
            series
        };
        assert_eq!(overshoot_db(&rise(&[-60.0, -57.0])), Some(0.0));
        assert_eq!(overshoot_db(&rise(&[-57.0, -40.0, -55.0])), Some(0.0));
        let over = overshoot_db(&rise(&[-57.0, -52.0, -51.0, -51.0, -52.0, -54.0])).unwrap();
        assert!((over - 3.0).abs() < 0.1, "{over}");
        assert_eq!(overshoot_db(&[-50.0; 4]), None);
    }

    #[test]
    fn a_scrap_of_sound_is_not_judged() {
        assert_eq!(reduce(&[0.1; 100], RATE), None);
    }

    #[test]
    fn a_plug_with_one_contact_loses_nothing() {
        let interleaved: Vec<f32> = [0.5, 0.0, -0.5, 0.01].repeat(10);
        assert_eq!(
            loudest_channel(&interleaved, 2),
            [0.5, -0.5].repeat(10),
            "the left channel carries the sound"
        );
        assert_eq!(loudest_channel(&[0.1, 0.2], 1), [0.1, 0.2]);
    }

    fn after(readings: &[(f32, usize)]) -> HearingView {
        let mut hearing = Hearing::default();
        for (level, count) in readings {
            for index in 0..*count {
                hearing.feed(level + (index % 3) as f32 * 0.2, 0.1);
            }
        }
        hearing.view().unwrap()
    }

    #[test]
    fn a_dead_input_and_a_faint_one_are_told_apart_from_a_good_one() {
        assert_eq!(after(&[(-120.0, 10)]).verdict, HearingVerdict::Nothing);
        assert_eq!(after(&[(-80.0, 60)]).verdict, HearingVerdict::AlmostNothing);
        assert_eq!(
            after(&[(-80.0, 10)]).verdict,
            HearingVerdict::WaitingForClap,
            "the user is given time to clap"
        );
        assert_eq!(
            after(&[(-80.0, 10), (-40.0, 1), (-80.0, 10)]).verdict,
            HearingVerdict::Good,
            "a low level that still hears a clap is only a low level"
        );
        assert_eq!(
            after(&[(-50.0, 60)]).verdict,
            HearingVerdict::WaitingForClap
        );
    }

    #[test]
    fn unmuting_is_not_taken_for_a_clap() {
        let view = after(&[(-120.0, 20), (-66.0, 60)]);
        assert!(!view.clap_heard);
        assert_eq!(view.verdict, HearingVerdict::WaitingForClap);
    }

    #[test]
    fn distortion_is_reported_and_then_forgotten() {
        let mut hearing = Hearing::default();
        for _ in 0..10 {
            hearing.feed(-50.0, 0.1);
        }
        hearing.feed(-5.0, 1.0);
        assert_eq!(hearing.view().unwrap().verdict, HearingVerdict::Distorted);
        for _ in 0..20 {
            hearing.feed(-50.0, 0.1);
        }
        assert_eq!(hearing.view().unwrap().verdict, HearingVerdict::Good);
    }

    #[test]
    fn a_room_that_keeps_changing_is_reported() {
        let mut hearing = Hearing::default();
        for index in 0..60 {
            hearing.feed(if index % 2 == 0 { -60.0 } else { -44.0 }, 0.1);
        }
        assert_eq!(hearing.view().unwrap().verdict, HearingVerdict::Unsteady);
    }

    #[test]
    fn nothing_is_said_before_anything_was_heard() {
        assert_eq!(Hearing::default().view(), None);
    }
}
