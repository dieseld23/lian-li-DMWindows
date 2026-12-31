//! What a fan group cools besides the CPU and the graphics card: the board's
//! own sensors and the drives, which every settled point records.

use crate::limits::{board_ceiling, HEAT_MID_PERCENT};
use crate::profile::{drift, rpm_ratios, RunRecord};
use crate::thermal::{self, feature, FitPoint};
use lianli_shared::tuning::{
    CoolingMode, HeatSource, LegSource, ModePlan, PartHelp, PlanLeg, Quantity, SteadyPoint,
};
use std::collections::{BTreeMap, BTreeSet};

/// The speed whose cost is given.
const SLOWED_PERCENT: u8 = 30;
/// Less than this is within what two runs of the same speeds differ by.
const WORTH_SAYING_DEGREES: f32 = 2.0;
const WORTH_SAYING_UNDER_GRAPHICS: f32 = 4.0;
/// Points whose heat differs by more than this share are not compared.
const SAME_HEAT: f32 = 0.12;
/// More curves than this per group would be hard to read, and the parts
/// near one group warm up together.
const MOST_LEGS: usize = 2;

/// The points of one load that can be set against each other: the same heat,
/// and nothing cut short.
fn comparable(record: &RunRecord, source: HeatSource) -> Vec<&SteadyPoint> {
    let points: Vec<&SteadyPoint> = record
        .points
        .iter()
        .filter(|point| point.source == Some(source) && !point.limit_reached)
        .filter(|point| !point.extras.is_empty())
        .collect();
    let mut watts: Vec<f32> = points.iter().filter_map(|point| point.power_w).collect();
    watts.sort_by(f32::total_cmp);
    let Some(usual) = watts.get(watts.len() / 2).copied() else {
        return points;
    };
    points
        .into_iter()
        .filter(|point| {
            point
                .power_w
                .is_none_or(|watts| (watts - usual).abs() <= SAME_HEAT * usual)
        })
        .collect()
}

/// How far a part warmed between the two readings of the first CPU point:
/// the room's doing, spread evenly over the time between them. A run that
/// kept no part temperatures of the second reading goes by the CPU's drift.
fn room_share(record: &RunRecord, name: &str, at_s: Option<f32>) -> f32 {
    let share = || {
        let first = record
            .points
            .iter()
            .find(|point| point.source == Some(HeatSource::Cpu) && !point.limit_reached)?;
        let again = record
            .reference_repeat
            .as_ref()
            .filter(|again| !again.limit_reached && again.speeds == first.speeds)?;
        let (from, to) = (first.at_s?, again.at_s?);
        let moved = match (again.extras.get(name), first.extras.get(name)) {
            (Some(again), Some(first)) => again - first,
            _ => drift(record, Quantity::Cpu)?.2,
        };
        let along = (at_s? - from) / (to - from);
        (to > from).then(|| moved * along.clamp(0.0, 1.0))
    };
    share().unwrap_or(0.0)
}

/// Degrees each group costs a part when it alone is slowed.
fn effects(record: &RunRecord, source: HeatSource, name: &str) -> Option<Vec<f32>> {
    let points: Vec<(bool, FitPoint)> = comparable(record, source)
        .into_iter()
        .filter_map(|point| {
            let celsius = *point.extras.get(name)?;
            let room = if source == HeatSource::Cpu {
                room_share(record, name, point.at_s)
            } else {
                0.0
            };
            Some((
                point.speeds.iter().all(|speed| *speed == HEAT_MID_PERCENT),
                FitPoint {
                    rpm_ratio: rpm_ratios(record, &point.speeds),
                    rise: celsius - room,
                },
            ))
        })
        .collect();
    let groups = record.groups.len();
    let held_out = points.iter().filter(|(check, _)| !check).count() > groups;
    let check = points
        .iter()
        .find(|(check, _)| *check && held_out)
        .map(|(_, point)| point.clone());
    let fitted: Vec<FitPoint> = points
        .into_iter()
        .filter(|(check, _)| !(*check && held_out))
        .map(|(_, point)| point)
        .collect();
    let fit = thermal::fit(&fitted, check.as_ref())?;
    let ratios = rpm_ratios(record, &vec![SLOWED_PERCENT; groups]);
    // Nothing is measured twice under graphics load, so what the room did
    // meanwhile is not known.
    let least = match source {
        HeatSource::Cpu => WORTH_SAYING_DEGREES,
        HeatSource::Gpu => WORTH_SAYING_UNDER_GRAPHICS,
    };
    let sure = least.max(fit.residual.unwrap_or(0.0));
    Some(
        fit.sensitivity
            .iter()
            .zip(ratios)
            .map(|(sensitivity, ratio)| sensitivity * feature(ratio))
            .map(|degrees| if degrees >= sure { degrees } else { 0.0 })
            .collect(),
    )
}

pub fn parts_helped(record: &RunRecord) -> Vec<PartHelp> {
    if record.fans_together {
        return Vec::new();
    }
    let names: BTreeSet<&String> = record
        .points
        .iter()
        .flat_map(|point| point.extras.keys())
        .collect();
    let mut helps = Vec::new();
    for name in names {
        let hottest_c = record
            .points
            .iter()
            .chain(record.extra_points.iter().map(|extra| &extra.point))
            .filter_map(|point| point.extras.get(name).copied())
            .fold(f32::MIN, f32::max);
        // Whichever load shows a group's effect most plainly.
        let mut best: BTreeMap<usize, (f32, HeatSource)> = BTreeMap::new();
        for source in [HeatSource::Cpu, HeatSource::Gpu] {
            for (group, degrees) in effects(record, source, name)
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, degrees)| *degrees > 0.0)
            {
                let entry = best.entry(group).or_insert((degrees, source));
                if degrees > entry.0 {
                    *entry = (degrees, source);
                }
            }
        }
        let most = best
            .values()
            .map(|(degrees, _)| *degrees)
            .fold(0.0, f32::max);
        helps.extend(best.into_iter().map(|(group, (degrees, source))| PartHelp {
            device_id: record.groups[group].device_id.clone(),
            part: name.clone(),
            degrees,
            source,
            hottest_c,
            most: degrees >= most,
        }));
    }
    helps.sort_by(|a, b| b.degrees.total_cmp(&a.degrees));
    helps
}

/// Where a part begins to ask for its fans, where it wants most of them, and
/// where all of them. Each stays under the temperature at which the daemon
/// raises every fan of a mode for that part.
fn band(name: &str) -> (f32, f32, f32) {
    let lower = name.to_ascii_lowercase();
    if lower == "system" {
        (45.0, 52.0, 55.0)
    } else if lower.starts_with("chipset") || lower.starts_with("pch") {
        (60.0, 70.0, 75.0)
    } else if board_ceiling(name).is_some() {
        (70.0, 80.0, 85.0)
    } else {
        (50.0, 57.0, 60.0)
    }
}

const MOST_OF_THEM: f32 = 70.0;

pub fn part_curve(name: &str, min_percent: u8) -> Vec<(f32, f32)> {
    let (from, most, full) = band(name);
    let min = f32::from(min_percent);
    vec![(from, min), (most, MOST_OF_THEM.max(min)), (full, 100.0)]
}

/// The temperature by which a part must have its fans at full speed.
pub fn part_full_at(name: &str) -> f32 {
    band(name).2
}

/// The parts that depend on a group more than on any other, as further legs
/// of its curves. They ask for nothing while the part is cool, so they cost
/// no noise until they are needed.
pub fn part_legs(helps: &[PartHelp], device_id: &str, min_percent: u8) -> Vec<PlanLeg> {
    helps
        .iter()
        .filter(|help| help.most && help.device_id == device_id)
        .take(MOST_LEGS)
        .map(|help| PlanLeg {
            follows: LegSource::Part(help.part.clone()),
            points: part_curve(&help.part, min_percent),
        })
        .collect()
}

/// Gives every group of a mode the legs of the parts it cools, beside those
/// it already has. Full runs at one speed and needs none.
pub fn add_part_legs(plan: &mut ModePlan, helps: &[PartHelp], groups: &[(String, u8)]) {
    if plan.mode == CoolingMode::Full {
        return;
    }
    plan.also.resize(groups.len(), Vec::new());
    for (legs, (device_id, min_percent)) in plan.also.iter_mut().zip(groups) {
        for leg in part_legs(helps, device_id, *min_percent) {
            if !legs.iter().any(|known| known.follows == leg.follows) {
                legs.push(leg);
            }
        }
    }
    if plan.also.iter().all(Vec::is_empty) {
        plan.also.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::build_profile;
    use crate::profile::testkit::{record, PERCENTS};
    use lianli_shared::fan::interpolate_curve;
    use lianli_shared::tuning::GroupSetting;

    /// A run in which each part is `base` at full speed and gains the given
    /// degrees when a group runs at 30%.
    fn run(parts: &[(&str, f32, [f32; 3])]) -> RunRecord {
        let mut record = record();
        record.reference_repeat = None;
        let slowed: Vec<f32> = rpm_ratios(&record, &[SLOWED_PERCENT; 3])
            .into_iter()
            .map(feature)
            .collect();
        let shape: Vec<Vec<u8>> = vec![
            vec![100, 100, 100],
            vec![30, 100, 100],
            vec![100, 30, 100],
            vec![100, 100, 30],
            vec![60, 60, 60],
        ];
        let template = record.points[0].clone();
        record.points = shape
            .into_iter()
            .enumerate()
            .map(|(index, speeds)| {
                let ratios = rpm_ratios(&record, &speeds);
                SteadyPoint {
                    source: Some(HeatSource::Cpu),
                    speeds,
                    limit_reached: false,
                    power_w: Some(110.0),
                    at_s: Some(300.0 * index as f32),
                    extras: parts
                        .iter()
                        .map(|(name, base, gains)| {
                            let warmer: f32 = gains
                                .iter()
                                .zip(&ratios)
                                .zip(&slowed)
                                .map(|((gain, ratio), slowed)| gain * feature(*ratio) / slowed)
                                .sum();
                            ((*name).to_owned(), base + warmer)
                        })
                        .collect(),
                    ..template.clone()
                }
            })
            .collect();
        record
    }

    #[test]
    fn a_part_is_given_to_the_group_it_depends_on() {
        let helps = parts_helped(&run(&[
            ("MOS", 42.0, [4.0, 0.3, 2.5]),
            ("Chipset A", 38.0, [0.0, 0.5, 3.0]),
            ("System", 37.0, [0.5, 0.5, 0.5]),
        ]));
        let found: Vec<(&str, &str, bool)> = helps
            .iter()
            .map(|help| (help.part.as_str(), help.device_id.as_str(), help.most))
            .collect();
        assert_eq!(
            found,
            [
                ("MOS", "wireless:00", true),
                ("Chipset A", "wireless:02", true),
                ("MOS", "wireless:02", false),
            ]
        );
        assert!((helps[0].degrees - 4.0).abs() < 0.3, "{helps:?}");
    }

    #[test]
    fn a_group_that_only_cools_a_part_is_kept_at_its_unheard_speed_too() {
        let mut record = run(&[("Chipset A", 38.0, [0.0, 0.5, 3.0])]);
        record.gpu_phase_ran = false;
        record.floor_db = Some(-50.0);
        record.groups[2].levels_db = PERCENTS
            .iter()
            .map(|percent| Some(if *percent <= 45 { -50.0 } else { -40.0 }))
            .collect();
        let profile = build_profile(record);
        let built = |plan: &&ModePlan| plan.mode != CoolingMode::Full;
        for plan in profile.modes.iter().filter(built) {
            let GroupSetting::Curve { points, .. } = &plan.groups[2] else {
                panic!("{:?}", plan.groups[2]);
            };
            let leg = &plan.also[2][0].points;
            assert_eq!((points[0].1, leg[0].1), (40.0, 40.0), "{:?}", plan.mode);
        }
    }

    #[test]
    fn a_room_that_warms_is_not_taken_for_a_group() {
        let mut record = run(&[("MOS", 42.0, [0.0, 0.0, 0.0])]);
        for point in &mut record.points {
            let warmer = point.at_s.unwrap() / 300.0;
            *point.extras.get_mut("MOS").unwrap() += warmer;
        }
        let mut again = record.points[0].clone();
        again.at_s = Some(1500.0);
        *again.extras.get_mut("MOS").unwrap() = 47.0;
        record.reference_repeat = Some(again);
        assert_eq!(parts_helped(&record), []);
    }

    #[test]
    fn a_run_without_a_second_reading_of_the_parts_goes_by_the_cpus_drift() {
        let mut record = run(&[("MOS", 42.0, [0.0, 0.0, 0.0])]);
        for point in &mut record.points {
            let warmer = point.at_s.unwrap() / 300.0;
            *point.extras.get_mut("MOS").unwrap() += warmer;
        }
        record.baseline.insert(Quantity::Cpu, 45.0);
        for point in &mut record.points {
            point.values.insert(Quantity::Cpu, 76.0);
        }
        let mut again = record.points[0].clone();
        again.at_s = Some(1500.0);
        again.extras.clear();
        again.values.insert(Quantity::Cpu, 81.0);
        record.reference_repeat = Some(again);
        assert_eq!(parts_helped(&record), []);
    }

    #[test]
    fn points_with_other_heat_are_left_out() {
        let mut record = run(&[("MOS", 42.0, [4.0, 0.0, 0.0])]);
        let mut hotter = record.points[0].clone();
        hotter.power_w = Some(141.0);
        hotter.extras.insert("MOS".into(), 60.0);
        record.points.insert(0, hotter);
        let helps = parts_helped(&record);
        assert_eq!(helps.len(), 1);
        assert!((helps[0].degrees - 4.0).abs() < 0.3, "{helps:?}");
    }

    #[test]
    fn a_leg_asks_for_nothing_while_cool_and_for_all_before_the_ceiling() {
        for (name, cool) in [("MOS", 55.0), ("Chipset B", 48.0), ("Fast SSD", 45.0)] {
            let points = part_curve(name, 11);
            assert_eq!(interpolate_curve(&points, cool), 11.0, "{name}");
            let full = part_full_at(name);
            assert_eq!(interpolate_curve(&points, full), 100.0);
            let ceiling = board_ceiling(name).unwrap_or(crate::limits::DRIVE_CEILING);
            assert!(full < ceiling, "{name}");
        }
    }
}
