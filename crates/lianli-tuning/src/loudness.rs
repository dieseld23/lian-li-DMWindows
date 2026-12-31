use crate::limits::{HUM_DB, MIC_USABLE_DB};
use crate::sweep::beside;
use lianli_shared::tuning::GroupProfile;
use std::f32::consts::PI;

const HIGH_PASS_HZ: [f32; 4] = [20.6, 20.6, 107.7, 737.9];
const LOW_PASS_HZ: [f32; 2] = [12_194.0, 12_194.0];
const REFERENCE_HZ: f32 = 1000.0;
const SILENCE_DB: f32 = -120.0;
const UNHEARD_DB: f32 = 1.0;
/// Kept between the fastest unheard speed and the slowest one a mode uses,
/// for a room quieter than it was during the test.
const UNHEARD_MARGIN_PERCENT: u8 = 5;

/// The fastest speed of a group that adds no sound to the room. Only a
/// microphone can tell, so a speed it did not measure says nothing.
pub fn unheard_up_to(group: &GroupProfile, floor_power: f32) -> Option<u8> {
    let heard_from = floor_power * (10f32.powf(UNHEARD_DB / 10.0) - 1.0);
    group
        .steps
        .iter()
        .filter(|step| {
            step.measured && step.pwm_percent > group.min_percent && step.excess_power < heard_from
        })
        .map(|step| step.pwm_percent)
        .max()
}

/// The slowest speed worth giving a group: below it the fans cool less and
/// are no quieter. It stays clear of a hum, upwards only while that is
/// unheard too. Without a microphone it is the group's own minimum. What the
/// owner chose comes before all of that, as long as the fans turn.
pub fn slowest_worth_running(group: &GroupProfile, floor_power: f32) -> u8 {
    if let Some(chosen) = group.chosen_min {
        return chosen.clamp(group.min_percent, 100);
    }
    let Some(unheard) = unheard_up_to(group, floor_power) else {
        return group.min_percent;
    };
    let slowest = unheard.saturating_sub(UNHEARD_MARGIN_PERCENT);
    let hum = group
        .hum_bands
        .iter()
        .find(|band| slowest > band.low_percent && slowest < band.high_percent);
    let clear = match hum {
        Some(band) if band.high_percent <= unheard => band.high_percent,
        Some(band) => band.low_percent,
        None => slowest,
    };
    clear.max(group.min_percent)
}

/// One first-order section from the bilinear transform, pre-warped at its corner.
#[derive(Clone, Copy)]
struct Section {
    feed: f32,
    back: f32,
    high_pass: bool,
}

impl Section {
    fn new(corner_hz: f32, sample_rate: f32, high_pass: bool) -> Self {
        let k = (PI * corner_hz / sample_rate).tan();
        Self {
            feed: if high_pass { 1.0 } else { k } / (1.0 + k),
            back: (1.0 - k) / (1.0 + k),
            high_pass,
        }
    }

    fn gain_at(&self, hz: f32, sample_rate: f32) -> f32 {
        let (sin, cos) = (2.0 * PI * hz / sample_rate).sin_cos();
        let sign = if self.high_pass { -1.0 } else { 1.0 };
        let numerator = ((1.0 + sign * cos).powi(2) + sin * sin).sqrt() * self.feed;
        let denominator = ((1.0 - self.back * cos).powi(2) + (self.back * sin).powi(2)).sqrt();
        numerator / denominator
    }
}

fn sections(sample_rate: f32) -> Vec<Section> {
    let nyquist = sample_rate / 2.0;
    HIGH_PASS_HZ
        .iter()
        .map(|hz| (*hz, true))
        .chain(LOW_PASS_HZ.iter().map(|hz| (hz.min(nyquist * 0.98), false)))
        .map(|(hz, high_pass)| Section::new(hz, sample_rate, high_pass))
        .collect()
}

/// RMS level after A-weighting, in decibels relative to full scale.
pub fn a_weighted_level_db(samples: &[f32], sample_rate: u32) -> f32 {
    if samples.is_empty() || sample_rate == 0 {
        return SILENCE_DB;
    }
    let rate = sample_rate as f32;
    let sections = sections(rate);
    let reference: f32 = sections
        .iter()
        .map(|section| section.gain_at(REFERENCE_HZ, rate))
        .product();
    let mut state = vec![(0.0f32, 0.0f32); sections.len()];
    let settle = (samples.len() / 10).min(sample_rate as usize / 10);
    let mut sum = 0.0f64;
    for (index, sample) in samples.iter().enumerate() {
        let mut value = *sample;
        for (section, (previous_in, previous_out)) in sections.iter().zip(state.iter_mut()) {
            let sign = if section.high_pass { -1.0 } else { 1.0 };
            let out = section.feed * (value + sign * *previous_in) + section.back * *previous_out;
            *previous_in = value;
            *previous_out = out;
            value = out;
        }
        if index >= settle {
            let weighted = f64::from(value / reference);
            sum += weighted * weighted;
        }
    }
    let rms = (sum / (samples.len() - settle).max(1) as f64).sqrt();
    if rms <= 1e-6 {
        SILENCE_DB
    } else {
        (20.0 * rms.log10()) as f32
    }
}

/// Median and the spread between the 10th and 90th percentiles.
pub fn summarize(window_levels_db: &[f32]) -> (f32, f32) {
    if window_levels_db.is_empty() {
        return (SILENCE_DB, 0.0);
    }
    let mut sorted = window_levels_db.to_vec();
    sorted.sort_by(f32::total_cmp);
    let at = |fraction: f32| sorted[((sorted.len() - 1) as f32 * fraction).round() as usize];
    (at(0.5), at(0.9) - at(0.1))
}

pub fn db_to_power(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

pub fn power_to_db(power: f32) -> f32 {
    10.0 * power.max(1e-12).log10()
}

/// The fan law: sound power rises with the fifth power of speed.
pub fn estimated_power(mean_rpm: f32, fan_count: u8) -> f32 {
    f32::from(fan_count) * (mean_rpm.max(0.0) / 1000.0).powi(5)
}

/// A quiet room, taken as one fan at 600 rpm, for runs without a microphone.
pub const ASSUMED_ROOM_FLOOR: f32 = 0.07776;

pub fn mic_usable(level_at_100_db: f32, level_at_40_db: f32) -> bool {
    level_at_100_db - level_at_40_db >= MIC_USABLE_DB
}

/// Sound power above the floor for each sweep step, and whether it was measured.
/// An unmeasured step takes the estimate, scaled to the nearest measured step.
pub fn excess_powers(
    floor_db: f32,
    step_levels_db: &[Option<f32>],
    estimate: &[f32],
) -> Vec<(f32, bool)> {
    let floor = db_to_power(floor_db);
    let measured: Vec<Option<f32>> = step_levels_db
        .iter()
        .map(|level| level.map(|db| (db_to_power(db) - floor).max(0.0)))
        .collect();
    (0..measured.len())
        .map(|index| match measured[index] {
            Some(excess) => (excess, true),
            None => {
                let estimated = estimate.get(index).copied().unwrap_or(0.0);
                let scale = (0..measured.len())
                    .filter(|other| {
                        measured[*other].is_some_and(|excess| excess > 0.0)
                            && estimate.get(*other).is_some_and(|value| *value > 0.0)
                    })
                    .min_by_key(|other| other.abs_diff(index))
                    .map_or(1.0, |other| {
                        measured[other].unwrap_or(0.0) / estimate[other]
                    });
                (estimated * scale, false)
            }
        })
        .collect()
}

/// Interior steps that stand more than 3 dB above the mean of the steps about
/// ten percent to each side.
pub fn hum_steps(percents: &[u8], levels_db: &[f32]) -> Vec<usize> {
    (0..levels_db.len().min(percents.len()))
        .filter(|index| {
            beside(percents, *index).is_some_and(|(below, above)| {
                let around = (levels_db[below] + levels_db[above]) / 2.0;
                levels_db[*index] - around > HUM_DB
            })
        })
        .collect()
}

pub fn total_db_over_floor(floor_power: f32, excess: &[f32]) -> f32 {
    let floor = floor_power.max(1e-12);
    10.0 * ((floor + excess.iter().sum::<f32>()) / floor).log10()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::tuning::{HumBand, LoudnessSource, SweepStep};

    fn sine_level(frequency: f32) -> f32 {
        let rate = 48_000u32;
        let samples: Vec<f32> = (0..rate)
            .map(|i| 0.5 * (std::f32::consts::TAU * frequency * i as f32 / rate as f32).sin())
            .collect();
        a_weighted_level_db(&samples, rate)
    }

    #[test]
    fn a_weighting_gains() {
        let at_1k = sine_level(1000.0);
        assert!((at_1k + 9.03).abs() < 0.5, "{at_1k}");
        assert!((at_1k - sine_level(100.0) - 19.1).abs() < 1.0);
        assert!((at_1k - sine_level(10_000.0) - 2.5).abs() < 1.5);
    }

    #[test]
    fn fan_law_is_15_db_per_doubling() {
        let delta =
            power_to_db(estimated_power(2000.0, 1)) - power_to_db(estimated_power(1000.0, 1));
        assert!((delta - 15.05).abs() < 0.1);
        assert!((estimated_power(1000.0, 3) / estimated_power(1000.0, 1) - 3.0).abs() < 1e-6);
    }

    #[test]
    fn excess_subtracts_floor_and_never_negative() {
        let excess = excess_powers(
            -50.0,
            &[Some(-50.0), Some(-47.0), Some(-55.0)],
            &[1.0, 2.0, 0.5],
        );
        assert_eq!(excess[0], (0.0, true));
        assert!((excess[1].0 - (db_to_power(-47.0) - db_to_power(-50.0))).abs() < 1e-9);
        assert_eq!(excess[2], (0.0, true));
    }

    #[test]
    fn missing_step_uses_scaled_estimate_and_is_flagged() {
        let excess = excess_powers(-50.0, &[Some(-45.0), None, Some(-38.0)], &[1.0, 2.0, 4.0]);
        assert!(!excess[1].1);
        assert!(excess[1].0 > excess[0].0 && excess[1].0 < excess[2].0);
    }

    #[test]
    fn unmeasured_group_returns_estimate() {
        let excess = excess_powers(-50.0, &[None, None], &[1.0, 2.0]);
        assert_eq!(excess, vec![(1.0, false), (2.0, false)]);
    }

    #[test]
    fn hum_step_found() {
        let coarse = [25, 35, 45, 55, 65];
        let levels = [-50.0, -46.0, -40.0, -41.0, -38.0];
        assert_eq!(hum_steps(&coarse, &levels), vec![2]);
    }

    #[test]
    fn a_wide_hum_is_found_between_steps_that_are_close_together() {
        let percents: Vec<u8> = (20..=100).step_by(5).collect();
        let levels: Vec<f32> = percents
            .iter()
            .map(|percent| {
                let away = (f32::from(*percent) - 50.0) / 5.0;
                -60.0 + f32::from(*percent) / 5.0 + 7.0 * (-away * away / 2.0).exp()
            })
            .collect();
        let found = hum_steps(&percents, &levels);
        assert!(found.contains(&6), "{found:?}");
        let plain: Vec<f32> = percents.iter().map(|p| f32::from(*p) / 5.0).collect();
        assert!(hum_steps(&percents, &plain).is_empty());
    }

    #[test]
    fn mic_usable_threshold() {
        assert!(mic_usable(-30.0, -36.0));
        assert!(!mic_usable(-30.0, -35.0));
    }

    #[test]
    fn total_over_floor_is_zero_with_no_excess() {
        assert!(total_db_over_floor(0.5, &[0.0, 0.0]).abs() < 1e-6);
        assert!((total_db_over_floor(1.0, &[1.0]) - 3.01).abs() < 0.01);
    }

    #[test]
    fn summarize_gives_median_and_spread() {
        let levels: Vec<f32> = (0..=10).map(|i| -50.0 + i as f32).collect();
        let (median, spread) = summarize(&levels);
        assert!((median + 45.0).abs() < 1e-6);
        assert!((spread - 8.0).abs() < 1e-6);
    }

    fn heard_group(unheard: &[u8], loudness: LoudnessSource) -> GroupProfile {
        let steps = [11u8, 20, 30, 40, 50, 60]
            .into_iter()
            .map(|pwm_percent| SweepStep {
                pwm_percent,
                rpm: vec![u16::from(pwm_percent) * 20],
                excess_power: if unheard.contains(&pwm_percent) {
                    0.0
                } else {
                    5.0
                },
                measured: loudness == LoudnessSource::Measured,
            })
            .collect();
        GroupProfile {
            device_id: "wireless:01".into(),
            name: "Bottom".into(),
            fan_count: 3,
            min_percent: 11,
            chosen_min: None,
            stalls_at: None,
            steps,
            hum_bands: Vec::new(),
            loudness,
        }
    }

    #[test]
    fn fans_unheard_at_40_percent_run_no_slower_than_35() {
        let group = heard_group(&[20, 30, 40], LoudnessSource::Measured);
        assert_eq!(unheard_up_to(&group, 10.0), Some(40));
        assert_eq!(slowest_worth_running(&group, 10.0), 35);
    }

    #[test]
    fn the_margin_never_goes_under_what_the_fans_need_to_turn() {
        let mut group = heard_group(&[20], LoudnessSource::Measured);
        group.min_percent = 18;
        assert_eq!(slowest_worth_running(&group, 10.0), 18);
    }

    #[test]
    fn fans_nobody_listened_to_keep_their_own_minimum() {
        let estimated = heard_group(&[20, 30, 40], LoudnessSource::Estimated);
        assert_eq!(unheard_up_to(&estimated, 10.0), None);
        assert_eq!(slowest_worth_running(&estimated, 10.0), 11);
        let all_heard = heard_group(&[], LoudnessSource::Measured);
        assert_eq!(slowest_worth_running(&all_heard, 10.0), 11);
    }

    #[test]
    fn the_owners_slowest_speed_stands_in_for_the_unheard_one() {
        let mut group = heard_group(&[20, 30, 40], LoudnessSource::Measured);
        for (chosen, slowest) in [(30, 30), (50, 50), (5, 11)] {
            group.chosen_min = Some(chosen);
            assert_eq!(slowest_worth_running(&group, 10.0), slowest);
        }
    }

    #[test]
    fn a_speed_the_microphone_missed_does_not_count_as_unheard() {
        let mut group = heard_group(&[20, 30, 40], LoudnessSource::Measured);
        group.steps[3].measured = false;
        assert_eq!(unheard_up_to(&group, 10.0), Some(30));
        assert_eq!(slowest_worth_running(&group, 10.0), 25);
    }

    #[test]
    fn a_slowest_speed_never_lands_in_a_hum() {
        let mut group = heard_group(&[40], LoudnessSource::Measured);
        let mut beside_a_hum = |low_percent: u8, high_percent: u8| {
            group.hum_bands = vec![HumBand {
                low_percent,
                high_percent,
                low_rpm: u16::from(low_percent) * 20,
                high_rpm: u16::from(high_percent) * 20,
            }];
            slowest_worth_running(&group, 10.0)
        };
        assert_eq!(beside_a_hum(32, 38), 38);
        assert_eq!(beside_a_hum(32, 50), 32);
    }
}
