use crate::limits::{
    ceiling, lead_degrees, most_lost_power, protection_floor, pump_allowance, response_start,
    soft_limit, weight, GPU_FAN_DEGREES_PER_PERCENT, LIMIT_CURVE_TOP_BELOW, LIMIT_GUARD_ABOVE,
    LIMIT_PLATEAU_ABOVE, LOST_POWER_DEGREES_PER_PERCENT, PUMP_GRID_PERCENT, PUMP_HOLD_DEGREES,
    PUMP_NOTHING_MEASURABLE, RESPONSE_GUARD_ABOVE_LIMIT,
};
use crate::loudness::{slowest_worth_running, unheard_up_to};
use crate::optimize::{
    best_measured, best_speeds_within, heat, predict, predict_at, predict_with_pump, scenarios,
    Plant, SourceModel,
};
use crate::replay::tune;
use crate::thermal::feature;
use lianli_shared::fan::interpolate_curve;
use lianli_shared::fan_response::{CurveResponse, ResponsePreset};
use lianli_shared::tuning::{
    BurstTrace, CoolingMode, CoolingProfile, GroupProfile, GroupSetting, HeatSource, ModePlan,
    PumpProfile, Quantity, Scenario, ScenarioPrediction, TempSensor, ThermalFit,
};

const EFFECT_THRESHOLD: f32 = 1.0;
/// A group this close to the one that cools the CPU most is one it depends on.
const CPU_COOLER_SHARE: f32 = 0.5;
const MERGE_DEGREES: f32 = 1.0;
const MIN_STEP_DEGREES: f32 = 0.5;
const IDLE_FLAT_DEGREES: f32 = 5.0;
const GUARD_RAMP_DEGREES: f32 = 15.0;
/// Percentage points per degree. Steeper curves make fans hunt.
const MAX_SLOPE: f32 = 15.0;
const UNTOUCHED_ASSUMED_PERCENT: f32 = 50.0;
const EQUILIBRIUM_ROUNDS: usize = 40;

/// Loads a CPU-side curve is built from, as `(cpu, gpu)` on top of idle.
const CPU_LOADS: [(f32, f32); 5] = [(0.0, 0.0), (0.25, 0.0), (0.5, 0.0), (0.75, 0.0), (1.0, 0.0)];
/// Loads a graphics-side curve is built from.
const GPU_LOADS: [(f32, f32); 4] = [(0.0, 0.0), (0.0, 0.5), (0.0, 1.0), (0.5, 1.0)];

/// Degrees a group costs when slowed from full speed to its minimum, on the
/// CPU side and on the graphics card.
pub fn group_effect(plant: &Plant, group: usize) -> (f32, f32) {
    let slow = feature(plant.rpm_ratio(group, plant.groups[group].min_percent));
    let sensitivity = |fit: &Option<crate::thermal::Fit>| {
        fit.as_ref()
            .and_then(|fit| fit.sensitivity.get(group))
            .copied()
            .unwrap_or(0.0)
    };
    let models: Vec<&SourceModel> = std::iter::once(&plant.cpu)
        .chain(plant.gpu.as_ref())
        .collect();
    let side: f32 = models.iter().map(|model| sensitivity(&model.side)).sum();
    let card: f32 = models
        .iter()
        .map(|model| {
            sensitivity(&model.gpu_temp) + GPU_FAN_DEGREES_PER_PERCENT * sensitivity(&model.gpu_fan)
        })
        .sum();
    (side * slow, card * slow)
}

/// Turns operating points into a curve the fan controller can follow:
/// rising, never steep enough to make fans hunt, clear of hum bands, and at
/// full speed by the ceiling.
pub fn shape_curve(points: Vec<(f32, f32)>, ceiling: f32, hum: &[(u8, u8)]) -> Vec<(f32, f32)> {
    shape(points, (ceiling, 100.0), hum)
}

fn tenth_below(celsius: f32) -> f32 {
    (celsius * 10.0).floor() / 10.0
}

/// Where a curve following a CPU that holds itself at `limit` stops holding
/// its full-load speed, and where it reaches full speed.
fn limit_guard(limit: f32) -> (f32, f32) {
    let latest = soft_limit(TempSensor::Cpu);
    let full_at = tenth_below((limit + LIMIT_GUARD_ABOVE).min(latest));
    let hold_to = tenth_below(limit + LIMIT_PLATEAU_ABOVE).min(full_at - 1.0);
    (hold_to, full_at)
}

/// As [`shape_curve`], for a CPU that holds itself at `limit`. Such a CPU
/// sits at its limit under any heavy load, where a faster fan buys power and
/// not a lower temperature, so the curve holds the speed chosen for full
/// load there. It heads for full speed only above the limit, where the CPU
/// is no longer in charge of its own temperature.
pub fn shape_limited_curve(
    points: Vec<(f32, f32)>,
    limit: f32,
    hum: &[(u8, u8)],
) -> Vec<(f32, f32)> {
    let top_at = tenth_below(limit - LIMIT_CURVE_TOP_BELOW);
    let fastest = |from: f32| {
        points
            .iter()
            .filter(|point| point.0 >= from && point.1.is_finite())
            .map(|point| point.1)
            .reduce(f32::max)
    };
    let top_speed = fastest(top_at).or(fastest(f32::MIN)).unwrap_or(100.0);
    let mut curve = shape(points, (top_at, top_speed), hum);
    let (reached, held) = curve.last().copied().unwrap_or((top_at, top_speed));
    let (hold_to, full_at) = limit_guard(limit);
    if hold_to > reached {
        curve.push((hold_to, held));
    }
    curve.push((full_at.max(reached + MIN_STEP_DEGREES), 100.0));
    curve
}

fn shape(points: Vec<(f32, f32)>, top: (f32, f32), hum: &[(u8, u8)]) -> Vec<(f32, f32)> {
    let ceiling = top.0;
    let mut points: Vec<(f32, f32)> = points
        .into_iter()
        .filter(|point| point.0.is_finite() && point.1.is_finite())
        .map(|point| (point.0, point.1.clamp(0.0, 100.0)))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    rise_only(&mut points);

    let mut merged: Vec<(f32, f32)> = Vec::new();
    for point in points {
        match merged.last_mut() {
            Some(last) if point.0 - last.0 < MERGE_DEGREES => last.1 = last.1.max(point.1),
            _ => merged.push(point),
        }
    }
    merged.retain(|point| point.0 < ceiling - MIN_STEP_DEGREES);
    let slowest = merged.first().map(|point| point.1);
    merged.push(top);

    // A steep rise is spread towards lower temperatures, which only ever
    // adds cooling.
    for index in (0..merged.len() - 1).rev() {
        let reach = merged[index + 1].1 - MAX_SLOPE * (merged[index + 1].0 - merged[index].0);
        merged[index].1 = merged[index].1.max(reach);
    }
    if let (Some(first), Some(slowest)) = (merged.first().copied(), slowest) {
        if first.1 > slowest {
            merged.insert(0, (first.0 - (first.1 - slowest) / MAX_SLOPE, slowest));
        }
    }

    let mut stepped: Vec<(f32, f32)> = Vec::new();
    for point in merged {
        let band = hum
            .iter()
            .find(|(low, high)| point.1 > f32::from(*low) && point.1 < f32::from(*high));
        match band {
            Some((low, high)) => {
                stepped.push((point.0, f32::from(*low)));
                stepped.push((point.0 + MERGE_DEGREES, f32::from(*high)));
            }
            None => stepped.push(point),
        }
    }
    stepped.sort_by(|a, b| a.0.total_cmp(&b.0));
    rise_only(&mut stepped);
    for index in 1..stepped.len() {
        if stepped[index].0 < stepped[index - 1].0 + MIN_STEP_DEGREES {
            stepped[index].0 = stepped[index - 1].0 + MIN_STEP_DEGREES;
        }
    }
    if let Some(guard) = stepped.last_mut().filter(|_| top.1 >= 100.0) {
        *guard = (guard.0.max(ceiling), 100.0);
    }

    if let Some(first) = stepped.first().copied() {
        if stepped.len() > 1 {
            stepped.insert(0, ((first.0 - IDLE_FLAT_DEGREES).max(1.0), first.1));
        }
    }
    stepped
        .into_iter()
        .map(|point| ((point.0 * 10.0).round() / 10.0, point.1.round()))
        .collect()
}

fn rise_only(points: &mut [(f32, f32)]) {
    let mut highest = 0.0f32;
    for point in points {
        highest = highest.max(point.1);
        point.1 = highest;
    }
}

fn driving_sensor(plant: &Plant, group: usize) -> Option<TempSensor> {
    let (side, card) = group_effect(plant, group);
    if side.max(card) < EFFECT_THRESHOLD {
        return None;
    }
    match plant.cpu_curve_sensor() {
        Some(sensor) if side >= card => Some(sensor),
        _ => plant
            .gpu
            .as_ref()
            .map(|_| TempSensor::Gpu)
            .or(plant.cpu_curve_sensor()),
    }
}

// One sensor drives each group, so its curve is built from the loads that
// sensor actually reports: CPU loads for the liquid, graphics loads for the card.
fn curve_points(
    plant: &Plant,
    group: usize,
    sensor: TempSensor,
    weight: f32,
    most_lost: Option<f32>,
    lead: f32,
) -> Vec<(f32, f32)> {
    let loads: &[(f32, f32)] = if sensor == TempSensor::Gpu {
        &GPU_LOADS
    } else {
        &CPU_LOADS
    };
    let predicted: Vec<(f32, f32)> = loads
        .iter()
        .filter_map(|load| {
            let speeds = best_speeds_within(plant, *load, weight, most_lost);
            let prediction = predict_at(plant, *load, &speeds);
            let celsius = *prediction.temps.get(&sensor)?;
            Some((celsius - lead, f32::from(speeds[group])))
        })
        .collect();
    if sensor != TempSensor::Cpu {
        return predicted;
    }
    // What was read at a load only ever speeds a curve up there. Where the
    // prediction asks for more, it has the full load in view. It is where the
    // CPU settles with those fans, so no lead belongs to it.
    let measured: Vec<(f32, f32)> = plant
        .loads
        .iter()
        .filter_map(|load| best_measured(plant, load, weight))
        .map(|(celsius, speeds)| {
            let asked = interpolate_curve(&predicted, celsius);
            (celsius, f32::from(speeds[group]).max(asked))
        })
        .collect();
    if predicted.is_empty() {
        return predicted;
    }
    predicted.into_iter().chain(measured).collect()
}

// Where each scenario settles once the curves are in charge: speeds follow
// temperatures, which follow speeds.
fn settle_under(
    plant: &Plant,
    settings: &[GroupSetting],
    pump: Option<&GroupSetting>,
    scenario: Scenario,
) -> ScenarioPrediction {
    let mut pump_speed = 100.0f32;
    let mut speeds: Vec<f32> = plant
        .groups
        .iter()
        .map(|group| f32::from(group.min_percent))
        .collect();
    let rounded = |speeds: &[f32]| -> Vec<u8> {
        speeds
            .iter()
            .map(|speed| speed.round().clamp(0.0, 100.0) as u8)
            .collect()
    };
    for _ in 0..EQUILIBRIUM_ROUNDS {
        let prediction = predict_with_pump(plant, heat(scenario), &rounded(&speeds), pump_speed);
        let pump_target = match pump {
            Some(GroupSetting::Curve { sensor, points }) => prediction
                .temps
                .get(sensor)
                .map_or(100.0, |temp| interpolate_curve(points, *temp)),
            Some(GroupSetting::Constant { percent }) => f32::from(*percent),
            _ => 100.0,
        };
        pump_speed = (pump_speed + pump_target.clamp(0.0, 100.0)) / 2.0;
        for (group, setting) in settings.iter().enumerate() {
            let floor = f32::from(plant.groups[group].min_percent);
            let target = match setting {
                GroupSetting::Curve { sensor, points } => prediction
                    .temps
                    .get(sensor)
                    .map_or(100.0, |temp| interpolate_curve(points, *temp)),
                GroupSetting::Constant { percent } => f32::from(*percent),
                GroupSetting::Untouched => UNTOUCHED_ASSUMED_PERCENT,
            };
            speeds[group] = (speeds[group] + target.clamp(floor, 100.0)) / 2.0;
        }
    }
    let prediction = predict_with_pump(plant, heat(scenario), &rounded(&speeds), pump_speed);
    ScenarioPrediction {
        scenario,
        loudness_db: prediction.loudness_db,
        temps: prediction.temps,
        lost_power_percent: plant.cpu_limit.map(|_| prediction.lost_power_percent),
        pump_percent: pump.map(|_| pump_speed.round() as u8),
    }
}

pub fn build_mode(
    plant: &Plant,
    groups: &[GroupProfile],
    mode: CoolingMode,
    gpu_phase_ran: bool,
) -> ModePlan {
    let slowest: Vec<u8> = plant
        .groups
        .iter()
        .enumerate()
        .map(|(index, model)| {
            groups.get(index).map_or(model.min_percent, |profile| {
                slowest_worth_running(profile, plant.floor_power)
            })
        })
        .collect();
    let settings: Vec<GroupSetting> = (0..plant.groups.len())
        .map(|group| {
            let Some(weight) = weight(mode) else {
                return GroupSetting::Constant { percent: 100 };
            };
            let Some(sensor) = driving_sensor(plant, group) else {
                return if gpu_phase_ran {
                    guard_ramp(plant, slowest[group])
                } else {
                    GroupSetting::Untouched
                };
            };
            let lead = lead_degrees(mode);
            let mut points =
                curve_points(plant, group, sensor, weight, most_lost_power(mode), lead);
            let min = slowest[group];
            let unheard = groups
                .get(group)
                .and_then(|profile| unheard_up_to(profile, plant.floor_power));
            let Some(idle) = points.first_mut() else {
                return GroupSetting::Untouched;
            };
            if unheard.is_some_and(|unheard| idle.1 <= f32::from(unheard)) {
                idle.1 = f32::from(min);
            }
            let hum: Vec<(u8, u8)> = groups
                .get(group)
                .map(|profile| {
                    profile
                        .hum_bands
                        .iter()
                        .map(|band| (band.low_percent, band.high_percent))
                        .collect()
                })
                .unwrap_or_default();
            let points = match plant.cpu_limit {
                Some(limit) if sensor == TempSensor::Cpu => {
                    shape_limited_curve(points, limit, &hum)
                }
                _ => shape_curve(points, ceiling(sensor), &hum),
            };
            let early = if sensor == TempSensor::Cpu { lead } else { 0.0 };
            let points = protected_early(&points, sensor, min, early);
            GroupSetting::Curve { sensor, points }
        })
        .collect();
    let pump = pump_setting(plant, mode);
    let predictions = scenarios(plant)
        .into_iter()
        .map(|scenario| settle_under(plant, &settings, pump.as_ref(), scenario))
        .collect();
    ModePlan {
        mode,
        groups: settings,
        pump,
        predictions,
        response: None,
        response_figures: None,
        group_responses: Vec::new(),
        pump_response: None,
        also: Vec::new(),
    }
}

/// The groups the CPU depends on, which must follow it: those on its radiator
/// where the owner said so, and otherwise those that did the most for it in
/// the test. With neither known, every group counts.
pub fn cpu_coolers(profile: &CoolingProfile, on_radiator: &[bool]) -> Vec<bool> {
    let groups = profile.groups.len();
    if on_radiator.len() == groups && on_radiator.contains(&true) {
        return on_radiator.to_vec();
    }
    let strongest = |fit: &&ThermalFit| fit.sensitivity.iter().copied().fold(0.0, f32::max);
    profile
        .fits
        .iter()
        .filter(|fit| fit.source == HeatSource::Cpu && fit.sensitivity.len() == groups)
        .filter(|fit| matches!(fit.quantity, Quantity::Cpu | Quantity::Liquid))
        .max_by(|a, b| strongest(a).total_cmp(&strongest(b)))
        .filter(|fit| strongest(fit) > 0.0)
        .map_or(vec![true; groups], |fit| {
            let most = strongest(&fit);
            fit.sensitivity
                .iter()
                .map(|effect| *effect >= CPU_COOLER_SHARE * most)
                .collect()
        })
}

/// Where every curve on this sensor must have reached full speed.
pub fn full_speed_at(profile: &CoolingProfile, sensor: TempSensor) -> f32 {
    match profile.cpu_limit {
        Some(limit) if sensor == TempSensor::Cpu => limit_guard(limit).1,
        _ => ceiling(sensor),
    }
}

/// Protection and nothing else, for a group the CPU gained nothing from.
pub fn bare_curve(profile: &CoolingProfile, min_percent: u8) -> GroupSetting {
    let min = f32::from(min_percent);
    let full_at = full_speed_at(profile, TempSensor::Cpu);
    let bare = [(50.0, min), (full_at - 5.0, min), (full_at, 100.0)];
    GroupSetting::Curve {
        sensor: TempSensor::Cpu,
        points: protected(&bare, TempSensor::Cpu, min_percent),
    }
}

/// The curve with every part of it that runs below the protection floor
/// raised to it. A curve already above the floor comes back unchanged.
pub fn protected(points: &[(f32, f32)], sensor: TempSensor, min_percent: u8) -> Vec<(f32, f32)> {
    protected_early(points, sensor, min_percent, 0.0)
}

/// As [`protected`], with the floor reached so many degrees sooner.
fn protected_early(
    points: &[(f32, f32)],
    sensor: TempSensor,
    min_percent: u8,
    lead: f32,
) -> Vec<(f32, f32)> {
    let min = f32::from(min_percent);
    let (from, knots) = protection_floor(sensor);
    let floor: Vec<(f32, f32)> = std::iter::once((from - lead, min))
        .chain(
            knots
                .into_iter()
                .map(|(celsius, percent)| (celsius - lead, percent.max(min))),
        )
        .collect();
    let short_by =
        |celsius: f32| interpolate_curve(&floor, celsius) - interpolate_curve(points, celsius);
    let mut temps: Vec<f32> = points.iter().chain(&floor).map(|point| point.0).collect();
    temps.sort_by(f32::total_cmp);
    temps.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    if points.is_empty() || temps.iter().all(|celsius| short_by(*celsius) <= 0.01) {
        return points.to_vec();
    }
    // Where the two lines cross, so the raised curve bends there and not at
    // the nearest point.
    let crossings: Vec<f32> = temps
        .windows(2)
        .filter_map(|pair| {
            let (before, after) = (short_by(pair[0]), short_by(pair[1]));
            (before * after < 0.0)
                .then(|| pair[0] + (pair[1] - pair[0]) * before / (before - after))
        })
        .collect();
    temps.extend(crossings);
    temps.sort_by(f32::total_cmp);
    temps.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    temps
        .into_iter()
        .map(|celsius| {
            let own = interpolate_curve(points, celsius);
            (celsius, own.max(interpolate_curve(&floor, celsius)))
        })
        .collect()
}

/// The same floor for a pump. Its percent spans only the speeds it can run
/// at, so the floor is held against its share of full speed instead.
pub fn pump_protected(
    points: &[(f32, f32)],
    sensor: TempSensor,
    pump: &PumpProfile,
) -> Vec<(f32, f32)> {
    let slowest = 100.0 * f32::from(pump.min_rpm) / f32::from(pump.max_rpm.max(1));
    let span = 100.0 - slowest;
    if span <= 0.0 {
        return points.to_vec();
    }
    let share = |percent: f32| slowest + percent / 100.0 * span;
    let shares: Vec<(f32, f32)> = points
        .iter()
        .map(|point| (point.0, share(point.1)))
        .collect();
    let raised = protected(&shares, sensor, slowest.floor() as u8);
    if raised == shares {
        return points.to_vec();
    }
    raised
        .into_iter()
        .map(|(celsius, percent)| {
            let own = 100.0 * (percent - slowest) / span;
            (celsius, own.clamp(0.0, 100.0))
        })
        .collect()
}

fn starting_response(start: ResponsePreset, cpu_limit: Option<f32>) -> CurveResponse {
    CurveResponse {
        guard_celsius: cpu_limit.map(|limit| limit + RESPONSE_GUARD_ABOVE_LIMIT),
        ..start.response()
    }
}

/// Gives a mode the response its CPU curves run with: chosen on the burst
/// trace where there is one, against the curve whose speed moves the most.
pub fn tune_response(plan: &mut ModePlan, cpu_limit: Option<f32>, trace: Option<&BurstTrace>) {
    let Some((start, deadline_s)) = response_start(plan.mode) else {
        return;
    };
    let starting = starting_response(start, cpu_limit);
    plan.response = Some(starting);
    let span = |points: &[(f32, f32)]| {
        let speeds = points.iter().map(|point| point.1);
        speeds.clone().fold(f32::MIN, f32::max) - speeds.fold(f32::MAX, f32::min)
    };
    let widest = plan
        .groups
        .iter()
        .filter_map(|setting| match setting {
            GroupSetting::Curve {
                sensor: TempSensor::Cpu,
                points,
            } => Some(points),
            _ => None,
        })
        .max_by(|a, b| span(a).total_cmp(&span(b)));
    if let (Some(points), Some(trace)) = (widest, trace) {
        let tuned = tune(start, deadline_s, starting.guard_celsius, points, trace);
        // The mode's own guard is kept as given: each curve it lands on fits it again.
        plan.response = Some(CurveResponse {
            guard_celsius: starting.guard_celsius,
            ..tuned.response
        });
        plan.response_figures = Some(tuned.figures);
    }
}

/// The response a mode's curve on this sensor is written with. Only the CPU's
/// reading is spiky enough to be tuned for, so other curves keep the mode's
/// starting values.
pub fn response_for(
    plan: &ModePlan,
    cpu_limit: Option<f32>,
    sensor: TempSensor,
) -> Option<CurveResponse> {
    let (start, _) = response_start(plan.mode)?;
    Some(match sensor {
        TempSensor::Cpu => plan
            .response
            .unwrap_or_else(|| starting_response(start, cpu_limit)),
        _ => start.response(),
    })
}

// Pump noise is not known without a microphone, so this is thrift and not a
// trade: the slowest pump whose cost at full load stays inside what the mode
// allows, and the slowest at idle that costs nothing measurable.
fn pump_setting(plant: &Plant, mode: CoolingMode) -> Option<GroupSetting> {
    let pump = plant.pump.as_ref()?;
    let (Some(weight), Some(allowance)) = (weight(mode), pump_allowance(mode)) else {
        return Some(GroupSetting::Constant { percent: 100 });
    };
    let load = (1.0, 0.0);
    let most_lost = most_lost_power(mode);
    let fans = best_speeds_within(plant, load, weight, most_lost);
    let cost_at = |percent: u8| {
        let prediction = predict_with_pump(plant, load, &fans, f32::from(percent));
        prediction.temp_cost + LOST_POWER_DEGREES_PER_PERCENT * prediction.lost_power_percent
    };
    let felt = |cost: f32| {
        if cost < PUMP_NOTHING_MEASURABLE {
            0.0
        } else {
            cost
        }
    };
    let quiet = |percent: &u8| {
        !pump
            .whine
            .iter()
            .any(|(low, high)| percent > low && percent < high)
    };
    let slowest = pump.unheard_up_to.unwrap_or(0);
    let grid = || {
        (0..=100u8)
            .step_by(PUMP_GRID_PERCENT)
            .filter(move |percent| *percent >= slowest)
            .filter(quiet)
    };
    let at_full_pump = cost_at(100);
    let lost_at =
        |percent: u8| predict_with_pump(plant, load, &fans, f32::from(percent)).lost_power_percent;
    let keeps_power =
        |percent: u8| most_lost.is_none_or(|most| lost_at(percent) - lost_at(100) <= most);
    let loaded = grid()
        .filter(|percent| pump.barred_up_to.is_none_or(|barred| *percent > barred))
        .find(|percent| {
            keeps_power(*percent) && felt(cost_at(*percent) - at_full_pump) <= allowance
        })
        .unwrap_or(100);
    let idle = match pump.idle_cost {
        Some(cost) => grid()
            .find(|percent| cost * (1.0 - f32::from(*percent) / 100.0) < PUMP_NOTHING_MEASURABLE)
            .unwrap_or(100),
        None => loaded,
    }
    .min(loaded);

    let cpu_at = |load: (f32, f32), percent: u8| {
        let fans = best_speeds_within(plant, load, weight, most_lost);
        predict_with_pump(plant, load, &fans, f32::from(percent))
            .temps
            .get(&TempSensor::Cpu)
            .copied()
    };
    let under_load = cpu_at(load, loaded)?;
    let points = vec![
        (cpu_at((0.0, 0.0), idle)?, f32::from(idle)),
        (under_load, f32::from(loaded)),
        (under_load + PUMP_HOLD_DEGREES, f32::from(loaded)),
    ];
    let points = match plant.cpu_limit {
        Some(limit) => shape_limited_curve(points, limit, &pump.whine),
        None => shape_curve(points, ceiling(TempSensor::Cpu), &pump.whine),
    };
    Some(GroupSetting::Curve {
        sensor: TempSensor::Cpu,
        points,
    })
}

// A group that cools nothing measurable runs slow, and still joins in when
// the sensor with the least headroom nears its ceiling.
fn guard_ramp(plant: &Plant, slowest: u8) -> GroupSetting {
    let heaviest = scenarios(plant).pop();
    let full = vec![100u8; plant.groups.len()];
    let slowest = f32::from(slowest);
    // A CPU holding itself at its limit says nothing about what these fans
    // could help with, so another sensor is preferred to it.
    let limited_cpu = plant
        .cpu_limit
        .filter(|_| plant.cpu_curve_sensor() == Some(TempSensor::Cpu));
    let sensor = heaviest.and_then(|scenario| {
        let prediction = predict(plant, scenario, &full);
        plant
            .limiting_sensors()
            .into_iter()
            .filter(|sensor| limited_cpu.is_none() || *sensor != TempSensor::Cpu)
            .filter_map(|sensor| Some((sensor, ceiling(sensor) - prediction.temps.get(&sensor)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(sensor, _)| sensor)
    });
    match (sensor, limited_cpu) {
        (Some(sensor), _) => GroupSetting::Curve {
            sensor,
            points: vec![
                (ceiling(sensor) - GUARD_RAMP_DEGREES, slowest),
                (ceiling(sensor), 100.0),
            ],
        },
        (None, Some(limit)) => {
            let (hold_to, full_at) = limit_guard(limit);
            GroupSetting::Curve {
                sensor: TempSensor::Cpu,
                points: vec![(hold_to, slowest), (full_at, 100.0)],
            }
        }
        (None, None) => GroupSetting::Untouched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimize::testkit::plant;
    use crate::profile::testkit::group_profiles;
    use lianli_shared::tuning::{
        BurstSample, CoolingMode, GroupSetting, LoudnessSource, TempSensor,
    };

    fn monotone(points: &[(f32, f32)]) {
        for pair in points.windows(2) {
            assert!(pair[1].0 > pair[0].0, "{points:?}");
            assert!(pair[1].1 >= pair[0].1, "{points:?}");
        }
    }

    #[test]
    fn a_curve_under_a_limit_near_ninety_is_at_full_speed_by_ninety() {
        for limit in [85.4, 88.2, 89.0, 89.9] {
            let points = shape_limited_curve(vec![(50.0, 20.0), (limit, 40.0)], limit, &[]);
            monotone(&points);
            assert_eq!(
                points.last(),
                Some(&(90.0, 100.0)),
                "limit {limit}: {points:?}"
            );
        }
        let points = shape_limited_curve(vec![(50.0, 20.0), (70.0, 40.0)], 70.0, &[]);
        assert_eq!(points.last(), Some(&(75.0, 100.0)), "{points:?}");
        assert_eq!(lianli_shared::fan::interpolate_curve(&points, 70.5), 40.0);
    }

    #[test]
    fn curve_is_monotone_and_ends_at_guard() {
        let points = shape_curve(
            vec![(40.0, 50.0), (35.0, 30.0), (38.0, 45.0), (60.0, 40.0)],
            80.0,
            &[],
        );
        monotone(&points);
        assert_eq!(points.last(), Some(&(80.0, 100.0)));
        assert_eq!(points[0].1, 30.0);
        assert!(points[0].0 < 35.0);
    }

    #[test]
    fn steep_rise_is_spread_over_lower_temperatures() {
        let points = shape_curve(vec![(30.0, 20.0), (33.0, 20.0), (34.0, 100.0)], 80.0, &[]);
        monotone(&points);
        for pair in points.windows(2) {
            let slope = (pair[1].1 - pair[0].1) / (pair[1].0 - pair[0].0);
            assert!(slope <= 15.5, "{slope} in {points:?}");
        }
        let at = |temp: f32| lianli_shared::fan::interpolate_curve(&points, temp);
        assert!(at(34.0) >= 99.0, "{points:?}");
        assert!(at(30.0) >= 20.0);
        assert!(
            at(27.0) <= 45.0,
            "the ramp should not reach far below where it was needed: {points:?}"
        );
    }

    #[test]
    fn close_points_merge_to_faster() {
        let points = shape_curve(vec![(50.0, 40.0), (50.6, 70.0)], 80.0, &[]);
        monotone(&points);
        assert!(points.iter().all(|point| point.1 != 40.0), "{points:?}");
        assert!(points.iter().any(|point| point.1 == 70.0));
    }

    #[test]
    fn no_point_inside_hum_band() {
        let points = shape_curve(vec![(40.0, 30.0), (50.0, 50.0)], 80.0, &[(45, 55)]);
        monotone(&points);
        assert!(
            points
                .iter()
                .all(|point| point.1 <= 45.0 || point.1 >= 55.0),
            "{points:?}"
        );
        let low = points.iter().position(|point| point.1 == 45.0).unwrap();
        assert_eq!(points[low + 1].1, 55.0);
        assert!(points[low + 1].0 - points[low].0 <= 1.0 + 1e-3);
    }

    #[test]
    fn points_at_or_above_the_ceiling_collapse_into_the_guard() {
        let points = shape_curve(vec![(60.0, 50.0), (82.0, 70.0)], 80.0, &[]);
        monotone(&points);
        assert_eq!(points.last(), Some(&(80.0, 100.0)));
        assert_eq!(points.iter().filter(|point| point.0 >= 79.5).count(), 1);
    }

    fn plan(mode: CoolingMode, groups: Vec<GroupSetting>) -> ModePlan {
        ModePlan {
            mode,
            groups,
            pump: None,
            predictions: Vec::new(),
            response: None,
            response_figures: None,
            group_responses: Vec::new(),
            pump_response: None,
            also: Vec::new(),
        }
    }

    fn curve(sensor: TempSensor, points: &[(f32, f32)]) -> GroupSetting {
        GroupSetting::Curve {
            sensor,
            points: points.to_vec(),
        }
    }

    /// The CPU's reading under a load switched on and off every twenty seconds,
    /// then left on.
    fn bursts() -> BurstTrace {
        let samples = (0..crate::burst::BURST_SECONDS)
            .map(|second| {
                let ask = crate::burst::burst_at(f64::from(second)).unwrap();
                BurstSample {
                    at_s: second as f32,
                    cpu_c: if ask.loaded { 84.0 } else { 50.0 },
                    cpu_w: None,
                    part: ask.part,
                    loaded: ask.loaded,
                }
            })
            .collect();
        BurstTrace { samples }
    }

    #[test]
    fn a_load_measured_hotter_than_predicted_speeds_the_curve_up_there() {
        use lianli_shared::tuning::{LoadStep, MeasuredLoad};
        let mut plant = crate::optimize::testkit::plant();
        plant.cpu_side = Some(TempSensor::Cpu);
        plant.baseline.insert(Quantity::Cpu, 40.0);
        let before = curve_points(&plant, 0, TempSensor::Cpu, 1.0, None, 0.0);
        assert!(before.len() > 2);
        let groups = plant.groups.len();
        let step = |percent: u8, cpu_c: f32| LoadStep {
            speeds: vec![percent; groups],
            cpu_c,
        };
        // Slow fans let it climb far; 60% holds it for little noise.
        plant.loads = vec![MeasuredLoad {
            watts: Some(60.0),
            steps: vec![step(100, 58.0), step(60, 59.0), step(20, 90.0)],
        }];
        let after = curve_points(&plant, 0, TempSensor::Cpu, 0.4, None, 0.0);
        assert_eq!(after.len(), before.len() + 1);
        let (celsius, speed) = *after.last().unwrap();
        assert_eq!(celsius, 59.0);
        assert!(speed >= 60.0, "{speed}");
    }

    #[test]
    fn a_mode_that_leads_reaches_the_protection_floor_sooner() {
        let slow = [(45.0, 11.0), (84.0, 11.0), (90.0, 100.0)];
        let at = |points: &[(f32, f32)], celsius: f32| interpolate_curve(points, celsius);
        let early = protected_early(&slow, TempSensor::Cpu, 11, 8.0);
        let usual = protected(&slow, TempSensor::Cpu, 11);
        assert!(at(&early, 62.0) >= 40.0 && at(&usual, 62.0) < at(&early, 62.0));
        assert!(at(&early, 72.0) >= 60.0);
        for celsius in 40..=95 {
            let celsius = celsius as f32;
            assert!(
                at(&early, celsius) + 0.01 >= at(&usual, celsius),
                "{celsius}"
            );
        }
    }

    #[test]
    fn a_curve_that_is_slow_while_hot_is_raised_to_the_protection_floor() {
        // The Quiet mode of the fifth hardware run, for the radiator group.
        let quiet = [
            (44.6, 11.0),
            (73.3, 11.0),
            (82.2, 11.0),
            (86.2, 11.0),
            (90.0, 100.0),
        ];
        let raised = protected(&quiet, TempSensor::Cpu, 11);
        monotone(&raised);
        let at = |celsius| interpolate_curve(&raised, celsius);
        assert_eq!(at(50.0), 11.0);
        assert_eq!(at(60.0), 11.0);
        assert!((at(70.0) - 40.0).abs() < 0.1, "{raised:?}");
        assert!((at(80.0) - 60.0).abs() < 0.1, "{raised:?}");
        assert!((at(86.0) - 60.0).abs() < 0.1, "{raised:?}");
        assert_eq!(at(90.0), 100.0);
        assert_eq!(protected(&raised, TempSensor::Cpu, 11), raised);
    }

    #[test]
    fn the_floor_lifts_only_the_part_of_a_curve_that_is_below_it() {
        let steep = [(40.0, 30.0), (65.0, 30.0), (75.0, 80.0), (85.0, 100.0)];
        let raised = protected(&steep, TempSensor::Cpu, 20);
        monotone(&raised);
        for tenth in 400..=900 {
            let celsius = tenth as f32 / 10.0;
            let now = interpolate_curve(&raised, celsius);
            let before = interpolate_curve(&steep, celsius);
            let floor = interpolate_curve(&[(60.0, 20.0), (70.0, 40.0), (80.0, 60.0)], celsius);
            assert!(
                (now - before.max(floor)).abs() < 0.6,
                "{now} at {celsius} from {before} over {floor}"
            );
        }
        let fast = vec![(40.0, 70.0), (85.0, 100.0)];
        assert_eq!(protected(&fast, TempSensor::Cpu, 11), fast);
    }

    #[test]
    fn no_built_mode_runs_slow_fans_on_a_hot_sensor() {
        for mode in CoolingMode::ALL {
            let plan = build_mode(&plant(), &group_profiles(), mode, true);
            for setting in &plan.groups {
                let GroupSetting::Curve { sensor, points } = setting else {
                    continue;
                };
                for (celsius, percent) in protection_floor(*sensor).1 {
                    assert!(
                        interpolate_curve(points, celsius) >= percent - 0.1,
                        "{mode:?} on {sensor:?} at {celsius}: {points:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_mode_without_a_trace_gets_its_starting_values_and_a_guard_above_the_cpus_limit() {
        let cpu = curve(TempSensor::Cpu, &[(40.0, 20.0), (90.0, 100.0)]);
        let mut quiet = plan(CoolingMode::Quiet, vec![cpu.clone()]);
        tune_response(&mut quiet, Some(85.25), None);
        assert_eq!(
            quiet.response,
            Some(CurveResponse {
                guard_celsius: Some(87.25),
                ..ResponsePreset::Smooth.response()
            })
        );
        assert_eq!(quiet.response_figures, None);

        let mut performance = plan(CoolingMode::Performance, vec![cpu.clone()]);
        tune_response(&mut performance, None, None);
        assert_eq!(performance.response, Some(ResponsePreset::Fast.response()));

        let mut full = plan(CoolingMode::Full, vec![cpu]);
        tune_response(&mut full, Some(85.25), Some(&bursts()));
        assert_eq!((full.response, full.response_figures), (None, None));
    }

    #[test]
    fn a_mode_is_tuned_on_the_cpu_curve_that_moves_the_most() {
        let flat = curve(TempSensor::Cpu, &[(40.0, 40.0), (90.0, 45.0)]);
        let steep = curve(TempSensor::Cpu, &[(40.0, 20.0), (90.0, 100.0)]);
        let card = curve(TempSensor::Gpu, &[(50.0, 0.0), (83.0, 100.0)]);
        let mut normal = plan(CoolingMode::Normal, vec![flat, card, steep]);
        tune_response(&mut normal, Some(85.25), Some(&bursts()));

        let figures = normal.response_figures.expect("figures from the trace");
        assert!(figures.tuned);
        assert!(
            figures.before_high_percent - figures.before_low_percent > 30,
            "the flat curve was judged: {figures:?}"
        );
        assert!(figures.changes < figures.before_changes, "{figures:?}");
        assert_eq!(normal.response.unwrap().guard_celsius, Some(87.25));
    }

    #[test]
    fn a_mode_with_no_cpu_curve_keeps_its_starting_values_whatever_the_trace() {
        let card = curve(TempSensor::Gpu, &[(50.0, 0.0), (83.0, 100.0)]);
        let mut normal = plan(CoolingMode::Normal, vec![card]);
        tune_response(&mut normal, None, Some(&bursts()));
        assert_eq!(normal.response, Some(ResponsePreset::Balanced.response()));
        assert_eq!(normal.response_figures, None);
    }

    #[test]
    fn a_cpu_curve_gets_the_modes_response_and_any_other_curve_the_starting_values() {
        let tuned = CurveResponse {
            rise_seconds: 30.0,
            guard_celsius: Some(87.25),
            ..ResponsePreset::Smooth.response()
        };
        let mut quiet = plan(CoolingMode::Quiet, Vec::new());
        quiet.response = Some(tuned);
        assert_eq!(
            response_for(&quiet, Some(85.25), TempSensor::Cpu),
            Some(tuned)
        );
        for sensor in [TempSensor::Gpu, TempSensor::Liquid] {
            assert_eq!(
                response_for(&quiet, Some(85.25), sensor),
                Some(ResponsePreset::Smooth.response())
            );
        }
        let full = plan(CoolingMode::Full, Vec::new());
        assert_eq!(response_for(&full, Some(85.25), TempSensor::Cpu), None);
    }

    #[test]
    fn a_mode_saved_before_responses_existed_still_gives_its_curves_one() {
        let normal = plan(CoolingMode::Normal, Vec::new());
        assert_eq!(
            response_for(&normal, Some(85.25), TempSensor::Cpu),
            Some(CurveResponse {
                guard_celsius: Some(87.25),
                ..ResponsePreset::Balanced.response()
            })
        );
        assert_eq!(
            response_for(&normal, None, TempSensor::Cpu),
            Some(ResponsePreset::Balanced.response())
        );
    }

    #[test]
    fn full_mode_is_constant_100() {
        let mode = build_mode(&plant(), &group_profiles(), CoolingMode::Full, true);
        assert!(mode
            .groups
            .iter()
            .all(|group| *group == GroupSetting::Constant { percent: 100 }));
        assert_eq!(mode.predictions.len(), 5);
    }

    #[test]
    fn radiator_group_follows_cpu_side_and_case_group_follows_gpu() {
        let mode = build_mode(&plant(), &group_profiles(), CoolingMode::Normal, true);
        let sensor = |index: usize| match &mode.groups[index] {
            GroupSetting::Curve { sensor, points } => {
                monotone(points);
                Some(*sensor)
            }
            _ => None,
        };
        assert_eq!(sensor(0), Some(TempSensor::Liquid));
        assert_eq!(sensor(1), Some(TempSensor::Gpu));
    }

    #[test]
    fn ineffective_group_gets_guard_ramp_with_gpu_phase() {
        let mode = build_mode(&plant(), &group_profiles(), CoolingMode::Quiet, true);
        let GroupSetting::Curve { points, .. } = &mode.groups[2] else {
            panic!("{:?}", mode.groups[2]);
        };
        assert_eq!(points.first().unwrap().1, 20.0);
        assert_eq!(points.last().unwrap().1, 100.0);
    }

    #[test]
    fn no_mode_runs_a_group_slower_than_it_can_turn_unheard_less_the_margin() {
        let plant = plant();
        let mut groups = group_profiles();
        for group in &mut groups {
            group.loudness = LoudnessSource::Measured;
            for step in &mut group.steps {
                step.measured = true;
                step.excess_power = if step.pwm_percent <= 45 {
                    0.0
                } else {
                    plant.floor_power * 10.0
                };
            }
        }
        for mode in CoolingMode::BUILT {
            for setting in build_mode(&plant, &groups, mode, true).groups {
                let GroupSetting::Curve { points, .. } = setting else {
                    continue;
                };
                assert_eq!(points[0].1, 40.0, "{mode:?}: {points:?}");
                assert!(points.windows(2).all(|pair| pair[1].1 >= pair[0].1));
                assert_eq!(points.last().unwrap().1, 100.0);
            }
        }
    }

    #[test]
    fn only_what_a_microphone_heard_changes_the_idle_speed() {
        let mut plant = plant();
        let mut groups = group_profiles();
        for (model, profile) in plant.groups.iter_mut().zip(&mut groups) {
            for (_, excess) in model.excess.iter_mut().filter(|step| step.0 <= 35.0) {
                *excess = 0.0;
            }
            for step in &mut profile.steps {
                if step.pwm_percent <= 35 {
                    step.excess_power = 0.0;
                }
            }
        }
        let idle = |groups: &[GroupProfile]| {
            let plan = build_mode(&plant, groups, CoolingMode::Quiet, true);
            match &plan.groups[0] {
                GroupSetting::Curve { points, .. } => points[0].1,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(idle(&groups), 35.0);
        for group in &mut groups {
            group.loudness = LoudnessSource::Measured;
            for step in &mut group.steps {
                step.measured = true;
            }
        }
        assert_eq!(idle(&groups), 30.0);
    }

    #[test]
    fn ineffective_group_untouched_without_gpu_phase() {
        let mut plant = plant();
        plant.gpu = None;
        let mode = build_mode(&plant, &group_profiles(), CoolingMode::Quiet, false);
        assert!(matches!(mode.groups[0], GroupSetting::Curve { .. }));
        assert_eq!(mode.groups[2], GroupSetting::Untouched);
        assert_eq!(mode.predictions.len(), 3);
    }

    #[test]
    fn predictions_are_where_the_curves_settle() {
        let plant = plant();
        let mode = build_mode(&plant, &group_profiles(), CoolingMode::Normal, true);
        for prediction in &mode.predictions {
            let speeds: Vec<u8> = mode
                .groups
                .iter()
                .map(|setting| match setting {
                    GroupSetting::Curve { sensor, points } => {
                        lianli_shared::fan::interpolate_curve(points, prediction.temps[sensor])
                            .max(20.0)
                            .round() as u8
                    }
                    _ => panic!("{setting:?}"),
                })
                .collect();
            let settled = crate::optimize::predict(&plant, prediction.scenario, &speeds);
            for (sensor, temp) in &prediction.temps {
                assert!(
                    (settled.temps[sensor] - temp).abs() < 1.0,
                    "{:?} {sensor:?}",
                    prediction.scenario
                );
            }
        }
    }

    #[test]
    fn liquid_curve_ignores_what_the_graphics_card_wants() {
        let plant = plant();
        let mode = build_mode(&plant, &group_profiles(), CoolingMode::Normal, true);
        let GroupSetting::Curve { points, .. } = &mode.groups[0] else {
            panic!();
        };
        let cpu_only = crate::optimize::best_speeds(
            &plant,
            lianli_shared::tuning::Scenario::Light,
            crate::limits::weight(CoolingMode::Normal).unwrap(),
        );
        let light =
            crate::optimize::predict(&plant, lianli_shared::tuning::Scenario::Light, &cpu_only);
        let on_curve =
            lianli_shared::fan::interpolate_curve(points, light.temps[&TempSensor::Liquid]);
        assert!(
            (on_curve - f32::from(cpu_only[0])).abs() <= 16.0,
            "{on_curve} vs {cpu_only:?} in {points:?}"
        );
    }

    #[test]
    fn quiet_curve_is_never_faster_than_performance_at_the_same_temperature() {
        let quiet = build_mode(&plant(), &group_profiles(), CoolingMode::Quiet, true);
        let performance = build_mode(&plant(), &group_profiles(), CoolingMode::Performance, true);
        let (GroupSetting::Curve { points: q, .. }, GroupSetting::Curve { points: p, .. }) =
            (&quiet.groups[0], &performance.groups[0])
        else {
            panic!();
        };
        for temp in [30.0, 33.0, 36.0, 39.0, 42.0] {
            let at = |curve: &[(f32, f32)]| lianli_shared::fan::interpolate_curve(curve, temp);
            assert!(at(q) <= at(p) + 0.5, "{temp}: {q:?} {p:?}");
        }
    }
}
