use super::*;
use crate::profile::build_profile;
use crate::sim::{Harness, Mic, Truth};
use lianli_shared::fan::interpolate_curve;
use lianli_shared::tuning::{TuningDepth, TuningOptions, TuningPart};

const LIMIT: f64 = 3.0 * 3600.0;
/// The simulated CPU holds itself here by giving up power.
const HELD_AT: f32 = 68.0;

fn profile() -> CoolingProfile {
    profile_heard(true)
}

fn profile_heard(use_microphone: bool) -> CoolingProfile {
    let options = TuningOptions {
        part: TuningPart::FansCpu,
        depth: TuningDepth::Quick,
        use_microphone,
        include_gpu: false,
        include_pump: false,
        include_card: false,
        enhanced: false,
        microphone: None,
    };
    let mut harness = Harness::fans_part(Truth::three_groups(), options, &[]);
    harness.cpu_limit = Some(HELD_AT);
    match harness.run(LIMIT) {
        Outcome::Completed(record) => build_profile(*record),
        other => panic!("{other:?}"),
    }
}

fn harness(profile: &CoolingProfile) -> Harness {
    let mut harness = Harness::modes(Truth::three_groups(), profile, true);
    harness.cpu_limit = Some(HELD_AT);
    harness
}

fn tried(outcome: Outcome) -> TriedModes {
    match outcome {
        Outcome::Tried(tried) => *tried,
        other => panic!("{other:?}"),
    }
}

#[test]
fn each_mode_is_followed_and_set_against_what_was_worked_out() {
    let profile = profile();
    let mut harness = harness(&profile);
    let tried = tried(harness.run(LIMIT));
    let order: Vec<(Option<CoolingMode>, CheckedLoad)> = tried
        .steps
        .iter()
        .map(|step| (step.mode, step.load))
        .collect();
    let modes = [
        CoolingMode::Quiet,
        CoolingMode::Normal,
        CoolingMode::Performance,
    ];
    assert_eq!(order, plan_steps(&modes));

    let checks = checks(&tried, &profile);
    assert_eq!(checks.len(), 6);
    for check in &checks {
        let plan = profile.modes.iter().find(|plan| plan.mode == check.mode);
        let GroupSetting::Curve { points, .. } = &plan.unwrap().groups[0] else {
            panic!("the radiator group follows the CPU");
        };
        let asked = interpolate_curve(&protected(points, TempSensor::Cpu, 11), check.cpu_c);
        let ran = f32::from(check.speeds[0]);
        assert!((ran - asked).abs() < 4.0, "{check:?}: {asked}");
        let heard = check.loudness_db.expect("a microphone listened");
        let expected = check.expected_loudness_db.expect("measured noise");
        assert!((heard - expected).abs() < 1.5, "{check:?}");
        if check.load == CheckedLoad::Medium {
            assert_eq!(check.lost_power_percent, None);
            continue;
        }
        let (lost, expected) = (check.lost_power_percent, check.expected_lost_percent);
        let apart = lost.unwrap() - expected.unwrap();
        assert!(apart.abs() < 1.0, "{check:?}");
    }
    let last = harness.statuses.last().unwrap();
    assert_eq!(last.state, TuningState::Finished);
    assert!(harness
        .statuses
        .iter()
        .all(|status| status.step <= status.step_count));
}

#[test]
fn a_mode_that_has_changed_since_is_not_reported() {
    let mut profile = profile();
    let tried = tried(harness(&profile).run(LIMIT));
    let quiet = |plan: &&mut ModePlan| plan.mode == CoolingMode::Quiet;
    let plan = profile.modes.iter_mut().find(quiet).unwrap();
    plan.groups[1] = GroupSetting::Constant { percent: 77 };
    let checks = checks(&tried, &profile);
    assert_eq!(checks.len(), 4);
    assert!(checks.iter().all(|check| check.mode != CoolingMode::Quiet));
}

#[test]
fn a_room_that_warms_meanwhile_does_not_count_against_a_mode() {
    let profile = profile();
    let lost = |warming: f32| -> Vec<f32> {
        let mut harness = harness(&profile);
        harness.room_warming = warming;
        let checks = checks(&tried(harness.run(LIMIT)), &profile);
        checks
            .iter()
            .filter_map(|check| check.lost_power_percent)
            .collect()
    };
    for (steady, warming) in lost(0.0).iter().zip(lost(4.0)) {
        assert!((steady - warming).abs() < 0.7, "{steady} against {warming}");
    }
}

#[test]
fn a_mode_that_meets_a_limit_is_stopped_and_the_next_one_still_runs() {
    let profile = profile();
    let mut harness = harness(&profile);
    let quiet = |status: &TuningStatus| {
        matches!(
            status.focus,
            Some(TuningFocus::Trial {
                mode: CoolingMode::Quiet,
                ..
            })
        )
    };
    while !harness.statuses.last().is_some_and(quiet) {
        assert!(harness.tick().is_none());
    }
    for _ in 0..20 {
        assert!(harness.tick().is_none());
    }
    harness.cpu_limit = None;
    harness.liquid_override = Some(56.0);
    assert!(harness.tick().is_none());
    assert!(harness.tick().is_none());
    assert_eq!(
        harness.commands.last(),
        Some(&FanCommand::Percent(vec![100; 3]))
    );
    assert!(!harness.statuses.last().unwrap().wants_cpu_load);
    harness.liquid_override = None;
    harness.cpu_limit = Some(HELD_AT);
    let checks = checks(&tried(harness.run(LIMIT)), &profile);
    let stopped: Vec<CoolingMode> = checks
        .iter()
        .filter(|check| check.limit_reached)
        .map(|check| check.mode)
        .collect();
    assert_eq!(stopped, [CoolingMode::Quiet]);
    assert!(checks[0].lost_power_percent.is_none());
    assert_eq!(checks.len(), 6);
}

#[test]
fn without_a_microphone_it_reports_everything_but_the_noise() {
    let profile = profile_heard(false);
    let mut silent = Harness::modes(Truth::three_groups(), &profile, false);
    silent.cpu_limit = Some(HELD_AT);
    silent.mic = Mic::Silent;
    let checks = checks(&tried(silent.run(LIMIT)), &profile);
    assert_eq!(checks.len(), 6);
    assert!(checks
        .iter()
        .all(|check| check.loudness_db.is_none() && check.expected_loudness_db.is_none()));
    assert!(silent.statuses.iter().all(|status| status.listen.is_none()));
}

#[test]
fn a_cancelled_check_holds_every_fan_at_full_until_the_pc_has_cooled() {
    let profile = profile();
    let mut harness = harness(&profile);
    harness.cancel_at = Some(900.0);
    let outcome = harness.run(LIMIT);
    assert_eq!(outcome, Outcome::Aborted(AbortReason::Cancelled));
    let after = &harness.commands[901..harness.commands.len() - 1];
    assert!(!after.is_empty());
    let full = FanCommand::Percent(vec![100; 3]);
    assert!(after.iter().all(|command| *command == full));
    assert_eq!(harness.commands.last(), Some(&FanCommand::Release));
}

#[test]
fn a_mode_whose_temperature_is_not_read_is_not_tried() {
    let mut profile = profile();
    let harness = harness(&profile);
    let run = harness.modes.unwrap();
    let refused = |profile: &CoolingProfile| {
        let (groups, available) = (run.groups.clone(), run.available.clone());
        ModesRun::new(1, 0, groups, available, profile.clone(), false).err()
    };
    assert_eq!(refused(&profile), None);
    profile.modes[1].groups[2] = GroupSetting::Curve {
        sensor: TempSensor::Liquid,
        points: vec![(30.0, 20.0), (45.0, 100.0)],
    };
    assert_eq!(refused(&profile), Some(PreflightError::ModeSensorMissing));
}

#[test]
fn a_reading_that_stays_away_sends_the_fans_to_full_as_the_daemon_would() {
    let points = [(40.0, 20.0), (80.0, 60.0)];
    let leg = Channel::leg(LegSource::Sensor(TempSensor::Gpu), &points, FOLLOWS_AT_ONCE);
    let mut channel = Channel {
        legs: vec![leg],
        least: 11,
    };
    let read = |gpu_c| Observation {
        gpu_c,
        ..Observation::default()
    };
    assert_eq!(channel.step(&read(None), 1.0), 100, "never read");
    assert_eq!(channel.step(&read(Some(40.0)), 1.0), 20);
    let gone: Vec<u8> = (0..6).map(|_| channel.step(&read(None), 1.0)).collect();
    assert_eq!(gone, [20, 20, 20, 20, 100, 100]);
    assert_eq!(channel.step(&read(Some(40.0)), 1.0), 20);
}

#[test]
fn a_part_that_overheats_in_one_mode_is_left_to_cool_before_the_next() {
    let profile = profile();
    let mut harness = harness(&profile);
    // Quiet runs the third group slower than the others do.
    let slowest = |check: &ModeCheck| check.speeds[2];
    let plain = checks(&tried(super::tests::harness(&profile).run(LIMIT)), &profile);
    let full: Vec<u8> = plain.iter().take(3).map(slowest).collect();
    harness.hot_board = Some((2, full[0]));
    let record = tried(harness.run(LIMIT));
    let stopped = record
        .steps
        .iter()
        .filter(|step| step.limit_reached)
        .count();
    assert!(stopped >= 1, "{:?}", record.steps);
    assert_eq!(
        record.steps.len(),
        plan_steps(&[CoolingMode::Quiet; 3]).len()
    );
    assert!(record.says_something());
}

#[test]
fn a_part_that_is_hot_at_any_speed_does_not_empty_the_check() {
    let profile = profile();
    let mut harness = harness(&profile);
    harness.hot_board = Some((2, 100));
    let checks = checks(&tried(harness.run(LIMIT)), &profile);
    assert_eq!(checks.len(), 6);
    assert!(checks.iter().all(|check| !check.limit_reached));
}

#[test]
fn it_needs_modes_for_the_fans_there_are() {
    let profile = profile();
    let harness = harness(&profile);
    let run = harness.modes.unwrap();
    let mut others = run.groups.clone();
    others[1].device_id = "wireless:other".into();
    let refused = ModesRun::new(1, 0, others, run.available, profile, false);
    assert_eq!(refused.err(), Some(PreflightError::NoFansPart));
}
