use crate::burst::BURST_SECONDS;
use crate::limits::{
    FANS_PART_BUDGET_SECONDS, HEAT_LOW_PERCENT, HEAT_MID_PERCENT, PUMP_SWEEP_HOLD_SECONDS,
    PUMP_SWEEP_PERCENTS, SETTLE_SECONDS, SOAK_SECONDS, SWEEP_PERCENTS,
};
use lianli_shared::tuning::{LeftOut, TuningDepth, TuningOptions, TuningPart};

/// The speeds one group is stepped through, slowest first.
pub fn sweep_percents(firmware_min: u8) -> Vec<u8> {
    std::iter::once(firmware_min)
        .chain(
            SWEEP_PERCENTS
                .into_iter()
                .filter(|percent| *percent > firmware_min),
        )
        .collect()
}

/// Fan speeds per group for each measured point of a heat phase, in run order.
pub fn heat_points(group_min: &[u8], depth: TuningDepth) -> Vec<Vec<u8>> {
    let groups = group_min.len();
    let low: Vec<u8> = group_min
        .iter()
        .map(|min| (*min).max(HEAT_LOW_PERCENT))
        .collect();
    let mid: Vec<u8> = group_min
        .iter()
        .map(|min| (*min).max(HEAT_MID_PERCENT))
        .collect();
    let alone = |levels: &[u8]| -> Vec<Vec<u8>> {
        (0..groups)
            .map(|slowed| {
                (0..groups)
                    .map(|group| if group == slowed { levels[group] } else { 100 })
                    .collect()
            })
            .collect()
    };
    let mut points = vec![vec![100; groups]];
    points.extend(alone(&low));
    points.push(mid.clone());
    if depth == TuningDepth::Thorough {
        points.extend(alone(&mid));
        points.push(low);
    }
    let mut unique: Vec<Vec<u8>> = Vec::new();
    for point in points {
        if !unique.contains(&point) {
            unique.push(point);
        }
    }
    unique
}

/// The full-load points of a PC without a liquid reading: every fan at full,
/// then each group at full with the others slow, then every fan at the middle
/// speed, which also lets the cooler shed the slow points' heat. A CPU there answers with watts, and one group slowed beside fast ones
/// moves them no more than two equal runs differ. One fast group beside slow
/// ones shows plainly, at speeds near those a mode runs at.
pub fn raised_points(group_min: &[u8]) -> Vec<Vec<u8>> {
    let at_least = |percent: u8| -> Vec<u8> {
        let each = group_min.iter();
        each.map(|min| (*min).max(percent)).collect()
    };
    let low = at_least(HEAT_LOW_PERCENT);
    let mut points = vec![vec![100; group_min.len()]];
    if group_min.len() > 1 {
        points.extend((0..group_min.len()).map(|raised| {
            let mut speeds = low.clone();
            speeds[raised] = 100;
            speeds
        }));
    }
    points.push(at_least(HEAT_MID_PERCENT));
    points
}

struct Pace {
    baseline: u32,
    idle: u32,
    cpu_point: u32,
}

const WITH_LIQUID: Pace = Pace {
    baseline: 150,
    idle: 240,
    cpu_point: 210,
};
/// An idle CPU's own temperature never settles, so the steps that wait on
/// it run to their time limit, and each CPU point waits on the rise per watt.
const WITHOUT_LIQUID: Pace = Pace {
    baseline: 300,
    idle: 300,
    cpu_point: 400,
};
const FLOOR_SECONDS: u32 = 14;
const SWEEP_STEP_SECONDS: u32 = 11;
const LISTEN_SECONDS: u32 = 5;
const GPU_POINT_SECONDS: u32 = 170;
const COOLDOWN_SECONDS: u32 = 60;
/// The CPU step's points beyond the fan points: the first one again and the
/// part-load point, and without a liquid reading every fan slow at full load.
pub fn cpu_extra_points(no_liquid_reading: bool) -> u32 {
    if no_liquid_reading {
        3
    } else {
        2
    }
}

/// What the length of a run depends on besides its options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub groups: usize,
    /// The PC has no liquid reading.
    pub long_cpu_points: bool,
    /// Several groups blow in and several out, so running one side fast
    /// says something that raising one group does not.
    pub airflow_pair: bool,
    /// The Sound part has said how fast the fans can turn unheard.
    pub heard: bool,
}

/// The lighter loads of a Fans and CPU part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lighter {
    Medium,
    Light,
}

/// A Fans and CPU part's points beyond the CPU step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FansExtras {
    pub balance: bool,
    pub ladder_middle: bool,
    /// Whether light load is also tried with every fan at its slowest.
    pub slowest: bool,
    pub left_out: Vec<LeftOut>,
}

impl FansExtras {
    /// The speeds at one load, fastest first, so a limit is met before a
    /// slower speed is tried. The first comes again at the end: the air the
    /// PC draws in changes by degrees while they are measured.
    pub fn ladder(&self, load: Lighter) -> Vec<u8> {
        let mut speeds = vec![100];
        if self.ladder_middle {
            speeds.push(HEAT_MID_PERCENT);
        }
        speeds.push(HEAT_LOW_PERCENT);
        if self.slowest && load == Lighter::Light {
            speeds.push(0);
        }
        speeds.push(100);
        speeds
    }

    pub fn points(&self) -> u32 {
        let ladders = [Lighter::Medium, Lighter::Light].map(|load| self.ladder(load).len() as u32);
        ladders.iter().sum::<u32>() + if self.balance { 2 } else { 0 }
    }
}

pub fn fans_extras(options: &TuningOptions, layout: Layout) -> FansExtras {
    let Layout {
        groups,
        long_cpu_points,
        ..
    } = layout;
    let mut extras = FansExtras {
        balance: layout.airflow_pair,
        ladder_middle: true,
        slowest: !layout.heard,
        left_out: Vec::new(),
    };
    let base = run_seconds(groups, options, long_cpu_points);
    let fits = |extras: &FansExtras| {
        base + extras_seconds(extras, long_cpu_points) <= FANS_PART_BUDGET_SECONDS
    };
    if extras.balance && !fits(&extras) {
        extras.balance = false;
        extras.left_out.push(LeftOut::AirflowBalance);
    }
    if !fits(&extras) {
        extras.ladder_middle = false;
        extras.left_out.push(LeftOut::LadderMiddle);
    }
    extras
}

/// The Pump part's points under load: everything at full, the pump slowed
/// twice there, and the pump at full and at its slowest under medium load.
pub const PUMP_PART_POINTS: u32 = 5;

fn pace(long_cpu_points: bool) -> Pace {
    if long_cpu_points {
        WITHOUT_LIQUID
    } else {
        WITH_LIQUID
    }
}

fn extras_seconds(extras: &FansExtras, long_cpu_points: bool) -> u32 {
    extras.points() * pace(long_cpu_points).cpu_point + SETTLE_SECONDS as u32
}

pub fn estimated_seconds(options: &TuningOptions, layout: Layout) -> u32 {
    let Layout {
        groups,
        long_cpu_points,
        ..
    } = layout;
    let base = run_seconds(groups, options, long_cpu_points);
    match options.part {
        TuningPart::Pump => {
            let pace = pace(long_cpu_points);
            let listened = if options.use_microphone {
                PUMP_SWEEP_PERCENTS.len() as u32 * PUMP_SWEEP_HOLD_SECONDS as u32
            } else {
                0
            };
            // At idle twice: with the pump at full and at its minimum.
            pace.baseline
                + 2 * pace.idle
                + PUMP_PART_POINTS * pace.cpu_point
                + listened
                + COOLDOWN_SECONDS
        }
        TuningPart::Whole
        | TuningPart::Sound
        | TuningPart::SoundCheck
        | TuningPart::Quick
        | TuningPart::Modes => base,
        TuningPart::FansCpu => {
            let extras = fans_extras(options, layout);
            base + extras_seconds(&extras, long_cpu_points)
        }
        TuningPart::Game => base + GPU_POINT_SECONDS + SOAK_SECONDS as u32 + SETTLE_SECONDS as u32,
    }
}

fn run_seconds(groups: usize, options: &TuningOptions, long_cpu_points: bool) -> u32 {
    let pace = pace(long_cpu_points);
    let cpu_point = pace.cpu_point;
    let groups = groups as u32;
    let points = match options.depth {
        TuningDepth::Quick => groups + 2,
        TuningDepth::Thorough => 2 * groups + 3,
    };
    let per_step = SWEEP_STEP_SECONDS
        + if options.use_microphone {
            LISTEN_SECONDS
        } else {
            0
        };
    let sweep = groups * 9 * per_step;
    let gpu = if options.include_gpu && options.part != TuningPart::FansCpu {
        points * GPU_POINT_SECONDS
    } else {
        0
    };
    if options.part == TuningPart::Game {
        return pace.baseline + gpu + COOLDOWN_SECONDS;
    }
    pace.baseline
        + groups * FLOOR_SECONDS
        + pace.idle
        + sweep
        + (points + cpu_extra_points(long_cpu_points)) * cpu_point
        + if long_cpu_points { BURST_SECONDS } else { 0 }
        + if options.include_pump && options.part == TuningPart::Whole {
            2 * cpu_point + pace.idle
        } else {
            0
        }
        + gpu
        + COOLDOWN_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_plan_counts_and_order() {
        let quick = heat_points(&[11, 11, 11], TuningDepth::Quick);
        assert_eq!(
            quick,
            vec![
                vec![100, 100, 100],
                vec![30, 100, 100],
                vec![100, 30, 100],
                vec![100, 100, 30],
                vec![60, 60, 60],
            ]
        );
        assert_eq!(heat_points(&[11, 11, 11], TuningDepth::Thorough).len(), 9);
    }

    #[test]
    fn at_full_load_each_group_runs_fast_beside_slow_ones() {
        assert_eq!(
            raised_points(&[11, 40, 11]),
            [
                [100, 100, 100],
                [100, 40, 30],
                [30, 100, 30],
                [30, 40, 100],
                [60, 60, 60],
            ]
        );
        assert_eq!(raised_points(&[11]), [[100], [60]]);
    }

    #[test]
    fn single_group_plan_has_no_duplicates() {
        assert_eq!(
            heat_points(&[11], TuningDepth::Quick),
            vec![vec![100], vec![30], vec![60]]
        );
        assert_eq!(heat_points(&[11], TuningDepth::Thorough).len(), 3);
    }

    #[test]
    fn low_respects_group_minimum() {
        let points = heat_points(&[40, 11], TuningDepth::Quick);
        assert_eq!(points[1], vec![40, 100]);
        assert_eq!(points[2], vec![100, 30]);
    }

    #[test]
    fn sweep_starts_at_the_firmware_minimum() {
        assert_eq!(
            sweep_percents(11),
            vec![11, 25, 35, 45, 55, 65, 75, 85, 100]
        );
        assert_eq!(sweep_percents(30), vec![30, 35, 45, 55, 65, 75, 85, 100]);
    }

    #[test]
    fn estimate_grows_with_depth_and_options() {
        let quick = TuningOptions {
            part: Default::default(),
            depth: TuningDepth::Quick,
            use_microphone: false,
            include_gpu: false,
            include_pump: false,
            include_card: false,
            enhanced: false,
            microphone: None,
        };
        let thorough = TuningOptions {
            part: Default::default(),
            depth: TuningDepth::Thorough,
            use_microphone: true,
            include_gpu: true,
            include_pump: false,
            include_card: false,
            enhanced: false,
            microphone: None,
        };
        let estimated_seconds = |groups, options: &TuningOptions, long| {
            super::estimated_seconds(options, layout(groups, long))
        };
        assert!(estimated_seconds(3, &quick, false) < estimated_seconds(3, &thorough, false));
        assert!(estimated_seconds(3, &quick, false) > 20 * 60);
        assert!(estimated_seconds(3, &quick, true) > estimated_seconds(3, &quick, false));
        // The third run on real hardware: three groups, no liquid reading,
        // no microphone. Its CPU step began 935 seconds in.
        let cpu_step = 8 * WITHOUT_LIQUID.cpu_point + BURST_SECONDS;
        let before_cpu_step = estimated_seconds(3, &quick, true) - cpu_step - COOLDOWN_SECONDS;
        assert!(before_cpu_step.abs_diff(935) < 60, "{before_cpu_step}");
        // Only a PC without a liquid reading runs the burst step.
        let slower_steps = (WITHOUT_LIQUID.baseline - WITH_LIQUID.baseline)
            + (WITHOUT_LIQUID.idle - WITH_LIQUID.idle)
            + 8 * WITHOUT_LIQUID.cpu_point
            - 7 * WITH_LIQUID.cpu_point;
        assert_eq!(
            estimated_seconds(3, &quick, true) - estimated_seconds(3, &quick, false),
            slower_steps + 580
        );
        let with_pump = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..quick
        };
        assert_eq!(
            estimated_seconds(3, &with_pump, false) - estimated_seconds(3, &quick, false),
            2 * 210 + 240
        );
    }

    fn layout(groups: usize, long_cpu_points: bool) -> Layout {
        Layout {
            groups,
            long_cpu_points,
            airflow_pair: false,
            heard: false,
        }
    }

    fn part(part: TuningPart) -> TuningOptions {
        TuningOptions {
            part,
            depth: TuningDepth::Quick,
            use_microphone: false,
            include_gpu: true,
            include_pump: false,
            include_card: false,
            enhanced: false,
            microphone: None,
        }
    }

    #[test]
    fn a_fans_part_that_would_run_too_long_leaves_out_the_airflow_pair_then_the_middle_speeds() {
        let fans = part(TuningPart::FansCpu);
        let paired = |groups| Layout {
            airflow_pair: true,
            ..layout(groups, true)
        };
        let extras = |groups| fans_extras(&fans, paired(groups));
        assert_eq!(extras(3).points(), 11);
        assert!(extras(3).left_out.is_empty());
        assert_eq!(extras(5).left_out, [LeftOut::AirflowBalance]);
        assert_eq!(
            extras(7).left_out,
            [LeftOut::AirflowBalance, LeftOut::LadderMiddle]
        );
        for groups in 1..=7 {
            assert!(estimated_seconds(&fans, paired(groups)) <= FANS_PART_BUDGET_SECONDS);
        }
        // A pair that would say nothing new is no time saved.
        assert!(fans_extras(&fans, layout(3, true)).left_out.is_empty());
        assert_eq!(fans_extras(&fans, layout(3, true)).points(), 9);
    }

    #[test]
    fn the_slowest_speed_is_only_tried_while_nobody_knows_what_can_be_heard() {
        let fans = part(TuningPart::FansCpu);
        let extras = |heard| {
            let layout = Layout {
                heard,
                ..layout(3, true)
            };
            fans_extras(&fans, layout)
        };
        assert_eq!(extras(false).ladder(Lighter::Light), [100, 60, 30, 0, 100]);
        assert_eq!(extras(true).ladder(Lighter::Light), [100, 60, 30, 100]);
        for heard in [false, true] {
            assert_eq!(extras(heard).ladder(Lighter::Medium), [100, 60, 30, 100]);
        }
    }

    #[test]
    fn each_part_counts_only_its_own_steps() {
        let seconds = |which| estimated_seconds(&part(which), layout(3, true));
        let quick = TuningOptions {
            include_gpu: false,
            ..part(TuningPart::Whole)
        };
        assert_eq!(
            seconds(TuningPart::FansCpu) - estimated_seconds(&quick, layout(3, true)),
            9 * 400 + 300
        );
        assert_eq!(
            seconds(TuningPart::Game),
            WITHOUT_LIQUID.baseline + 6 * GPU_POINT_SECONDS + 900 + 300 + COOLDOWN_SECONDS
        );
    }
}
