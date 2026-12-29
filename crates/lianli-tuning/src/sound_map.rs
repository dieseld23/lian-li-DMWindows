//! Works out, from what the Sound part heard, which part of the PC makes
//! which noise.

use crate::limits::{
    AMPLIFIED_DB, APART_PERCENT, RAMP_FROM_PERCENT, RAMP_LOUD_DB, RAMP_TO_PERCENT,
};
use crate::loudness::{db_to_power, power_to_db};
use crate::profile::{GroupRecord, RunRecord, SoundSample};
use crate::sound::{Part, RampTake, SoundRecord, Take};
use crate::spectrum::TONE_DB;
use crate::sweep::{interpolate, min_spin_percent, RawSweepStep};
use lianli_shared::tuning::{
    ClosePicture, CloseRow, GroupSound, PartSound, PartTone, PictureOf, PictureRow, PlayedSound,
    RampSound, SoundClash, SoundPicture, SoundPictures, SoundProfile, SoundStep, Tone, TuningPhase,
    PICTURE_FROM_HZ, PICTURE_TO_HZ,
};

/// How closely a pitch must keep to a part's speed to be that part's.
const SAME_ORDER: f32 = 0.015;
const SAME_PITCH: f32 = 0.015;
/// A pitch stands out this much further in a spectrum four times as fine.
const CLOSE_LIFTS_DB: f32 = 6.0;
/// Nobody notices less than this over the PC at its slowest.
const HEARD_DB: f32 = 1.0;
const QUIET_FANS_PERCENT: u8 = 35;
const PART_TONES: usize = 3;
const STEADY_TONES: usize = 5;
/// Under this many decibels over the slowest a step says nothing about how
/// a part's noise grows with its speed.
const GROWTH_FROM_DB: f32 = 0.5;

fn power(level_db: f32) -> f64 {
    10f64.powf(f64::from(level_db) / 10.0)
}

fn decibels(power: f64) -> f32 {
    (10.0 * power.max(1e-30).log10()) as f32
}

fn mean(rpm: &[u16]) -> f32 {
    if rpm.is_empty() {
        return 0.0;
    }
    rpm.iter().map(|rpm| f32::from(*rpm)).sum::<f32>() / rpm.len() as f32
}

impl Take {
    /// What it added to the PC at its slowest, never less than nothing.
    fn added_power(&self) -> f64 {
        (power(self.level_db) - power(self.reference_db)).max(0.0)
    }

    pub(crate) fn added_db(&self) -> f32 {
        (self.level_db - self.reference_db).max(0.0)
    }
}

impl SoundRecord {
    /// The usual level of the PC at its slowest.
    pub fn reference_db(&self) -> Option<f32> {
        let mut levels: Vec<f32> = self.references.iter().map(|take| take.level_db).collect();
        levels.sort_by(f32::total_cmp);
        levels.get(levels.len() / 2).copied()
    }

    fn slowest_rpm(&self, group: usize) -> Vec<u16> {
        self.references
            .first()
            .and_then(|take| take.rpm.get(group).cloned())
            .unwrap_or_default()
    }

    fn slowest_pump(&self) -> Option<u16> {
        self.references.iter().find_map(|take| take.pump_rpm)
    }

    /// Pitches the PC has at its slowest at least half of the times it was
    /// listened to. They come from the room or from what never changed speed.
    fn steady_tones(&self) -> Vec<Tone> {
        let mut found: Vec<(Tone, usize)> = Vec::new();
        for tone in self.references.iter().flat_map(|take| &take.tones) {
            let near = |known: &&mut (Tone, usize)| (known.0.hz / tone.hz - 1.0).abs() < SAME_PITCH;
            match found.iter_mut().find(near) {
                Some((known, count)) => {
                    known.prominence_db = known.prominence_db.max(tone.prominence_db);
                    *count += 1;
                }
                None => found.push((*tone, 1)),
            }
        }
        let mut steady: Vec<Tone> = found
            .into_iter()
            .filter(|(_, count)| 2 * count >= self.references.len())
            .map(|(tone, _)| tone)
            .collect();
        steady.sort_by(|a, b| b.prominence_db.total_cmp(&a.prominence_db));
        steady.truncate(STEADY_TONES);
        steady
    }

    /// The tones of a measurement that the PC at its slowest does not have.
    fn own_tones(&self, take: &Take) -> Vec<Tone> {
        let steady = self.steady_tones();
        take.tones
            .iter()
            .filter(|tone| {
                !steady
                    .iter()
                    .any(|known| (known.hz / tone.hz - 1.0).abs() < SAME_PITCH)
            })
            .copied()
            .collect()
    }

    fn of_group(&self, group: usize) -> Vec<(u8, &Take)> {
        let mut takes: Vec<(u8, &Take)> = self
            .takes
            .iter()
            .filter_map(|take| match take.part {
                Part::Group { group: of, percent } if of == group => Some((percent, take)),
                _ => None,
            })
            .collect();
        takes.sort_by_key(|(percent, _)| *percent);
        takes
    }

    fn of_pump(&self) -> Vec<(u8, &Take)> {
        let mut takes: Vec<(u8, &Take)> = self
            .takes
            .iter()
            .filter_map(|take| match take.part {
                Part::Pump { percent } => Some((percent, take)),
                _ => None,
            })
            .collect();
        takes.sort_by_key(|(percent, _)| *percent);
        takes
    }

    /// Whether the microphone hears fans turning slowly. One that does not
    /// cannot say that something else is silent.
    fn hears_quiet(&self) -> bool {
        self.takes.iter().any(|take| {
            matches!(take.part, Part::Group { percent, .. } if percent <= QUIET_FANS_PERCENT)
                && !take.unsure
                && !take.missed
                && take.added_db() >= HEARD_DB
        })
    }

    /// The fastest the pump runs unheard, with every slower speed as silent.
    pub fn pump_unheard_up_to(&self) -> Option<u8> {
        if !self.hears_quiet() {
            return None;
        }
        self.of_pump()
            .into_iter()
            .take_while(|(_, take)| !take.unsure && !take.missed && take.added_db() < HEARD_DB)
            .map(|(percent, _)| percent)
            .last()
    }

    /// The pump's speeds as they sounded, in the form the search for its
    /// whine reads.
    pub fn pump_samples(&self) -> Vec<SoundSample> {
        let sample = |percent: u8, take: &Take, level_db: f32| SoundSample {
            at_s: take.at_s,
            phase: TuningPhase::Pump,
            step: 0,
            speeds: Vec::new(),
            pump_percent: Some(percent),
            loaded: false,
            level_db,
            usable: !take.unsure && !take.missed,
            bands_db: Vec::new(),
            tones: self.own_tones(take),
        };
        let takes = self.of_pump();
        let Some(reference) = self.references.first().filter(|_| !takes.is_empty()) else {
            return Vec::new();
        };
        std::iter::once(sample(0, reference, 0.0))
            .chain(
                takes
                    .into_iter()
                    .map(|(percent, take)| sample(percent, take, take.added_db())),
            )
            .collect()
    }
}

/// The pitches that keep one ratio to the speed of the part that made them.
fn following(takes: &[(f32, Vec<Tone>)]) -> Vec<PartTone> {
    let mut takes: Vec<&(f32, Vec<Tone>)> = takes.iter().filter(|(rpm, _)| *rpm > 0.0).collect();
    takes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let per_turn = |hz: f32, rpm: f32| hz * 60.0 / rpm;
    let mut found: Vec<PartTone> = Vec::new();
    for (index, (rpm, tones)) in takes.iter().enumerate() {
        for tone in tones {
            let order = per_turn(tone.hz, *rpm);
            let same = |other: f32| (other / order - 1.0).abs() < SAME_ORDER;
            if order < 0.9 || found.iter().any(|known| same(known.per_turn)) {
                continue;
            }
            let again: Vec<f32> = takes[index + 1..]
                .iter()
                .filter_map(|(rpm, tones)| {
                    tones
                        .iter()
                        .filter(|tone| same(per_turn(tone.hz, *rpm)))
                        .map(|tone| tone.prominence_db)
                        .reduce(f32::max)
                })
                .collect();
            if let Some(loudest) = again.into_iter().reduce(f32::max) {
                found.push(PartTone {
                    hz: tone.hz,
                    per_turn: order,
                    prominence_db: tone.prominence_db.max(loudest),
                });
            }
        }
    }
    found.sort_by(|a, b| b.prominence_db.total_cmp(&a.prominence_db));
    found.truncate(PART_TONES);
    found
}

fn part_sound(record: &SoundRecord, takes: &[(u8, f32, &Take)]) -> PartSound {
    let heard: Vec<(f32, Vec<Tone>)> = takes
        .iter()
        .map(|(_, rpm, take)| (*rpm, record.own_tones(take)))
        .collect();
    PartSound {
        steps: takes
            .iter()
            .map(|(percent, rpm, take)| SoundStep {
                percent: *percent,
                rpm: rpm.round() as u16,
                added_db: take.added_db(),
                unsure: take.unsure || take.missed,
            })
            .collect(),
        tones: following(&heard),
        unheard: false,
    }
}

/// What a part adds at its slowest, from how the noise it adds above that
/// grows with its speed. `None` when too little of it was heard.
fn at_its_slowest(slowest_rpm: f32, takes: &[(f32, f64, f32)]) -> Option<f64> {
    let heard: Vec<(f64, f64)> = takes
        .iter()
        .filter(|(_, _, added_db)| *added_db >= GROWTH_FROM_DB)
        .map(|(rpm, added, _)| (f64::from(*rpm / slowest_rpm.max(1.0)), *added))
        .collect();
    if heard.len() < 3 || slowest_rpm <= 0.0 {
        return None;
    }
    // Weighed by share, so that the loudest step does not decide alone.
    let fit = |exponent: f64| {
        let shares: Vec<f64> = heard
            .iter()
            .map(|(ratio, added)| (ratio.powf(exponent) - 1.0) / added)
            .collect();
        let factor =
            shares.iter().sum::<f64>() / shares.iter().map(|share| share * share).sum::<f64>();
        let miss: f64 = shares
            .iter()
            .map(|share| (1.0 - factor * share).powi(2))
            .sum();
        (miss, factor)
    };
    (6..=14)
        .map(|half| fit(f64::from(half) / 2.0))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, factor)| factor)
}

/// Full speed held still says more about a fan than a moment of it on its
/// way through all speeds.
fn hold_to_close_look(record: &SoundRecord, group: usize, fan: usize, sound: &mut PartSound) {
    let held = record.held.iter().find_map(|take| match take.part {
        Part::Fan {
            group: of,
            fan: who,
            percent,
        } if (of, who) == (group, fan) && take.reached => {
            let rpm = *take.rpm.get(group)?.get(fan)?;
            Some((percent, rpm, take))
        }
        _ => None,
    });
    let Some((percent, rpm, take)) = held.filter(|(_, rpm, _)| *rpm > 0) else {
        return;
    };
    let added_db = (take.level_db - take.reference_db).max(0.0);
    sound.steps.retain(|step| step.percent != percent);
    sound.steps.push(SoundStep {
        percent,
        rpm,
        added_db,
        unsure: take.unsure,
    });
    sound.steps.sort_by_key(|step| step.percent);
    let quiet = record.held.iter().find(|take| take.part == Part::Reference);
    let always = quiet.map_or(&[][..], |take| &take.tones);
    sound.tones = take
        .tones
        .iter()
        .filter(|tone| {
            !always
                .iter()
                .any(|other| (tone.hz / other.hz - 1.0).abs() < SAME_PITCH)
        })
        .map(|tone| PartTone {
            hz: tone.hz,
            per_turn: tone.hz * 60.0 / f32::from(rpm),
            prominence_db: tone.prominence_db - CLOSE_LIFTS_DB,
        })
        .filter(|tone| tone.prominence_db >= TONE_DB)
        .take(PART_TONES)
        .collect();
}

pub fn sound_profile(record: &SoundRecord) -> SoundProfile {
    let groups = (0..record.groups.len()).map(|group| {
        let known = &record.groups[group];
        let whole: Vec<(u8, f32, &Take)> = record
            .of_group(group)
            .into_iter()
            .map(|(percent, take)| {
                (
                    percent,
                    take.rpm.get(group).map_or(0.0, |rpm| mean(rpm)),
                    take,
                )
            })
            .collect();
        let alone = |wanted: usize| {
            let mut takes: Vec<(u8, f32, &Take)> = record
                .takes
                .iter()
                .filter_map(|take| match take.part {
                    Part::Fan {
                        group: of,
                        fan,
                        percent,
                    } if of == group && fan == wanted => {
                        let rpm = take.rpm.get(group)?.get(fan)?;
                        Some((percent, f32::from(*rpm), take))
                    }
                    _ => None,
                })
                .collect();
            takes.sort_by_key(|(percent, _, _)| *percent);
            let mut sound = part_sound(record, &takes);
            hold_to_close_look(record, group, wanted, &mut sound);
            let mut fast = sound.steps.iter().rev();
            sound.unheard = fast.find(|step| step.percent == 100).is_none()
                || takes.iter().all(|(_, _, take)| take.missed)
                    && sound.steps.iter().all(|step| step.unsure);
            sound
        };
        GroupSound {
            device_id: known.device_id.clone(),
            whole: part_sound(record, &whole),
            fans: if known.separate {
                (0..usize::from(known.fan_count)).map(alone).collect()
            } else {
                Vec::new()
            },
        }
    });
    let pump: Vec<(u8, f32, &Take)> = record
        .of_pump()
        .into_iter()
        .filter_map(|(percent, take)| Some((percent, f32::from(take.pump_rpm?), take)))
        .collect();
    let card: Vec<(u8, f32, &Take)> = record
        .takes
        .iter()
        .filter_map(|take| match take.part {
            Part::Card { percent } => Some((percent, f32::from(take.pump_rpm?), take)),
            _ => None,
        })
        .collect();
    let card_heard = card.len();
    SoundProfile {
        created_unix: record.ended(),
        groups: groups.collect(),
        pump: (!pump.is_empty()).then(|| part_sound(record, &pump)),
        card: (!card.is_empty()).then(|| part_sound(record, &card)),
        clashes: clashes(record),
        played: played(record),
        slowest_dbfs: record.reference_db(),
        card_skipped: record.card_skipped && card_heard == 0,
        ramps: record
            .ramps
            .iter()
            .filter_map(|ramp| ramp_sound(record, ramp))
            .collect(),
        room_below_db: room_below_db(record),
        steady_tones: record.steady_tones(),
        microphone: record.microphone,
    }
}

/// What a part adds at a speed, from the speeds it was heard at.
struct Added(Vec<(f32, f32)>);

impl Added {
    fn of<'a>(takes: impl Iterator<Item = (u8, &'a Take)>) -> Self {
        let mut known: Vec<(f32, f32)> = takes
            .filter(|(_, take)| !take.unsure && !take.missed)
            .map(|(percent, take)| (f32::from(percent), take.added_power() as f32))
            .collect();
        known.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self(known)
    }

    /// `from` is the part's slowest speed, where it adds nothing.
    fn at(&self, percent: u8, from: u8) -> Option<f32> {
        if percent <= from {
            return Some(0.0);
        }
        let mut line = vec![(f32::from(from), 0.0)];
        line.extend(self.0.iter().filter(|(known, _)| *known > f32::from(from)));
        (line.len() > 1).then(|| interpolate(&line, f32::from(percent)))
    }
}

/// Each part's own noise, for telling what several of them add up to.
struct Parts<'a> {
    record: &'a SoundRecord,
    groups: Vec<Added>,
    pump: Added,
}

impl<'a> Parts<'a> {
    fn new(record: &'a SoundRecord) -> Self {
        Self {
            record,
            groups: (0..record.groups.len())
                .map(|group| Added::of(record.of_group(group).into_iter()))
                .collect(),
            pump: Added::of(record.of_pump().into_iter()),
        }
    }

    fn group(&self, group: usize, percent: u8) -> Option<f32> {
        let least = self.record.groups[group].min_percent;
        self.groups[group].at(percent, least)
    }

    fn slowest(&self) -> u8 {
        let groups = self.record.groups.iter();
        groups.map(|group| group.min_percent).min().unwrap_or(0)
    }

    /// The pump's percent while the fans are at `percent` on their way
    /// from their slowest to full.
    fn pump_beside(&self, percent: u8) -> u8 {
        let least = self.slowest();
        let share = f32::from(percent.saturating_sub(least)) / f32::from(100 - least.min(99));
        (100.0 * share).round() as u8
    }
}

/// Decibels by which a sound beats what it was expected to be, both given as
/// what they add to the PC at its slowest.
fn beats(take: &Take, expected: f32) -> f32 {
    let slowest = power(take.reference_db);
    decibels(slowest + take.added_power()) - decibels(slowest + f64::from(expected))
}

/// Stretches of at least two steps in a row that beat what their parts add
/// up to.
fn clash(steps: &[(u8, f32)], device_ids: Vec<String>, pump: bool) -> Vec<SoundClash> {
    steps
        .chunk_by(|a, b| (a.1 >= AMPLIFIED_DB) == (b.1 >= AMPLIFIED_DB))
        .filter(|stretch| stretch.len() >= 2 && stretch[0].1 >= AMPLIFIED_DB)
        .map(|stretch| SoundClash {
            device_ids: device_ids.clone(),
            pump,
            low_percent: stretch[0].0,
            high_percent: stretch[stretch.len() - 1].0,
            louder_db: stretch.iter().map(|step| step.1).fold(0.0, f32::max),
            kept_apart: false,
            apart_db: None,
        })
        .collect()
}

/// The pairs of groups that amplify each other, the louder one at full speed first.
pub(crate) fn amplified_pairs(record: &SoundRecord) -> Vec<(usize, usize)> {
    let place = |id: &String| {
        let mut groups = record.groups.iter();
        groups.position(|group| group.device_id == *id)
    };
    let loudest = |group: usize| {
        let takes = record.of_group(group).into_iter();
        takes.map(|(_, take)| take.added_db()).fold(0.0, f32::max)
    };
    let mut pairs: Vec<(usize, usize)> = clashes(record)
        .iter()
        .filter(|clash| !clash.pump)
        .filter_map(|clash| {
            let [first, second] = &clash.device_ids[..] else {
                return None;
            };
            let (first, second) = (place(first)?, place(second)?);
            Some(if loudest(first) > loudest(second) {
                (first, second)
            } else {
                (second, first)
            })
        })
        .collect();
    pairs.dedup();
    pairs
}

fn clashes(record: &SoundRecord) -> Vec<SoundClash> {
    let parts = Parts::new(record);
    let count = record.groups.len();
    let id = |group: usize| record.groups[group].device_id.clone();
    let sure = || {
        record
            .takes
            .iter()
            .filter(|take| !take.unsure && !take.missed)
    };
    let sorted = |mut steps: Vec<(u8, f32)>| {
        steps.sort_by_key(|(percent, _)| *percent);
        steps
    };
    let mut found = Vec::new();
    for first in 0..count {
        for second in first + 1..count {
            let steps = sure()
                .filter_map(|take| {
                    let percent = match take.part {
                        Part::Pair {
                            first: a,
                            second: b,
                            percent,
                        } if (a, b) == (first, second) => percent,
                        // Two groups together are every fan there is.
                        Part::Everything { percent } if count == 2 => percent,
                        _ => return None,
                    };
                    let expected = parts.group(first, percent)? + parts.group(second, percent)?;
                    Some((percent, beats(take, expected)))
                })
                .collect();
            let mut clashes = clash(&sorted(steps), vec![id(first), id(second)], false);
            for clash in &mut clashes {
                let band = clash.low_percent..=clash.high_percent;
                clash.apart_db = sure()
                    .filter_map(|take| {
                        let Part::Apart {
                            slower,
                            faster,
                            percent,
                        } = take.part
                        else {
                            return None;
                        };
                        let same = [(first, second), (second, first)].contains(&(slower, faster));
                        let ahead = (percent + APART_PERCENT).min(100);
                        let within = band.contains(&percent) && band.contains(&ahead);
                        let expected =
                            parts.group(slower, percent)? + parts.group(faster, ahead)?;
                        (same && within).then(|| beats(take, expected))
                    })
                    .reduce(f32::max);
            }
            found.extend(clashes);
        }
    }
    let every_fan = Added::of(sure().filter_map(|take| match take.part {
        Part::Everything { percent } => Some((percent, take)),
        _ => None,
    }));
    let steps = sure()
        .filter_map(|take| {
            let Part::FansAndPump { percent } = take.part else {
                return None;
            };
            let pump = parts.pump.at(parts.pump_beside(percent), 0)?;
            let expected = every_fan.at(percent, parts.slowest())? + pump;
            Some((percent, beats(take, expected)))
        })
        .collect();
    found.extend(clash(&sorted(steps), (0..count).map(id).collect(), true));
    found
}

fn played(record: &SoundRecord) -> Vec<PlayedSound> {
    let parts = Parts::new(record);
    record
        .played
        .iter()
        .map(|played| {
            let fans = played.playback.fans.iter().enumerate();
            let fans: f32 = fans
                .take(record.groups.len())
                .filter_map(|(group, percent)| parts.group(group, *percent))
                .sum();
            let pump = played
                .playback
                .pump
                .and_then(|percent| parts.pump.at(percent, 0));
            let slowest = power(played.reference_db);
            let expected = slowest + f64::from(fans + pump.unwrap_or(0.0));
            PlayedSound {
                mode: played.playback.mode,
                cpu_c: played.playback.cpu_c,
                added_db: (played.level_db - played.reference_db).max(0.0),
                expected_db: decibels(expected / slowest),
                unsure: played.unsure,
            }
        })
        .collect()
}

/// What a part is called in a picture, its speed setting, and what it
/// turned at. `None` where there is nothing to draw of it.
fn drawn(
    record: &SoundRecord,
    part: Part,
    rpm: &[Vec<u16>],
    pump_rpm: Option<u16>,
) -> Option<(PictureOf, u8, u16)> {
    let id = |group: usize| {
        let known = record.groups.get(group)?;
        Some(known.device_id.clone())
    };
    let of = |group: usize| rpm.get(group).map_or(0.0, |rpm| mean(rpm));
    let all = rpm.concat();
    let pump = f32::from(pump_rpm.unwrap_or(0));
    let (part, percent, rpm) = match part {
        Part::Everything { percent } => (PictureOf::Everything, percent, mean(&all)),
        Part::FansAndPump { percent } => (PictureOf::FansAndPump, percent, mean(&all)),
        Part::Group { group, percent } => {
            let device_id = id(group)?;
            (PictureOf::Group { device_id }, percent, of(group))
        }
        Part::Fan {
            group,
            fan,
            percent,
        } => {
            let device_id = id(group)?;
            let rpm = rpm.get(group).and_then(|rpm| rpm.get(fan));
            let rpm = f32::from(rpm.copied().unwrap_or(0));
            (PictureOf::Fan { device_id, fan }, percent, rpm)
        }
        Part::Pump { percent } => (PictureOf::Pump, percent, pump),
        Part::Card { percent } => (PictureOf::Card, percent, pump),
        Part::Reference | Part::Pair { .. } | Part::Apart { .. } => return None,
    };
    Some((part, percent, rpm.round() as u16))
}

const BLADES: std::ops::RangeInclusive<u8> = 3..=15;
/// A pitch this close to where the blades would be is theirs.
const BLADE_PITCH: f32 = 0.015;

/// How often per turn a pitch comes at most of the speeds. Of several, the
/// one that stands out most.
fn blades(held: &[(f32, &[Tone])]) -> Option<u8> {
    if held.len() < 3 {
        return None;
    }
    let prominence = |blades: u8| {
        let found: Vec<f32> = held
            .iter()
            .filter_map(|(rpm, tones)| {
                let hz = rpm / 60.0 * f32::from(blades);
                let near = |tone: &&Tone| (tone.hz / hz - 1.0).abs() < BLADE_PITCH;
                tones
                    .iter()
                    .filter(near)
                    .map(|tone| tone.prominence_db)
                    .reduce(f32::max)
            })
            .collect();
        (3 * found.len() >= 2 * held.len()).then(|| found.iter().sum::<f32>())
    };
    BLADES
        .filter_map(|blades| Some((blades, prominence(blades)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(blades, _)| blades)
}

/// The speeds a part reached, each with the pitches that stood out.
type Reached<'a> = Vec<(f32, &'a [Tone])>;

fn close_pictures(record: &SoundRecord) -> Vec<ClosePicture> {
    let mut found: Vec<(ClosePicture, Reached)> = Vec::new();
    for take in record.held.iter().filter(|take| !take.close_db.is_empty()) {
        let Some((of, percent, rpm)) = drawn(record, take.part, &take.rpm, take.pump_rpm) else {
            continue;
        };
        let row = CloseRow {
            percent,
            rpm,
            level_db: take.level_db,
            close_db: take.close_db.clone(),
            recording: take.recording.clone(),
        };
        let at = found.iter().position(|(picture, _)| picture.of == of);
        let at = at.unwrap_or_else(|| {
            let picture = ClosePicture {
                of,
                blades: None,
                rows: Vec::new(),
            };
            found.push((picture, Vec::new()));
            found.len() - 1
        });
        found[at].0.rows.push(row);
        if take.reached {
            found[at].1.push((f32::from(rpm), &take.tones));
        }
    }
    // Fans are alike within a group, and one speed of a single fan does not
    // tell.
    let mut pictures: Vec<ClosePicture> = Vec::new();
    for (mut picture, held) in found {
        picture.rows.sort_by_key(|row| row.percent);
        picture.blades = match &picture.of {
            PictureOf::Everything | PictureOf::FansAndPump => None,
            PictureOf::Fan { device_id, .. } => {
                let group = PictureOf::Group {
                    device_id: device_id.clone(),
                };
                let known = pictures.iter().find(|known| known.of == group);
                known.and_then(|known| known.blades)
            }
            _ => blades(&held),
        };
        pictures.push(picture);
    }
    pictures
}

/// What each part sounded like, for drawing. Empty for a record from before
/// that was kept.
pub fn pictures(record: &SoundRecord) -> SoundPictures {
    let mut pictures: Vec<SoundPicture> = Vec::new();
    for take in record
        .takes
        .iter()
        .filter(|take| !take.spectrum_db.is_empty())
    {
        let found = drawn(record, take.part, &take.rpm, take.pump_rpm);
        let Some((part, percent, rpm)) = found.filter(|_| !take.missed) else {
            continue;
        };
        let row = PictureRow {
            percent,
            rpm,
            level_db: take.level_db,
            spectrum_db: take.spectrum_db.clone(),
        };
        match pictures.iter_mut().find(|picture| picture.of == part) {
            Some(picture) => picture.rows.push(row),
            None => pictures.push(SoundPicture {
                of: part,
                rows: vec![row],
            }),
        }
    }
    for picture in &mut pictures {
        picture.rows.sort_by_key(|row| row.percent);
    }
    let quiet = record.held.iter().find(|take| take.part == Part::Reference);
    SoundPictures {
        from_hz: PICTURE_FROM_HZ,
        to_hz: PICTURE_TO_HZ,
        pictures,
        close: close_pictures(record),
        close_quiet_db: quiet.map(|take| take.close_db.clone()).unwrap_or_default(),
        quiet_recording: quiet.and_then(|take| take.recording.clone()),
    }
}

fn ramp_sound(record: &SoundRecord, ramp: &RampTake) -> Option<RampSound> {
    let group = record.groups.get(ramp.group)?;
    let way = RAMP_TO_PERCENT.saturating_sub(group.min_percent.max(RAMP_FROM_PERCENT));
    Some(RampSound {
        device_id: group.device_id.clone(),
        percent_per_second: (ramp.seconds > 0).then(|| f32::from(way) / f32::from(ramp.seconds)),
        louder_db: ramp.louder_db,
        rpm_over: ramp.rpm_over,
    })
}

/// The fastest a group may speed up without getting louder on the way than
/// in the end. `None` when it may jump, or when even the slowest was loud.
pub fn quiet_ramp(sound: &SoundProfile, device_id: &str) -> Option<f32> {
    let theirs = || {
        sound
            .ramps
            .iter()
            .filter(|ramp| ramp.device_id == device_id)
    };
    let jump_is_loud =
        theirs().any(|ramp| ramp.percent_per_second.is_none() && ramp.louder_db >= RAMP_LOUD_DB);
    theirs()
        .filter(|ramp| jump_is_loud && ramp.louder_db < RAMP_LOUD_DB)
        .filter_map(|ramp| ramp.percent_per_second)
        .reduce(f32::max)
}

fn room_below_db(record: &SoundRecord) -> Option<f32> {
    let slowest = power(record.reference_db()?);
    let mut own = 0.0;
    for group in 0..record.groups.len() {
        let takes: Vec<(f32, f64, f32)> = record
            .of_group(group)
            .into_iter()
            .filter(|(_, take)| !take.unsure && !take.missed)
            .map(|(_, take)| {
                let rpm = take.rpm.get(group).map_or(0.0, |rpm| mean(rpm));
                (rpm, take.added_power(), take.added_db())
            })
            .collect();
        own += at_its_slowest(mean(&record.slowest_rpm(group)), &takes)?;
    }
    if let Some(rest) = record.slowest_pump() {
        let takes: Vec<(f32, f64, f32)> = record
            .of_pump()
            .into_iter()
            .filter(|(_, take)| !take.unsure && !take.missed)
            .filter_map(|(_, take)| {
                Some((
                    f32::from(take.pump_rpm?),
                    take.added_power(),
                    take.added_db(),
                ))
            })
            .collect();
        // A pump nobody hears at any speed is not heard at its slowest.
        own += at_its_slowest(f32::from(rest), &takes).unwrap_or(0.0);
    }
    // More than all of it cannot be the PC's: the noise grew in a way the
    // fit does not know, so nothing is said.
    (own < slowest).then(|| decibels((slowest - own) / slowest))
}

/// Puts the loudness and the fan speeds the Sound part measured in the place
/// of those the Fans and CPU part recorded.
pub fn merge_sound(record: &mut RunRecord, sound: &SoundRecord) {
    let same = record.groups.len() == sound.groups.len()
        && record
            .groups
            .iter()
            .zip(&sound.groups)
            .all(|(ours, theirs)| {
                ours.device_id == theirs.device_id && ours.fan_count == theirs.fan_count
            });
    let Some(floor_db) = sound.reference_db().filter(|_| same) else {
        return;
    };
    let newer = sound.created_unix >= record.created_unix;
    record.floor_db = Some(floor_db);
    record.mic_rejected = None;
    for (index, group) in record.groups.iter_mut().enumerate() {
        merge_group(group, sound, index, floor_db, newer);
    }
}

/// Whether two readings of a group's speed are of the same speed.
fn alike(a: &[u16], b: &[u16]) -> bool {
    const READ_IN_PASSING: f32 = 0.12;
    let (a, b) = (mean(a), mean(b));
    (a - b).abs() <= READ_IN_PASSING * a.max(b)
}

fn merge_group(
    group: &mut GroupRecord,
    sound: &SoundRecord,
    index: usize,
    floor_db: f32,
    sound_is_newer: bool,
) {
    let least = sound.groups[index].min_percent;
    // Fans that stall sooner than they used to must not be taken back to the
    // slower speed an older Sound part still saw them turn at.
    let allowed = if group.sweep.is_empty() {
        0
    } else {
        min_spin_percent(&group.sweep)
    };
    let known = |percent: u8| {
        group
            .sweep
            .iter()
            .find(|step| step.pwm_percent == percent)
            .map(|step| step.rpm.clone())
    };
    let strongest = |take: &Take| {
        sound
            .own_tones(take)
            .iter()
            .map(|tone| tone.prominence_db)
            .fold(TONE_DB, f32::max)
    };
    let at_rest = sound.references.first().map_or(TONE_DB, strongest);
    let slowest = (least, sound.slowest_rpm(index), Some(floor_db), at_rest);
    let heard = sound.of_group(index).into_iter().map(|(percent, take)| {
        let level = power_to_db(
            db_to_power(floor_db)
                + (db_to_power(take.level_db) - db_to_power(take.reference_db)).max(0.0),
        );
        // Fans that did not get to a speed say nothing about it.
        if take.missed {
            return (percent, known(percent).unwrap_or_default(), None, TONE_DB);
        }
        let seen = take.rpm.get(index).cloned().unwrap_or_default();
        // Speeds that were waited for are truer than those read in passing,
        // unless they are plainly a report that came too late.
        let rpm = match known(percent) {
            Some(rpm) if !sound_is_newer || alike(&rpm, &seen) => rpm,
            _ => seen,
        };
        (
            percent,
            rpm,
            (!take.unsure).then_some(level),
            strongest(take),
        )
    });
    let mut steps: Vec<(u8, Vec<u16>, Option<f32>, f32)> =
        std::iter::once(slowest).chain(heard).collect();
    // Speeds this part did not visit keep what the other part saw of them.
    for step in &group.sweep {
        if !steps
            .iter()
            .any(|(percent, ..)| *percent == step.pwm_percent)
        {
            steps.push((step.pwm_percent, step.rpm.clone(), None, TONE_DB));
        }
    }
    steps.retain(|(percent, rpm, ..)| !rpm.is_empty() && *percent >= allowed);
    steps.sort_by_key(|(percent, ..)| *percent);
    // A tone at one speed beside speeds nobody listened to is not known to be
    // that speed's own.
    let listened: Vec<(u8, f32)> = steps
        .iter()
        .filter(|(_, _, level, _)| level.is_some())
        .map(|(percent, _, _, tone)| (*percent, *tone))
        .collect();
    for (percent, _, level, tone) in &mut steps {
        let nearest = listened
            .iter()
            .min_by_key(|(known, _)| known.abs_diff(*percent));
        if let Some((_, known)) = nearest.filter(|_| level.is_none()) {
            *tone = *known;
        }
    }
    group.levels_db = steps.iter().map(|(_, _, level, _)| *level).collect();
    group.tones_db = steps.iter().map(|(.., tone)| *tone).collect();
    group.sweep = steps
        .into_iter()
        .map(|(pwm_percent, rpm, ..)| RawSweepStep { pwm_percent, rpm })
        .collect();
}

#[cfg(test)]
mod tests;
