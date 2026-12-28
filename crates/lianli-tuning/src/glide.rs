//! Reads a stretch of sound during which something sped up evenly and slowed
//! down again. What belongs to a speed is heard on both ways, and what passed
//! by only on one.

use crate::loudness::{db_to_power, power_to_db};
use lianli_shared::tuning::{SoundMoment, Tone};

/// Steps a glide is cut into, in percent of speed.
const STEP: u8 = 5;
/// The two ways may differ by this much at one speed and still agree.
pub(crate) const AGREE_DB: f32 = 1.5;
pub(crate) const UNSURE_DB: f32 = 3.0;
/// The share of steps that may disagree before the glide is heard again.
pub(crate) const MOST_DISAGREE: f32 = 1.0 / 3.0;
/// Fans follow their command, and the sound its fans, this late at most.
const MOST_LATE_S: f32 = 5.0;
const LATE_STEP_S: f32 = 0.25;
/// Between speeds that explain the sound equally well the usual delay wins.
const USUAL_LATE_S: f32 = 1.0;
const UNUSUAL_COSTS_DB: f32 = 0.02;
const SAME_PITCH: f32 = 0.04;
/// Reports further apart than this say little about the speeds between them.
const LONGEST_GAP_S: f32 = 6.0;

/// The way up from one speed to another and back, in percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    pub low: u8,
    pub high: u8,
    pub way_s: f32,
    pub top_s: f32,
}

impl Glide {
    pub fn seconds(&self) -> f32 {
        2.0 * self.way_s + self.top_s
    }

    /// The speed so many seconds after it began, the slowest before and after.
    pub fn percent_at(&self, at_s: f32) -> f32 {
        let (low, high) = (f32::from(self.low), f32::from(self.high));
        let from_end = self.seconds() - at_s;
        let along = (at_s.min(from_end) / self.way_s).clamp(0.0, 1.0);
        low + (high - low) * along
    }

    /// Whether this moment lies on the way up.
    fn rising(&self, at_s: f32) -> bool {
        at_s < self.seconds() / 2.0
    }

    /// The speeds it is cut at.
    pub fn steps(&self) -> Vec<u8> {
        let first = (self.low / STEP + 1) * STEP;
        // A step right beside the slowest speed says the same twice.
        let first = if first - self.low < 3 {
            first + STEP
        } else {
            first
        };
        std::iter::once(self.low)
            .chain((first..self.high).step_by(usize::from(STEP)))
            .chain((self.high > self.low).then_some(self.high))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlideStep {
    pub percent: u8,
    pub level_db: f32,
    /// The level on each way.
    pub ways_db: Vec<f32>,
    /// Heard on both ways.
    pub tones: Vec<Tone>,
    /// The quieter of the two ways at each pitch.
    pub spectrum_db: Vec<i8>,
    pub unsure: bool,
    /// The two ways differed here.
    pub differs: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cut {
    pub steps: Vec<GlideStep>,
    /// Too much of it was heard on one way only.
    pub disturbed: bool,
}

fn middle(mut levels: Vec<f32>) -> Option<f32> {
    levels.sort_by(f32::total_cmp);
    levels.get(levels.len() / 2).copied()
}

/// The moments of each step on the way up and on the way down, when sound
/// follows the command `late_s` later.
fn sides<'a>(
    glide: &Glide,
    began_s: f32,
    late_s: f32,
    moments: &'a [SoundMoment],
) -> Vec<[Vec<&'a SoundMoment>; 2]> {
    let steps = glide.steps();
    let mut sides = vec![[Vec::new(), Vec::new()]; steps.len()];
    for moment in moments {
        let at = moment.at_s - began_s - late_s;
        let percent = glide.percent_at(at);
        let nearest = (0..steps.len()).min_by(|a, b| {
            let away = |index: &usize| (f32::from(steps[*index]) - percent).abs();
            away(a).total_cmp(&away(b))
        });
        if let Some(index) = nearest {
            sides[index][usize::from(!glide.rising(at))].push(moment);
        }
    }
    sides
}

fn level(side: &[&SoundMoment]) -> Option<f32> {
    middle(side.iter().map(|moment| moment.level_db).collect())
}

fn disagreement(sides: &[[Vec<&SoundMoment>; 2]]) -> Option<f32> {
    let apart = sides
        .iter()
        .filter_map(|[up, down]| Some((level(up)? - level(down)?).abs()))
        .collect();
    middle(apart)
}

pub(crate) fn same_pitch(one: &Tone, other: &Tone) -> bool {
    (one.hz / other.hz - 1.0).abs() < SAME_PITCH
}

/// Pitches that both ways have at one speed, as prominent as on the way
/// where they stand out less.
fn common_tones(up: &[&SoundMoment], down: &[&SoundMoment]) -> Vec<Tone> {
    let strongest = |side: &[&SoundMoment], hz: f32| {
        side.iter()
            .flat_map(|moment| &moment.tones)
            .filter(|tone| (tone.hz / hz - 1.0).abs() < SAME_PITCH)
            .max_by(|a, b| a.prominence_db.total_cmp(&b.prominence_db))
            .copied()
    };
    let mut found: Vec<Tone> = Vec::new();
    for tone in up.iter().flat_map(|moment| &moment.tones) {
        if found.iter().any(|other| same_pitch(other, tone)) {
            continue;
        }
        if let (Some(rising), Some(falling)) = (strongest(up, tone.hz), strongest(down, tone.hz)) {
            found.push(Tone {
                hz: (rising.hz + falling.hz) / 2.0,
                prominence_db: rising.prominence_db.min(falling.prominence_db),
            });
        }
    }
    found.sort_by(|a, b| b.prominence_db.total_cmp(&a.prominence_db));
    found
}

fn common_spectrum(up: &[&SoundMoment], down: &[&SoundMoment]) -> Vec<i8> {
    let usual = |side: &[&SoundMoment], band: usize| {
        let mut levels: Vec<i8> = side
            .iter()
            .filter_map(|moment| moment.spectrum_db.get(band).copied())
            .collect();
        levels.sort_unstable();
        levels.get(levels.len() / 2).copied()
    };
    let bands = up.iter().chain(down).map(|moment| moment.spectrum_db.len());
    (0..bands.max().unwrap_or(0))
        .filter_map(|band| match (usual(up, band), usual(down, band)) {
            (Some(up), Some(down)) => Some(up.min(down)),
            (up, down) => up.or(down),
        })
        .collect()
}

/// What each speed of a glide sounded like. `began_s` is when it began, on
/// the clock of the moments.
pub fn cut(glide: &Glide, began_s: f32, moments: &[SoundMoment]) -> Cut {
    let tries = (MOST_LATE_S / LATE_STEP_S) as usize;
    let late_s = (0..=tries)
        .map(|index| index as f32 * LATE_STEP_S)
        .filter_map(|late| {
            let apart = disagreement(&sides(glide, began_s, late, moments))?;
            Some((late, apart + UNUSUAL_COSTS_DB * (late - USUAL_LATE_S).abs()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(USUAL_LATE_S, |(late, _)| late);
    let sides = sides(glide, began_s, late_s, moments);
    let mut apart = 0;
    let steps: Vec<GlideStep> = glide
        .steps()
        .into_iter()
        .zip(&sides)
        .filter_map(|(percent, [up, down])| {
            let (level_db, differ) = match (level(up), level(down)) {
                (Some(up), Some(down)) if (up - down).abs() <= AGREE_DB => {
                    let mean = (db_to_power(up) + db_to_power(down)) / 2.0;
                    (power_to_db(mean), 0.0)
                }
                // A noise that passed by only ever adds.
                (Some(up), Some(down)) => (up.min(down), (up - down).abs()),
                (Some(only), None) | (None, Some(only)) => (only, 0.0),
                (None, None) => return None,
            };
            apart += usize::from(differ > 0.0);
            Some(GlideStep {
                percent,
                level_db,
                ways_db: [level(up), level(down)].into_iter().flatten().collect(),
                tones: common_tones(up, down),
                spectrum_db: common_spectrum(up, down),
                unsure: differ > UNSURE_DB,
                differs: differ > 0.0,
            })
        })
        .collect();
    Cut {
        disturbed: steps.is_empty() || apart as f32 > MOST_DISAGREE * steps.len() as f32,
        steps,
    }
}

/// What a fan turned at `at_s`, between two reports that are close enough.
fn between(reports: &[(f32, f32)], at_s: f32) -> Option<f32> {
    let after = reports.partition_point(|(at, _)| *at < at_s);
    let (from, to) = (reports.get(after.checked_sub(1)?)?, reports.get(after)?);
    let gap = to.0 - from.0;
    (gap <= LONGEST_GAP_S && gap > 0.0).then(|| from.1 + (at_s - from.0) / gap * (to.1 - from.1))
}

/// Reports come this late at most, and the delay is looked for in these steps.
const REPORTS_LATE_S: f32 = 16.0;
const REPORTS_STEP_S: f32 = 0.5;
/// Ways that agree at fewer speeds than this say nothing about the delay.
const ENOUGH_PAIRS: usize = 3;

/// When a speed is reached on the way up and on the way down.
fn reached(glide: &Glide, percent: f32) -> (f32, f32) {
    let span = f32::from(glide.high) - f32::from(glide.low);
    let up = glide.way_s * (percent - f32::from(glide.low)) / span.max(1.0);
    (up, glide.seconds() - up)
}

/// How late the reports came: the delay with which both ways tell the same
/// speeds.
fn reports_late(glide: &Glide, reports: &[(f32, f32)]) -> f32 {
    let tries = (REPORTS_LATE_S / REPORTS_STEP_S) as usize;
    (0..=tries)
        .map(|index| index as f32 * REPORTS_STEP_S)
        .filter_map(|late| {
            let mut apart: Vec<f32> = glide
                .steps()
                .into_iter()
                .filter_map(|percent| {
                    let (up, down) = reached(glide, f32::from(percent));
                    let (up, down) = (between(reports, up + late)?, between(reports, down + late)?);
                    Some((up - down).abs())
                })
                .collect();
            if apart.len() < ENOUGH_PAIRS {
                return None;
            }
            apart.sort_by(f32::total_cmp);
            // Between delays that fit equally well, the shorter one.
            Some((late, apart[apart.len() / 2] + late))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(USUAL_LATE_S, |(late, _)| late)
}

/// The speed of one fan at each step, from the reports that came during the
/// glide. Steps with no report near them lie on the line between those that
/// have one.
pub fn turning(glide: &Glide, reports: &[(f32, f32)], rest_rpm: f32) -> Vec<f32> {
    let steps = glide.steps();
    let top = reports.iter().map(|(_, rpm)| *rpm).fold(rest_rpm, f32::max);
    let late = reports_late(glide, reports);
    let known: Vec<(f32, f32)> = steps
        .iter()
        .filter_map(|percent| {
            let percent = f32::from(*percent);
            if percent <= f32::from(glide.low) {
                return Some((percent, rest_rpm));
            }
            if percent >= f32::from(glide.high) {
                return Some((percent, top));
            }
            let (up, down) = reached(glide, percent);
            let rpm = match (between(reports, up + late), between(reports, down + late)) {
                (Some(up), Some(down)) => (up + down) / 2.0,
                (Some(only), None) | (None, Some(only)) => only,
                (None, None) => return None,
            };
            Some((percent, rpm))
        })
        .collect();
    steps
        .iter()
        .map(|percent| crate::sweep::interpolate(&known, f32::from(*percent)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLIDE: Glide = Glide {
        low: 11,
        high: 100,
        way_s: 30.0,
        top_s: 2.0,
    };

    /// A fan heard `late` seconds after its command, in a recording that
    /// began `lead` seconds before the glide.
    fn heard(late: f32, lead: f32, extra: impl Fn(f32, f32) -> f32) -> Vec<SoundMoment> {
        (0..140)
            .map(|index| {
                let at_s = 0.5 + index as f32 * 0.5;
                let percent = GLIDE.percent_at(at_s - lead - late);
                let fan = 1e-10 * f64::from(percent).powi(5) as f32 / 1e3;
                let blades = percent * 20.0 * 9.0 / 60.0;
                SoundMoment {
                    at_s,
                    level_db: power_to_db(2e-7 + fan + extra(at_s, percent)),
                    tones: vec![Tone {
                        hz: blades,
                        prominence_db: 12.0,
                    }],
                    spectrum_db: Vec::new(),
                }
            })
            .collect()
    }

    fn at(cut: &Cut, percent: u8) -> &GlideStep {
        cut.steps
            .iter()
            .find(|step| step.percent == percent)
            .unwrap()
    }

    #[test]
    fn a_glide_starts_and_ends_at_its_slowest() {
        assert_eq!(GLIDE.percent_at(-5.0), 11.0);
        assert_eq!(GLIDE.percent_at(31.0), 100.0);
        assert_eq!(GLIDE.percent_at(100.0), 11.0);
        assert!((GLIDE.percent_at(15.0) - GLIDE.percent_at(47.0)).abs() < 1e-3);
        let steps = GLIDE.steps();
        assert_eq!((steps[0], steps[1], *steps.last().unwrap()), (11, 15, 100));
        assert_eq!(Glide { low: 13, ..GLIDE }.steps()[1], 20);
    }

    #[test]
    fn the_delay_between_command_and_sound_is_worked_out() {
        let slow = cut(&GLIDE, 3.0, &heard(3.0, 3.0, |_, _| 0.0));
        let quick = cut(&GLIDE, 3.0, &heard(0.5, 3.0, |_, _| 0.0));
        assert!(!slow.disturbed && !quick.disturbed);
        for percent in [40, 60, 80] {
            let apart = at(&slow, percent).level_db - at(&quick, percent).level_db;
            assert!(apart.abs() < 0.7, "{percent}: {apart}");
        }
    }

    #[test]
    fn a_resonance_is_kept_and_a_passing_car_is_not() {
        let resonance = |_: f32, percent: f32| {
            if (53.0..58.0).contains(&percent) {
                2e-4
            } else {
                0.0
            }
        };
        let car = |at_s: f32, _: f32| {
            if (10.0..16.0).contains(&at_s) {
                2e-4
            } else {
                0.0
            }
        };
        let plain = cut(&GLIDE, 3.0, &heard(1.0, 3.0, |_, _| 0.0));
        let rings = cut(&GLIDE, 3.0, &heard(1.0, 3.0, resonance));
        assert!(at(&rings, 55).level_db - at(&plain, 55).level_db > 4.0);
        let passed = cut(&GLIDE, 3.0, &heard(1.0, 3.0, car));
        assert!(!passed.disturbed);
        for (heard, plain) in passed.steps.iter().zip(&plain.steps) {
            let more = heard.level_db - plain.level_db;
            assert!(more < 1.0, "{}%: {more}", heard.percent);
        }
        let party = |at_s: f32, _: f32| if at_s < 33.0 { 1e-4 } else { 0.0 };
        assert!(cut(&GLIDE, 3.0, &heard(1.0, 3.0, party)).disturbed);
    }

    #[test]
    fn tones_belong_to_the_speed_they_follow() {
        let heard = cut(&GLIDE, 3.0, &heard(1.0, 3.0, |_, _| 0.0));
        let tone = at(&heard, 60).tones[0];
        assert!((tone.hz / 180.0 - 1.0).abs() < 0.05, "{tone:?}");
    }

    #[test]
    fn late_and_missing_reports_still_give_each_step_its_speed() {
        for late in [2.0, 6.0, 12.0] {
            // And none at all for twelve seconds.
            let reports: Vec<(f32, f32)> = (0..80)
                .map(|second| second as f32)
                .filter(|at| !(24.0..36.0).contains(at))
                .map(|at| (at, 20.0 * GLIDE.percent_at(at - late)))
                .collect();
            let rpm = turning(&GLIDE, &reports, 220.0);
            for (percent, rpm) in GLIDE.steps().into_iter().zip(rpm) {
                let truth = 20.0 * f32::from(percent);
                assert!(
                    (rpm / truth - 1.0).abs() < 0.08,
                    "{late} s late, {percent}%: {rpm}"
                );
            }
        }
    }
}
