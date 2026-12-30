use super::*;
use crate::conductor::PumpInfo;
use crate::mode_check::TriedStep;
use crate::profile::{ExtraPoint, PumpPoint};
use lianli_shared::tuning::CoolingMode;
use std::collections::BTreeMap;

const LIMIT: Option<f32> = Some(85.25);

fn point(percent: u8, cpu: f32, watts: f32) -> SteadyPoint {
    SteadyPoint {
        source: Some(HeatSource::Cpu),
        speeds: vec![percent; 3],
        values: BTreeMap::from([(Quantity::Cpu, cpu)]),
        limit_reached: false,
        low_confidence: false,
        power_w: Some(watts),
        blocked: false,
        extras: BTreeMap::new(),
        at_s: None,
        load_threads: None,
    }
}

fn medium(kind: ExtraKind, percent: u8, cpu: f32, watts: f32) -> ExtraPoint {
    ExtraPoint {
        kind,
        point: SteadyPoint {
            load_threads: Some(4),
            ..point(percent, cpu, watts)
        },
        pump_percent: None,
    }
}

fn record(full: &[(u8, f32, f32)], medium_load: &[(u8, f32, f32)]) -> RunRecord {
    let mut record = RunRecord::empty();
    let points = full.iter();
    record.points = points.map(|(p, cpu, w)| point(*p, *cpu, *w)).collect();
    let extras = medium_load.iter();
    record.extra_points = extras
        .map(|(p, cpu, w)| medium(ExtraKind::MediumLoad, *p, *cpu, *w))
        .collect();
    record
}

fn pump_part(slowed: &[(u8, f32, f32)]) -> RunRecord {
    let mut part = record(&[(60, 78.4, 127.2)], &[]);
    part.pump = Some(PumpInfo {
        device_id: "hid:0416:7398:1".into(),
        min_rpm: 2200,
        max_rpm: 3800,
    });
    part.pump_points = slowed
        .iter()
        .map(|(percent, cpu, watts)| PumpPoint {
            percent: *percent,
            rpm: None,
            idle: false,
            values: BTreeMap::from([(Quantity::Cpu, *cpu)]),
            gap: None,
            power_w: Some(*watts),
            limit_reached: false,
            low_confidence: false,
        })
        .collect();
    part.extra_points = vec![medium(ExtraKind::PumpMediumLoad, 60, 61.5, 64.6)];
    part
}

fn tried(steps: &[(CheckedLoad, u8, f32, f32)]) -> TriedModes {
    TriedModes {
        created_unix: 0,
        groups: Vec::new(),
        plans: Vec::new(),
        steps: steps
            .iter()
            .map(|(load, percent, cpu_c, watts)| TriedStep {
                mode: Some(CoolingMode::Quiet),
                load: *load,
                speeds: vec![*percent; 3],
                pump_percent: Some(*percent),
                cpu_c: *cpu_c,
                power_w: Some(*watts),
                level_db: None,
                at_s: 0.0,
                limit_reached: false,
                unsure: false,
            })
            .collect(),
        quietest_db: None,
    }
}

fn told(parts: LoadedParts<'_>) -> Vec<(String, TuningPart, String, String)> {
    let findings = disturbed(parts, LIMIT).into_iter();
    findings
        .map(|finding| {
            let of = |name: &str| finding.ui.params[name].clone();
            (finding.code, finding.part.unwrap(), of("low"), of("high"))
        })
        .collect()
}

#[test]
fn a_program_that_stops_between_two_parts_is_told_for_the_parts_it_ran_in() {
    let fans = record(
        &[(100, 77.1, 127.3), (30, 83.5, 128.6), (60, 79.0, 127.0)],
        &[(100, 62.4, 73.0), (60, 63.5, 71.9), (30, 67.2, 72.6)],
    );
    let pump = pump_part(&[(50, 84.8, 136.9), (0, 85.2, 136.2)]);
    let modes = tried(&[
        (CheckedLoad::Full, 100, 81.1, 136.2),
        (CheckedLoad::Full, 85, 82.1, 136.9),
        (CheckedLoad::Medium, 44, 63.2, 64.7),
        (CheckedLoad::Medium, 65, 61.9, 64.5),
    ]);
    let told = told(LoadedParts {
        fans_cpu: Some(&fans),
        pump: Some(&pump),
        modes: Some(&modes),
    });
    let expected = [
        ("loadHigher", TuningPart::FansCpu, "65", "73"),
        ("loadUnsteady", TuningPart::Pump, "127", "137"),
    ];
    let expected =
        expected.map(|(code, part, low, high)| (code.into(), part, low.into(), high.into()));
    assert_eq!(told, expected);
}

#[test]
fn a_program_that_starts_during_a_medium_load_is_told() {
    let modes = tried(&[
        (CheckedLoad::Medium, 44, 71.4, 64.5),
        (CheckedLoad::Medium, 52, 73.9, 69.1),
    ]);
    let told = told(LoadedParts {
        modes: Some(&modes),
        ..Default::default()
    });
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "loadUnsteady");
}

#[test]
fn a_cpu_at_its_limit_that_draws_less_with_slower_fans_is_not_disturbed() {
    let fans = record(
        &[(100, 85.2, 134.4), (30, 85.3, 120.0), (11, 85.3, 98.0)],
        &[(100, 62.0, 64.0), (30, 67.0, 65.5)],
    );
    let pump = {
        let mut part = pump_part(&[(0, 85.2, 124.0)]);
        part.points = vec![point(60, 85.1, 134.0)];
        part
    };
    let told = told(LoadedParts {
        fans_cpu: Some(&fans),
        pump: Some(&pump),
        modes: None,
    });
    assert!(told.is_empty(), "{told:?}");
}

#[test]
fn points_that_were_cut_short_or_never_settled_say_nothing() {
    let mut fans = record(&[(100, 70.0, 130.0), (30, 72.0, 110.0)], &[]);
    fans.points[1].limit_reached = true;
    let mut modes = tried(&[
        (CheckedLoad::Medium, 44, 60.0, 64.0),
        (CheckedLoad::Medium, 52, 61.0, 80.0),
    ]);
    modes.steps[1].unsure = true;
    let told = told(LoadedParts {
        fans_cpu: Some(&fans),
        pump: None,
        modes: Some(&modes),
    });
    assert!(told.is_empty(), "{told:?}");
}
