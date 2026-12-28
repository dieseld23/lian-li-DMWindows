//! What a stretch of sound is made of: levels in third-octave bands, and the
//! tones that stand out, such as a pump's whine or a fan's hum.

use lianli_shared::tuning::{Tone, PICTURE_FROM_HZ, PICTURE_TO_HZ};
use std::f32::consts::PI;

/// Third-octave band centres from 50 Hz to 10 kHz.
pub const BAND_CENTRES_HZ: [f32; 24] = [
    50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0,
    1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10_000.0,
];

const WINDOW: usize = 8192;
const MAX_TONES: usize = 5;
const PICTURE_BANDS: usize = 160;
/// A tone rises at least this far above the sound around it.
pub(crate) const TONE_DB: f32 = 8.0;
const TONE_FROM_HZ: f32 = 80.0;
/// Bins to each side that a tone is compared with at least, which keeps the
/// comparison sound at low pitches, where a third octave is a few bins.
const NEIGHBOURS: usize = 12;
/// Bins the window smears a single tone over.
const SMEAR: usize = 3;
const FLOOR: f32 = 1e-12;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spectrum {
    /// One per entry of [`BAND_CENTRES_HZ`], relative to full scale.
    pub bands_db: Vec<f32>,
    /// The most prominent first.
    pub tones: Vec<Tone>,
    /// Fine enough to draw.
    pub picture_db: Vec<i8>,
}

/// In-place radix-2 transform. The length must be a power of two.
fn transform(re: &mut [f32], im: &mut [f32]) {
    let length = re.len();
    let mut other = 0;
    for index in 1..length {
        let mut bit = length >> 1;
        while other & bit != 0 {
            other ^= bit;
            bit >>= 1;
        }
        other |= bit;
        if index < other {
            re.swap(index, other);
            im.swap(index, other);
        }
    }
    let mut size = 2;
    while size <= length {
        let half = size / 2;
        for step in 0..half {
            let (sin, cos) = (-2.0 * PI * step as f32 / size as f32).sin_cos();
            for start in (step..length).step_by(size) {
                let far = start + half;
                let (r, i) = (re[far] * cos - im[far] * sin, re[far] * sin + im[far] * cos);
                (re[far], im[far]) = (re[start] - r, im[start] - i);
                re[start] += r;
                im[start] += i;
            }
        }
        size *= 2;
    }
}

/// Mean power per bin over half-overlapping windows.
fn mean_power(stretches: &[&[f32]]) -> Vec<f32> {
    let weights: Vec<f32> = (0..WINDOW)
        .map(|index| 0.5 - 0.5 * (2.0 * PI * index as f32 / WINDOW as f32).cos())
        .collect();
    // A sine at full scale reads as 0 dB over the bins it is spread across.
    let scale = 4.0 / (WINDOW as f32 * weights.iter().map(|weight| weight * weight).sum::<f32>());
    let mut power = vec![0.0f32; WINDOW / 2];
    let mut windows = 0;
    let (mut re, mut im) = (vec![0.0f32; WINDOW], vec![0.0f32; WINDOW]);
    let blocks = stretches
        .iter()
        .flat_map(|stretch| stretch.windows(WINDOW).step_by(WINDOW / 2));
    for block in blocks {
        for (index, sample) in block.iter().enumerate() {
            re[index] = sample * weights[index];
        }
        im.fill(0.0);
        transform(&mut re, &mut im);
        for (bin, total) in power.iter_mut().enumerate() {
            *total += (re[bin] * re[bin] + im[bin] * im[bin]) * scale;
        }
        windows += 1;
    }
    for total in &mut power {
        *total /= windows.max(1) as f32;
    }
    power
}

fn decibels(power: f32) -> f32 {
    10.0 * power.max(FLOOR).log10()
}

/// Empty when there is less sound than one window.
pub fn spectrum(samples: &[f32], sample_rate: u32) -> Spectrum {
    spectrum_of(&[samples], sample_rate)
}

/// As [`spectrum`], over stretches that do not follow on from each other.
pub fn spectrum_of(stretches: &[&[f32]], sample_rate: u32) -> Spectrum {
    if stretches.iter().all(|stretch| stretch.len() < WINDOW) || sample_rate == 0 {
        return Spectrum::default();
    }
    let power = mean_power(stretches);
    let bin_hz = sample_rate as f32 / WINDOW as f32;
    let sixth = 2f32.powf(1.0 / 6.0);
    let bands_db = BAND_CENTRES_HZ
        .iter()
        .map(|centre| {
            let from = (centre / sixth / bin_hz).round() as usize;
            let to = ((centre * sixth / bin_hz).round() as usize).max(from + 1);
            let inside = power.iter().take(to).skip(from);
            decibels(inside.sum())
        })
        .collect();
    Spectrum {
        bands_db,
        tones: tones(&power, bin_hz, sixth),
        picture_db: picture(&power, bin_hz),
    }
}

/// The loudest in each of many narrow bands, evenly spaced in octaves. A
/// narrow tone keeps its height that way.
fn picture(power: &[f32], bin_hz: f32) -> Vec<i8> {
    let step = (PICTURE_TO_HZ / PICTURE_FROM_HZ).powf(1.0 / PICTURE_BANDS as f32);
    let bin = |hz: f32| (hz / bin_hz).round() as usize;
    (0..PICTURE_BANDS)
        .map(|band| {
            let from = PICTURE_FROM_HZ * step.powi(band as i32);
            let bins = bin(from)..bin(from * step).max(bin(from) + 1);
            let inside = power.iter().take(bins.end).skip(bins.start);
            decibels(inside.copied().fold(0.0, f32::max))
                .round()
                .clamp(-127.0, 0.0) as i8
        })
        .collect()
}

fn tones(power: &[f32], bin_hz: f32, sixth: f32) -> Vec<Tone> {
    let mut found = Vec::new();
    let first = (TONE_FROM_HZ / bin_hz).ceil() as usize;
    for bin in first.max(1)..power.len().saturating_sub(1) {
        let level = power[bin];
        // Louder than all it could be smeared from, so each tone counts once.
        let near = &power[bin.saturating_sub(SMEAR)..(bin + SMEAR + 1).min(power.len())];
        if level <= FLOOR * 10.0 || near.iter().any(|other| *other > level) {
            continue;
        }
        let hz = bin as f32 * bin_hz;
        let reach = (((hz * sixth - hz) / bin_hz) as usize).max(NEIGHBOURS);
        let around = bin.saturating_sub(reach)..(bin + reach + 1).min(power.len());
        let mut others: Vec<f32> = around
            .filter(|other| other.abs_diff(bin) > SMEAR)
            .map(|other| power[other])
            .collect();
        others.sort_by(f32::total_cmp);
        let Some(typical) = others.get(others.len() / 2) else {
            continue;
        };
        let prominence_db = decibels(level) - decibels(*typical);
        if prominence_db < TONE_DB {
            continue;
        }
        let (before, at, after) = (
            decibels(power[bin - 1]),
            decibels(level),
            decibels(power[bin + 1]),
        );
        let bend = before - 2.0 * at + after;
        let shift = if bend < 0.0 {
            (0.5 * (before - after) / bend).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        found.push(Tone {
            hz: (bin as f32 + shift) * bin_hz,
            prominence_db,
        });
    }
    found.sort_by(|a, b| b.prominence_db.total_cmp(&a.prominence_db));
    found.truncate(MAX_TONES);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    #[test]
    fn a_tone_stands_at_its_pitch_in_the_picture() {
        let samples: Vec<f32> = (0..RATE)
            .map(|index| 0.1 * (2.0 * PI * 1000.0 * index as f32 / RATE as f32).sin())
            .collect();
        let picture = spectrum(&samples, RATE).picture_db;
        assert_eq!(picture.len(), PICTURE_BANDS);
        let loudest = (0..picture.len())
            .max_by_key(|band| picture[*band])
            .unwrap();
        let octaves = (PICTURE_TO_HZ / PICTURE_FROM_HZ).log2();
        let share = (loudest as f32 + 0.5) / PICTURE_BANDS as f32;
        let hz = PICTURE_FROM_HZ * 2f32.powf(octaves * share);
        assert!((hz / 1000.0 - 1.0).abs() < 0.05, "{hz}");
        assert!(picture[loudest] > picture[loudest / 2] + 40);
    }

    fn sound(make: impl Fn(f32, f32) -> f32) -> Vec<f32> {
        let mut seed = 1u32;
        (0..RATE * 4)
            .map(|index| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 32_768.0 - 1.0;
                make(index as f32 / RATE as f32, noise)
            })
            .collect()
    }

    fn sine(hz: f32, seconds: f32) -> f32 {
        // Whole turns are dropped first, since a long phase loses its precision.
        (2.0 * PI * (hz * seconds).fract()).sin()
    }

    fn strongest(found: &Spectrum) -> f32 {
        let index = (0..found.bands_db.len())
            .max_by(|a, b| found.bands_db[*a].total_cmp(&found.bands_db[*b]))
            .unwrap();
        BAND_CENTRES_HZ[index]
    }

    #[test]
    fn a_pure_tone_is_found_at_its_frequency_level_and_band() {
        for (hz, band) in [(1000.0, 1000.0), (127.0, 125.0), (6200.0, 6300.0)] {
            let found = spectrum(&sound(|t, noise| 0.1 * sine(hz, t) + 0.0005 * noise), RATE);
            assert!(!found.tones.is_empty(), "no tone at {hz}");
            assert!(
                (found.tones[0].hz - hz).abs() < 0.02 * hz,
                "{:?}",
                found.tones
            );
            assert_eq!(strongest(&found), band);
            let level = found.bands_db.iter().copied().fold(f32::MIN, f32::max);
            assert!((level + 20.0).abs() < 1.0, "{level} dB for a tone at -20");
        }
    }

    #[test]
    fn two_tones_in_noise_are_both_found_and_only_they() {
        let found = spectrum(
            &sound(|t, noise| 0.02 * sine(240.0, t) + 0.02 * sine(3300.0, t) + 0.02 * noise),
            RATE,
        );
        let near = |hz: f32| {
            found
                .tones
                .iter()
                .any(|tone| (tone.hz - hz).abs() < 0.02 * hz)
        };
        assert!(near(240.0) && near(3300.0), "{:?}", found.tones);
        assert_eq!(found.tones.len(), 2, "{:?}", found.tones);
    }

    #[test]
    fn noise_alone_has_no_tone() {
        let found = spectrum(&sound(|_, noise| 0.05 * noise), RATE);
        assert_eq!(found.tones, []);
        // Each band is as wide as its pitch, so even noise rises by the band.
        assert!(found.bands_db[20] > found.bands_db[5] + 10.0);
    }

    #[test]
    fn silence_and_a_scrap_of_sound_give_no_tones() {
        let silent = spectrum(&vec![0.0; WINDOW * 2], RATE);
        assert_eq!(silent.tones, []);
        assert!(silent.bands_db.iter().all(|band| band.is_finite()));
        assert_eq!(spectrum(&[0.1; 100], RATE), Spectrum::default());
    }
}
