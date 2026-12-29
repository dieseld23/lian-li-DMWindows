//! What a stretch of sound is made of: levels in third-octave bands, and the
//! tones that stand out, such as a pump's whine or a fan's hum.

use crate::loudness::a_weighted_level_db;
use lianli_shared::tuning::{Tone, CLOSE_POINTS, PICTURE_FROM_HZ, PICTURE_TO_HZ};
use std::f32::consts::PI;

/// Third-octave band centres from 50 Hz to 10 kHz.
pub const BAND_CENTRES_HZ: [f32; 24] = [
    50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0,
    1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10_000.0,
];

const WINDOW: usize = 8192;
/// Four times as fine, for a sound that holds still.
const CLOSE_WINDOW: usize = 4 * WINDOW;
/// A stretch this far over the quieter ones had something else in it.
const CLOSE_LOUDER_DB: f32 = 1.5;
const MAX_TONES: usize = 5;
const MAX_CLOSE_TONES: usize = 12;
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

/// A sound that held still, looked at closely.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CloseLook {
    /// [`CLOSE_POINTS`] levels in tenths of a decibel.
    pub close_db: Vec<i16>,
    pub tones: Vec<Tone>,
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

/// Mean power per bin over blocks of one length, a power of two.
fn mean_power<'a>(length: usize, blocks: impl Iterator<Item = &'a [f32]>) -> Vec<f32> {
    let weights: Vec<f32> = (0..length)
        .map(|index| 0.5 - 0.5 * (2.0 * PI * index as f32 / length as f32).cos())
        .collect();
    // A sine at full scale reads as 0 dB over the bins it is spread across.
    let scale = 4.0 / (length as f32 * weights.iter().map(|weight| weight * weight).sum::<f32>());
    let mut power = vec![0.0f32; length / 2];
    let mut windows = 0;
    let (mut re, mut im) = (vec![0.0f32; length], vec![0.0f32; length]);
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
    let blocks = stretches
        .iter()
        .flat_map(|stretch| stretch.windows(WINDOW).step_by(WINDOW / 2));
    let power = mean_power(WINDOW, blocks);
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
        tones: tones(&power, bin_hz, sixth, MAX_TONES),
        picture_db: loudest_in_bands(&power, bin_hz, PICTURE_BANDS)
            .map(|level| level.round().clamp(-127.0, 0.0) as i8)
            .collect(),
    }
}

/// The mean power of a sound that held still. A passing noise is left out
/// by leaving out the stretches it made louder. `None` when there is too
/// little.
fn steady_power(samples: &[f32], sample_rate: u32, window: usize) -> Option<Vec<f32>> {
    let blocks: Vec<(&[f32], f32)> = samples
        .windows(window)
        .step_by(window / 2)
        .map(|block| (block, a_weighted_level_db(block, sample_rate)))
        .collect();
    let mut levels: Vec<f32> = blocks.iter().map(|(_, level)| *level).collect();
    levels.sort_by(f32::total_cmp);
    let quiet = levels.get(levels.len() / 4).filter(|_| sample_rate > 0)?;
    let kept = blocks
        .iter()
        .filter(|(_, level)| *level <= quiet + CLOSE_LOUDER_DB)
        .map(|(block, _)| *block);
    Some(mean_power(window, kept))
}

/// Halvings of the pitch step that a recording still has enough sound for.
pub const FINEST: u8 = 2;

/// The levels between two pitches, evenly spaced in octaves. Each step of
/// `fineness` halves how far apart two pitches must be to be told apart.
/// Empty when there is too little sound.
pub fn look_closer(
    samples: &[f32],
    sample_rate: u32,
    (from_hz, to_hz): (f32, f32),
    points: usize,
    fineness: u8,
) -> Vec<f32> {
    let window = CLOSE_WINDOW << fineness.min(FINEST);
    let Some(power) = steady_power(samples, sample_rate, window) else {
        return Vec::new();
    };
    let bin_hz = sample_rate as f32 / window as f32;
    let step = (to_hz / from_hz).powf(1.0 / points.max(1) as f32);
    let at = |bin: usize| decibels(power.get(bin).copied().unwrap_or(0.0));
    (0..points)
        .map(|point| {
            let low = from_hz * step.powi(point as i32) / bin_hz;
            let inside = low.ceil() as usize..(low * step).ceil() as usize;
            if !inside.is_empty() {
                return inside.map(at).fold(f32::MIN, f32::max);
            }
            let middle = low * step.sqrt();
            let below = middle.floor();
            let (one, other) = (at(below as usize), at(below as usize + 1));
            one + (other - one) * (middle - below)
        })
        .collect()
}

/// What a sound that held still is made of. Empty when there is too little.
pub fn close_look(samples: &[f32], sample_rate: u32) -> CloseLook {
    let Some(power) = steady_power(samples, sample_rate, CLOSE_WINDOW) else {
        return CloseLook::default();
    };
    let bin_hz = sample_rate as f32 / CLOSE_WINDOW as f32;
    CloseLook {
        close_db: loudest_in_bands(&power, bin_hz, CLOSE_POINTS)
            .map(|level| (level * 10.0).round() as i16)
            .collect(),
        tones: tones(&power, bin_hz, 2f32.powf(1.0 / 6.0), MAX_CLOSE_TONES),
    }
}

/// The loudest in each of many narrow bands, evenly spaced in octaves. A
/// narrow tone keeps its height that way.
fn loudest_in_bands(
    power: &[f32],
    bin_hz: f32,
    bands: usize,
) -> impl Iterator<Item = f32> + use<'_> {
    let step = (PICTURE_TO_HZ / PICTURE_FROM_HZ).powf(1.0 / bands as f32);
    let bin = move |hz: f32| (hz / bin_hz).round() as usize;
    (0..bands).map(move |band| {
        let from = PICTURE_FROM_HZ * step.powi(band as i32);
        let bins = bin(from)..bin(from * step).max(bin(from) + 1);
        let inside = power.iter().take(bins.end).skip(bins.start);
        decibels(inside.copied().fold(0.0, f32::max))
    })
}

fn tones(power: &[f32], bin_hz: f32, sixth: f32, most: usize) -> Vec<Tone> {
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
    found.truncate(most);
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

    /// So many seconds of a steady hiss with something in it.
    fn long(seconds: f32, what: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut seed = 3u32;
        (0..(RATE as f32 * seconds) as usize)
            .map(|index| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 32_768.0 - 1.0;
                0.01 * noise + what(index as f32 / RATE as f32)
            })
            .collect()
    }

    fn point_of(hz: f32) -> usize {
        let share = (hz / PICTURE_FROM_HZ).ln() / (PICTURE_TO_HZ / PICTURE_FROM_HZ).ln();
        (share * CLOSE_POINTS as f32) as usize
    }

    #[test]
    fn a_close_look_tells_two_pitches_apart_that_a_quick_one_does_not() {
        let pair = long(20.0, |t| 0.003 * (sine(265.0, t) + sine(275.0, t)));
        let near = |tones: &[Tone]| {
            let close = |hz: f32| tones.iter().any(|tone| (tone.hz - hz).abs() < 1.0);
            close(265.0) && close(275.0)
        };
        assert!(!near(&spectrum(&pair, RATE).tones));
        let look = close_look(&pair, RATE);
        assert!(near(&look.tones), "{:?}", look.tones);
        assert_eq!(look.close_db.len(), CLOSE_POINTS);
        let around = |hz: f32| &look.close_db[point_of(hz) - 1..=point_of(hz) + 1];
        let dip = *around(270.0).iter().min().unwrap();
        for hz in [265.0, 275.0] {
            assert!(around(hz).iter().max() > Some(&(dip + 100)), "{hz}");
        }
    }

    #[test]
    fn a_closer_look_tells_two_fans_of_one_group_apart() {
        // Nine blades at 1755 and at 1763 rpm.
        let (one, other) = (263.25, 264.45);
        let pair = long(20.0, |t| 0.003 * (sine(one, t) + sine(other, t)));
        let (from, to, points) = (255.0, 273.0, 720);
        let dip = |fineness: u8| {
            let levels = look_closer(&pair, RATE, (from, to), points, fineness);
            assert_eq!(levels.len(), points);
            let at = |hz: f32| {
                let share = (hz / from).ln() / (to / from).ln();
                levels[(share * points as f32) as usize]
            };
            at(one).min(at(other)) - at((one + other) / 2.0)
        };
        assert!(dip(0) < 3.0, "{}", dip(0));
        assert!(dip(FINEST) > 5.0, "{}", dip(FINEST));
        assert!(look_closer(&[0.1; 100], RATE, (from, to), points, 1).is_empty());
    }

    #[test]
    fn fans_that_throb_together_are_not_taken_for_a_passing_noise() {
        let look = |hz: f32| {
            let pair = long(20.0, |t| 0.003 * (sine(263.0, t) + sine(hz, t)));
            let levels = look_closer(&pair, RATE, (255.0, 273.0), 720, 0);
            levels.into_iter().fold(f32::MIN, f32::max)
        };
        // Two equal pitches are as loud apart as when they run together, but
        // for the three decibels that sharing one place adds.
        let (apart, together) = (look(271.0), look(264.2));
        assert!(
            (-0.5..4.5).contains(&(together - apart)),
            "{together} {apart}"
        );
    }

    #[test]
    fn a_close_look_finds_a_pitch_that_drowns_in_the_hiss_of_a_quick_one() {
        let faint = long(20.0, |t| 0.00022 * sine(3000.0, t));
        let has = |tones: &[Tone]| tones.iter().any(|tone| (tone.hz - 3000.0).abs() < 5.0);
        assert!(!has(&spectrum(&faint, RATE).tones));
        assert!(has(&close_look(&faint, RATE).tones));
    }

    #[test]
    fn a_noise_that_passes_is_left_out_of_a_close_look() {
        let calm = close_look(&long(20.0, |t| 0.003 * sine(265.0, t)), RATE);
        let car = |t: f32| {
            let passes = (6.0..11.0).contains(&t);
            0.003 * sine(265.0, t) + if passes { 0.1 * sine(900.0, t) } else { 0.0 }
        };
        let passed = close_look(&long(20.0, car), RATE);
        assert!(!passed
            .tones
            .iter()
            .any(|tone| (tone.hz - 900.0).abs() < 20.0));
        let at = point_of(900.0);
        assert!((calm.close_db[at] - passed.close_db[at]).abs() < 30);
        assert_eq!(close_look(&[0.1; 100], RATE), CloseLook::default());
    }

    #[test]
    fn silence_and_a_scrap_of_sound_give_no_tones() {
        let silent = spectrum(&vec![0.0; WINDOW * 2], RATE);
        assert_eq!(silent.tones, []);
        assert!(silent.bands_db.iter().all(|band| band.is_finite()));
        assert_eq!(spectrum(&[0.1; 100], RATE), Spectrum::default());
    }
}
