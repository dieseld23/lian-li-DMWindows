use super::*;
use crate::cooldown::{COOLDOWN_MAX_SECONDS, COOL_HOLD_SECONDS};
use crate::profile::{build_profile, build_profile_with_parts};
use crate::sim::{Harness, Mic, Truth};
use crate::sound_map::merge_sound;
use crate::sweep::interpolate;
use lianli_shared::tuning::{CoolingMode, GroupSetting, LegSource, TuningOptions, TuningPart};

const LIMIT: f64 = 3600.0;

fn completed(harness: &mut Harness) -> QuickRecord {
    match harness.run(LIMIT) {
        Outcome::Quick(record) => *record,
        other => panic!("expected a quick record, got {other:?}"),
    }
}

fn aborted(harness: &mut Harness) -> AbortReason {
    match harness.run(LIMIT) {
        Outcome::Aborted(reason) => reason,
        other => panic!("expected an abort, got {other:?}"),
    }
}

/// How long every fan ran at full before the run gave them back.
fn held_at_full(harness: &Harness) -> f64 {
    assert_eq!(harness.commands.last(), Some(&FanCommand::Release));
    let before = harness.commands.iter().rev().skip(1);
    before
        .take_while(|command| **command == FanCommand::Full)
        .count() as f64
}

fn percents(harness: &Harness) -> Vec<Vec<u8>> {
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for (command, status) in harness.commands.iter().zip(&harness.statuses) {
        if let (FanCommand::Percent(speeds), true) = (command, status.wants_cpu_load) {
            if seen.last() != Some(speeds) {
                seen.push(speeds.clone());
            }
        }
    }
    seen
}

fn full_test(truth: Truth) -> RunRecord {
    let options = TuningOptions {
        part: TuningPart::FansCpu,
        depth: TuningDepth::Quick,
        use_microphone: false,
        include_gpu: false,
        include_pump: false,
        include_card: false,
        enhanced: false,
        microphone: None,
    };
    match Harness::fans_part(truth, options, &[]).run(4.0 * LIMIT) {
        Outcome::Completed(record) => *record,
        other => panic!("expected a full record, got {other:?}"),
    }
}

#[test]
fn it_takes_about_ten_minutes_and_says_so_up_front() {
    let mut harness = Harness::quick(Truth::three_groups(), false, true);
    let record = completed(&mut harness);
    assert!(record.sound.is_some());
    assert!(
        (420.0..=690.0).contains(&harness.now),
        "it took {} s",
        harness.now
    );
    let promised = f64::from(harness.statuses[0].eta_seconds.unwrap());
    assert!(
        (promised - harness.now).abs() < 0.25 * promised,
        "promised {promised} s, took {} s",
        harness.now
    );
}

#[test]
fn it_loads_the_cpu_with_every_fan_at_full_then_medium_then_slow() {
    let mut harness = Harness::quick(Truth::three_groups(), false, true);
    let record = completed(&mut harness);
    let expected = [vec![100; 3], vec![60; 3], vec![30; 3]];
    assert_eq!(percents(&harness), expected);
    let speeds: Vec<_> = record
        .heat
        .points
        .iter()
        .map(|p| p.speeds.clone())
        .collect();
    assert_eq!(speeds, expected);
}

#[test]
fn it_gives_modes_of_its_own_that_treat_the_groups_alike() {
    for liquid in [false, true] {
        let record = completed(&mut Harness::quick(Truth::three_groups(), liquid, true));
        let mut heat = record.heat.clone();
        merge_sound(&mut heat, record.sound.as_ref().unwrap());
        let profile = build_profile_with_parts(heat, None, record.sound.as_ref());
        let side = Quantity::from(profile.cpu_side.unwrap());
        let fit = profile.fits.iter().find(|fit| fit.quantity == side);
        let shares = &fit.expect("a fit of the CPU's cooling").sensitivity;
        assert!(shares
            .iter()
            .all(|share| *share > 0.0 && *share == shares[0]));
        assert!(profile.helps.is_empty());
        let quiet = &profile.modes[0];
        assert!(quiet.also.iter().all(|legs| legs
            .iter()
            .any(|leg| leg.follows == LegSource::Sensor(TempSensor::Gpu)
                && leg.points.last() == Some(&(83.0, 100.0)))));
        assert!(profile.findings.iter().any(|f| f.code == "quickOnly"));
        for plan in &profile.modes {
            if plan.mode == CoolingMode::Full {
                continue;
            }
            for setting in &plan.groups {
                let GroupSetting::Curve { points, .. } = setting else {
                    panic!("{:?} leaves a group without a curve", plan.mode);
                };
                assert!(points.last().unwrap().1 >= 99.5, "{points:?}");
            }
        }
    }
}

#[test]
fn a_microphone_that_is_no_use_costs_the_run_only_its_sound() {
    for (mic, why) in [
        (Mic::Flat, MicRejection::NoDifference),
        (Mic::Silent, MicRejection::Unavailable),
    ] {
        let mut harness = Harness::quick(Truth::three_groups(), false, true);
        harness.mic = mic;
        let record = completed(&mut harness);
        assert!(record.sound.is_none());
        assert_eq!(record.heat.mic_rejected, Some(why));
        assert_eq!(record.heat.points.len(), 3);
    }
}

#[test]
fn a_group_whose_fans_stop_is_never_slowed_that_far_again() {
    let mut harness = Harness::quick(Truth::three_groups(), false, true);
    harness.stall[1] = (20, 25);
    let record = completed(&mut harness);
    assert_eq!(record.heat.groups[1].stalled_at, Some(11));
    let profile = build_profile(record.heat);
    assert_eq!(profile.groups[1].min_percent, 30);
    let listened = harness
        .commands
        .iter()
        .zip(&harness.statuses)
        .filter(|(_, status)| status.phase == Some(TuningPhase::Sound));
    for (command, _) in listened {
        if let FanCommand::Each(fans) = command {
            assert!(fans[1][0] >= 30, "{fans:?}");
        }
    }
}

#[test]
fn heat_near_the_limit_ends_the_load_and_keeps_what_was_measured() {
    let mut truth = Truth::three_groups();
    truth.cpu_side = vec![12.0, 6.0, 6.0];
    let mut harness = Harness::quick(truth, false, false);
    let record = completed(&mut harness);
    let last = record.heat.points.last().unwrap();
    assert!(last.limit_reached, "{:?}", record.heat.points);
    assert!(held_at_full(&harness) >= COOL_HOLD_SECONDS);
    let hottest = harness
        .statuses
        .iter()
        .filter_map(|status| status.readings.cpu_c)
        .fold(0.0, f32::max);
    assert!(hottest < hard_limit(TempSensor::Cpu), "{hottest}");
}

#[test]
fn a_silent_app_or_a_lost_reading_under_load_holds_the_fans_at_full() {
    let mut silent = Harness::quick(Truth::three_groups(), false, false);
    silent.app_silent_from = Some(200.0);
    assert_eq!(aborted(&mut silent), AbortReason::AppSilent);
    let mut blind = Harness::quick(Truth::three_groups(), false, false);
    blind.sensor_gap = Some((TempSensor::Cpu, 200.0, LIMIT));
    assert_eq!(
        aborted(&mut blind),
        AbortReason::SensorLost(TempSensor::Cpu)
    );
    // One is back to cool soon, the other cannot tell.
    let known = held_at_full(&silent);
    assert!(
        (COOL_HOLD_SECONDS..COOLDOWN_MAX_SECONDS).contains(&known),
        "{known}"
    );
    assert!(held_at_full(&blind) >= COOLDOWN_MAX_SECONDS - 1.0);
}

#[test]
fn giving_up_while_a_hot_pc_cools_neither_frees_the_fans_nor_loses_the_run() {
    let mut truth = Truth::three_groups();
    truth.cpu_side = vec![12.0, 6.0, 6.0];
    let mut probe = Harness::quick(truth.clone(), false, false);
    completed(&mut probe);
    let mut harness = Harness::quick(truth, false, false);
    harness.cancel_at = Some(probe.now - 40.0);
    let record = completed(&mut harness);
    assert!(record.heat.points.last().unwrap().limit_reached);
    assert!(held_at_full(&harness) >= COOL_HOLD_SECONDS);
    let cooling = harness
        .statuses
        .iter()
        .filter(|status| status.phase == Some(TuningPhase::Cooldown))
        .filter_map(|status| status.eta_seconds);
    let left: Vec<u32> = cooling.collect();
    assert_eq!(left.first(), Some(&(COOLDOWN_MAX_SECONDS as u32)));
    assert!(left.windows(2).all(|pair| pair[1] < pair[0]), "{left:?}");
}

#[test]
fn one_report_that_reads_zero_is_not_a_stopped_fan() {
    // While at rest at full speed, and as the slowest speed settles.
    let mut settled = Harness::quick(Truth::three_groups(), false, false);
    completed(&mut settled);
    let load = settled
        .statuses
        .iter()
        .position(|status| status.wants_cpu_load)
        .unwrap() as f64;
    for (from, to) in [(58.0, 60.5), (load - 5.0, load + 1.0)] {
        let mut harness = Harness::quick(Truth::three_groups(), false, false);
        harness.blink = Some((1, from, to));
        let record = completed(&mut harness);
        let least = build_profile(record.heat).groups[1].min_percent;
        assert_eq!(least, 11, "zero from {from} s to {to} s");
    }
}

#[test]
fn cancelling_before_the_load_gives_the_fans_back_at_once() {
    let mut harness = Harness::quick(Truth::three_groups(), false, true);
    harness.cancel_at = Some(100.0);
    assert_eq!(aborted(&mut harness), AbortReason::Cancelled);
    assert!(harness.now < 104.0, "{}", harness.now);
}

#[test]
fn a_pc_that_cools_as_before_is_told_from_one_that_does_not() {
    let full = full_test(Truth::three_groups());
    let same = completed(&mut Harness::quick(Truth::three_groups(), false, false));
    let mut dusty = Truth::three_groups();
    dusty.cpu_gap = 45.0;
    let worse = completed(&mut Harness::quick(dusty, false, false));
    let codes = |quick: &QuickRecord| {
        let mut record = full.clone();
        check_up(&mut record, &quick.heat);
        let profile = build_profile(record);
        let told = |code: &str| profile.findings.iter().any(|f| f.code == code);
        (told("coolsTheSame"), told("coolsWorse"), told("quickOnly"))
    };
    assert_eq!(codes(&same), (true, false, false));
    assert_eq!(codes(&worse), (false, true, false));
}

#[test]
fn a_check_up_changes_no_mode_of_a_pc_that_is_as_it_was() {
    let full = full_test(Truth::three_groups());
    let quick = completed(&mut Harness::quick(Truth::three_groups(), false, false));
    let mut checked = full.clone();
    check_up(&mut checked, &quick.heat);
    assert_eq!(build_profile(checked).modes, build_profile(full).modes);
}

#[test]
fn a_check_up_raises_a_slowest_speed_that_stopped_working() {
    let full = full_test(Truth::three_groups());
    assert_eq!(build_profile(full.clone()).groups[0].min_percent, 11);
    let mut harness = Harness::quick(Truth::three_groups(), false, false);
    harness.stall[0] = (15, 18);
    let quick = completed(&mut harness);
    let mut checked = full;
    check_up(&mut checked, &quick.heat);
    let raised = build_profile(checked).groups[0].min_percent;
    assert!(raised > 15, "{raised}");
}

#[test]
fn a_seed_from_the_full_test_sets_the_slowest_speed_tried() {
    let mut full = full_test(Truth::three_groups());
    for step in &mut full.groups[0].sweep {
        if step.pwm_percent < 25 {
            step.rpm = vec![0; 3];
        }
    }
    full.cpu_load_threads = 8;
    let mut harness = Harness::quick(Truth::three_groups(), false, false);
    let run = harness.quick.take().unwrap();
    let (groups, available) = (run.groups.clone(), run.available.clone());
    harness.quick = QuickRun::new(7, 1, groups, available, false, None, Some(&full)).ok();
    let record = completed(&mut harness);
    assert_eq!(record.heat.cpu_load_threads, 8);
    let loaded = harness.statuses.iter().filter(|s| s.wants_cpu_load);
    assert!(loaded
        .map(|s| s.cpu_load_threads)
        .all(|threads| threads == 8));
    let slowest = |group: usize| {
        let sweep = &record.heat.groups[group].sweep;
        sweep.iter().map(|step| step.pwm_percent).min().unwrap()
    };
    assert_eq!((slowest(0), slowest(1)), (25, 11));
}

#[test]
fn a_limit_the_full_test_did_not_meet_is_told_and_bars_that_speed() {
    let full = full_test(Truth::three_groups());
    let mut choked = Truth::three_groups();
    choked.cpu_side = vec![12.0, 6.0, 6.0];
    let quick = completed(&mut Harness::quick(choked, false, false));
    let hot = quick.heat.points.last().unwrap().speeds.clone();
    let mut checked = full;
    check_up(&mut checked, &quick.heat);
    let profile = build_profile(checked);
    let told = |code: &str| profile.findings.iter().any(|f| f.code == code);
    assert!(told("hotSinceFullTest") && !told("coolsTheSame"));
    let barred = |p: &SteadyPoint| p.speeds == hot && p.limit_reached;
    assert!(profile.points.iter().any(barred));
}

#[test]
fn a_fan_that_died_is_named_and_does_not_push_its_group_to_full() {
    let full = full_test(Truth::three_groups());
    let mut harness = Harness::quick(Truth::three_groups(), false, false);
    harness.dead_fan = Some(2);
    let quick = completed(&mut harness);
    let mut checked = full;
    check_up(&mut checked, &quick.heat);
    let profile = build_profile(checked);
    assert!(profile.findings.iter().any(|f| f.code == "fanDead"));
    assert_eq!(profile.groups[2].min_percent, 11);
}

#[test]
fn modes_without_a_usable_point_still_protect_the_pc() {
    let mut truth = Truth::three_groups();
    truth.cpu_base = 60.0;
    let record = completed(&mut Harness::quick(truth, false, false));
    let profile = build_profile(record.heat);
    for plan in profile.modes.iter().filter(|p| p.mode != CoolingMode::Full) {
        for setting in &plan.groups {
            let GroupSetting::Curve { points, .. } = setting else {
                panic!("{:?}: {setting:?}", plan.mode);
            };
            assert!(interpolate(points, 90.0) >= 99.5, "{points:?}");
        }
    }
}

#[test]
fn a_cpu_that_holds_itself_back_still_gets_modes_that_cool_it() {
    let mut truth = Truth::three_groups();
    truth.cpu_gap = 60.0;
    truth.cpu_side = vec![3.0, 2.0, 0.5];
    let mut harness = Harness::quick(truth, false, false);
    harness.cpu_limit = Some(85.0);
    let record = completed(&mut harness);
    let profile = build_profile(record.heat);
    let limit = profile.cpu_limit.expect("a CPU at its limit");
    assert!((limit - 85.0).abs() < 1.0, "{limit}");
    let at = |mode: CoolingMode, celsius: f32| {
        let plan = profile.modes.iter().find(|plan| plan.mode == mode).unwrap();
        match &plan.groups[0] {
            GroupSetting::Curve { points, .. } => interpolate(points, celsius),
            other => panic!("{mode:?} has no curve: {other:?}"),
        }
    };
    let modes = [
        CoolingMode::Quiet,
        CoolingMode::Normal,
        CoolingMode::Performance,
    ];
    for mode in modes {
        assert!(at(mode, 80.0) >= 60.0, "{mode:?}: {}", at(mode, 80.0));
        assert!(at(mode, 90.0) >= 99.5, "{mode:?}: {}", at(mode, 90.0));
    }
    assert!(at(CoolingMode::Quiet, 65.0) < at(CoolingMode::Performance, 65.0));
}
