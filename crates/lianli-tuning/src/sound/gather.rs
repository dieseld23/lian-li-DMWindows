//! Puts together what several tries at one piece heard. A noise from outside
//! only ever adds, and seldom at the same speed twice, so the lowest levels
//! that agree are the PC's own.

use super::{PlayedTake, Take};
use crate::glide::{same_pitch, AGREE_DB, MOST_DISAGREE, UNSURE_DB};
use crate::loudness::{db_to_power, power_to_db};

/// This far over the quiet PC, a change of the room no longer matters.
const WELL_ABOVE_DB: f32 = 10.0;

/// One try, with the levels of the quiet PC before and after it.
#[derive(Debug, Clone)]
pub(super) struct Try {
    pub takes: Vec<Take>,
    /// Per take, every level heard of it.
    pub heard: Vec<Vec<f32>>,
    pub played: Vec<PlayedTake>,
    pub quiet_db: [Option<f32>; 2],
}

impl Try {
    fn quiet(&self) -> Option<f32> {
        let known: Vec<f32> = self.quiet_db.iter().flatten().copied().collect();
        (!known.is_empty()).then(|| mean_db(&known))
    }
}

pub(super) struct Gathered {
    pub takes: Vec<Take>,
    pub played: Vec<PlayedTake>,
    /// Enough of it was heard twice alike.
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Level {
    db: f32,
    /// Nothing else agreed with it.
    alone: bool,
    unsure: bool,
}

fn mean_db(levels: &[f32]) -> f32 {
    let sum: f32 = levels.iter().map(|level| db_to_power(*level)).sum();
    power_to_db(sum / levels.len() as f32)
}

/// The lowest level that was heard twice. `quiet_db` is what the PC is never
/// quieter than: levels that hardly pass it differ by what the room does.
fn agreed(levels: &[f32], quiet_db: Option<f32>) -> Option<Level> {
    let mut levels = levels.to_vec();
    levels.sort_by(f32::total_cmp);
    let (lowest, highest) = (*levels.first()?, *levels.last()?);
    let together = |db| Level {
        db,
        alone: false,
        unsure: false,
    };
    if levels.len() == 1 || quiet_db.is_some_and(|quiet| highest <= quiet + UNSURE_DB) {
        return Some(together(mean_db(&levels)));
    }
    let pair = levels
        .windows(2)
        .position(|pair| pair[1] - pair[0] <= AGREE_DB);
    if let Some(from) = pair {
        let alike: Vec<f32> = levels[from..]
            .iter()
            .copied()
            .take_while(|level| level - levels[from] <= AGREE_DB)
            .collect();
        return Some(together(mean_db(&alike)));
    }
    Some(Level {
        db: lowest,
        alone: true,
        unsure: levels[1] - lowest > UNSURE_DB,
    })
}

/// Reads the last try by itself where that is enough, since the room may
/// have changed for good, and all of them together where it is not.
pub(super) fn gather(tries: &[Try]) -> Gathered {
    let last = together(&tries[tries.len().saturating_sub(1)..]);
    if last.settled || tries.len() < 2 {
        return last;
    }
    together(tries)
}

fn together(tries: &[Try]) -> Gathered {
    // A try begins with the look at the PC that ended the one before it.
    let first = tries.first().and_then(|first| first.quiet_db[0]);
    let looks: Vec<f32> = first
        .into_iter()
        .chain(tries.iter().filter_map(|one| one.quiet_db[1]))
        .collect();
    let quiet = agreed(&looks, None);
    let shifted = looks.len() < 2 || quiet.is_none_or(|quiet| quiet.alone);
    let quiet_db = quiet.map(|quiet| quiet.db);
    let near = |one: &&Try| {
        let (Some(own), Some(quiet)) = (one.quiet(), quiet_db) else {
            return false;
        };
        (own - quiet).abs() <= UNSURE_DB
    };
    let mut kept: Vec<&Try> = tries.iter().filter(near).collect();
    if kept.is_empty() {
        kept = tries.iter().collect();
    }

    let Some(newest) = kept.last() else {
        return Gathered {
            takes: Vec::new(),
            played: Vec::new(),
            settled: false,
        };
    };
    let mut alone = 0;
    let mut takes = Vec::new();
    for wanted in &newest.takes {
        let same: Vec<(&Take, &Vec<f32>)> = kept
            .iter()
            .flat_map(|one| one.takes.iter().zip(&one.heard))
            .filter(|(take, _)| take.part == wanted.part)
            .collect();
        let levels: Vec<f32> = same
            .iter()
            .flat_map(|(_, heard)| (*heard).clone())
            .collect();
        let Some(level) = agreed(&levels, quiet_db) else {
            continue;
        };
        alone += usize::from(level.alone);
        let away = |take: &Take| (take.level_db - level.db).abs();
        let best = same.iter().map(|(take, _)| *take).min_by(|a, b| {
            let order = a.missed.cmp(&b.missed);
            order.then(away(a).total_cmp(&away(b)))
        });
        let Some(best) = best else { continue };
        let mut take = best.clone();
        take.level_db = level.db;
        take.reference_db = quiet_db.unwrap_or(take.reference_db);
        let moved = shifted && level.db < take.reference_db + WELL_ABOVE_DB;
        take.unsure = level.unsure || moved;
        if same.len() > 1 {
            let others = || same.iter().map(|(take, _)| *take);
            take.tones.retain(|tone| {
                let has = |take: &Take| take.tones.iter().any(|other| same_pitch(other, tone));
                others().filter(|take| has(take)).count() > 1
            });
            for (band, level) in take.spectrum_db.iter_mut().enumerate() {
                let quietest = others().filter_map(|take| take.spectrum_db.get(band)).min();
                *level = quietest.copied().unwrap_or(*level);
            }
        }
        takes.push((take, level.alone));
    }
    let mut settled = !shifted && alone as f32 <= MOST_DISAGREE * takes.len() as f32;

    let played = newest.played.iter().map(|wanted| {
        // A steady listen says the same twice.
        let levels: Vec<f32> = kept
            .iter()
            .flat_map(|one| &one.played)
            .filter(|played| played.playback == wanted.playback)
            .flat_map(|played| vec![played.level_db; if played.unsure { 1 } else { 2 }])
            .collect();
        let level = agreed(&levels, quiet_db);
        let unsure = levels.len() < 2 || level.is_none_or(|level| level.alone);
        settled &= !unsure;
        PlayedTake {
            level_db: level.map_or(wanted.level_db, |level| level.db),
            reference_db: quiet_db.unwrap_or(wanted.reference_db),
            unsure: unsure || shifted,
            ..wanted.clone()
        }
    });
    let played: Vec<PlayedTake> = played.collect();
    Gathered {
        settled: settled || (newest.takes.is_empty() && newest.played.is_empty()),
        takes: takes
            .into_iter()
            .map(|(mut take, alone)| {
                take.unsure |= alone && !settled;
                take
            })
            .collect(),
        played,
    }
}

#[cfg(test)]
mod tests {
    use super::super::Part;
    use super::*;
    use lianli_shared::tuning::Tone;

    const QUIET: f32 = -66.0;

    /// What a fan group sounds like at 20, 40, 60, 80 and 100 percent.
    const TRUE_DB: [f32; 5] = [-65.8, -64.5, -58.0, -52.0, -47.0];

    fn heard(ways: [[f32; 5]; 2], quiet_db: [f32; 2]) -> Try {
        let heard: Vec<Vec<f32>> = (0..5)
            .map(|step| vec![ways[0][step], ways[1][step]])
            .collect();
        Try {
            takes: heard
                .iter()
                .enumerate()
                .map(|(step, levels)| Take {
                    part: Part::Group {
                        group: 0,
                        percent: 20 * (step as u8 + 1),
                    },
                    at_s: 0.0,
                    rpm: Vec::new(),
                    pump_rpm: None,
                    level_db: levels[0].min(levels[1]),
                    reference_db: quiet_db[0],
                    bands_db: Vec::new(),
                    tones: Vec::new(),
                    spectrum_db: vec![-80, -90],
                    unsure: false,
                    missed: false,
                })
                .collect(),
            heard,
            played: Vec::new(),
            quiet_db: quiet_db.map(Some),
        }
    }

    /// The true levels with a noise of so many decibels over some steps.
    fn noisy(steps: &[usize], added_db: f32) -> [f32; 5] {
        let mut levels = TRUE_DB;
        for step in steps {
            levels[*step] += added_db;
        }
        levels
    }

    fn assert_true(gathered: &Gathered) {
        assert_eq!(gathered.takes.len(), 5);
        for (take, truth) in gathered.takes.iter().zip(TRUE_DB) {
            assert!((take.level_db - truth).abs() < 0.8, "{take:?}");
            assert!(!take.unsure, "{take:?}");
        }
    }

    #[test]
    fn a_restless_room_does_not_count_against_speeds_no_louder_than_it() {
        let ways = [
            [-67.5, -65.0, -58.3, -52.1, -47.0],
            [-64.4, -63.2, -57.6, -52.0, -47.2],
        ];
        let one = gather(&[heard(ways, [-66.6, -65.4])]);
        assert!(one.settled);
        assert!(one.takes.iter().all(|take| !take.unsure));
    }

    #[test]
    fn two_tries_with_noises_at_other_speeds_make_one_good_one() {
        let first = heard([noisy(&[2, 3], 6.0), TRUE_DB], [QUIET; 2]);
        let second = heard([TRUE_DB, noisy(&[3, 4], 9.0)], [QUIET; 2]);
        assert!(!gather(std::slice::from_ref(&first)).settled);
        assert!(!gather(std::slice::from_ref(&second)).settled);
        let both = gather(&[first, second]);
        assert!(both.settled);
        assert_true(&both);
    }

    #[test]
    fn a_whole_try_over_a_noise_is_outvoted_by_quieter_ones() {
        let loud = heard(
            [noisy(&[1, 2, 3], 8.0), noisy(&[1, 2, 3], 5.0)],
            [QUIET, QUIET],
        );
        let first = heard([noisy(&[2, 3], 7.0), TRUE_DB], [QUIET; 2]);
        let last = heard([TRUE_DB, noisy(&[2, 3], 12.0)], [QUIET; 2]);
        let all = gather(&[first, loud, last]);
        assert!(all.settled);
        assert_true(&all);
    }

    #[test]
    fn a_room_that_changed_for_good_is_judged_by_the_last_try() {
        let before = heard([TRUE_DB, noisy(&[2, 3], 9.0)], [QUIET, QUIET + 6.0]);
        let louder = [-60.0, -59.0, -56.0, -51.5, -46.9];
        let after = heard([louder; 2], [QUIET + 6.0; 2]);
        let gathered = gather(&[before, after]);
        assert!(gathered.settled);
        assert_eq!(gathered.takes[4].reference_db, QUIET + 6.0);
        assert!((gathered.takes[0].level_db - louder[0]).abs() < 0.1);
    }

    #[test]
    fn what_never_agrees_is_kept_at_its_lowest_and_marked() {
        let tries: Vec<Try> = [0.0, 4.0, 8.0]
            .into_iter()
            .map(|more| {
                let ways = [
                    noisy(&[2, 3], 12.0 + more * 2.0),
                    noisy(&[2, 3], more * 2.0),
                ];
                heard(ways, [QUIET; 2])
            })
            .collect();
        let gathered = gather(&tries);
        assert!(!gathered.settled);
        let unsure: Vec<bool> = gathered.takes.iter().map(|take| take.unsure).collect();
        assert_eq!(unsure, [false, false, true, true, false]);
        assert_eq!(gathered.takes[2].level_db, TRUE_DB[2]);
    }

    #[test]
    fn a_pitch_or_a_hiss_that_only_one_try_had_is_left_out() {
        let tone = |hz| Tone {
            hz,
            prominence_db: 12.0,
        };
        let mut first = heard([noisy(&[2, 3], 6.0), TRUE_DB], [QUIET; 2]);
        let mut second = heard([TRUE_DB, noisy(&[2, 3], 6.0)], [QUIET; 2]);
        first.takes[4].tones = vec![tone(300.0), tone(1200.0)];
        second.takes[4].tones = vec![tone(303.0)];
        first.takes[4].spectrum_db = vec![-70, -60];
        second.takes[4].spectrum_db = vec![-71, -88];
        let take = gather(&[first, second]).takes.pop().unwrap();
        assert_eq!(take.tones.len(), 1, "{:?}", take.tones);
        assert!((take.tones[0].hz / 300.0 - 1.0).abs() < 0.02);
        assert_eq!(take.spectrum_db, [-71, -88]);
    }
}
