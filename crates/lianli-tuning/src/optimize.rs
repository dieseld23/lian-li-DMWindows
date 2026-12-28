use crate::limits::{
    ceiling, CEILING_MARGIN, GPU_FAN_DEGREES_PER_PERCENT, LOST_POWER_DEGREES_PER_PERCENT,
};
use crate::loudness::total_db_over_floor;
use crate::sweep::interpolate;
use crate::thermal::{feature, slowdown, Fit};
use lianli_shared::tuning::{
    HeatSource, HeatWatts, LoadStep, MeasuredLoad, Quantity, Scenario, TempSensor,
};
use std::collections::BTreeMap;

const GRID_STEP: u8 = 5;
const EXHAUSTIVE_GROUPS: usize = 4;
const DESCENT_SWEEPS: usize = 3;
const UNREACHABLE_CEILING_SLACK: f32 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub struct GroupModel {
    pub min_percent: u8,
    /// Percent to mean rpm.
    pub rpm: Vec<(f32, f32)>,
    /// Percent to sound power above the floor.
    pub excess: Vec<(f32, f32)>,
}

/// What one heat source does to each fitted quantity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceModel {
    /// The liquid, or the CPU when there is no liquid reading.
    pub side: Option<Fit>,
    pub gpu_temp: Option<Fit>,
    pub gpu_fan: Option<Fit>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plant {
    pub groups: Vec<GroupModel>,
    pub floor_power: f32,
    pub cpu: SourceModel,
    pub gpu: Option<SourceModel>,
    pub cpu_side: Option<TempSensor>,
    pub cpu_gap: Option<f32>,
    pub gaming_cpu_gap: Option<f32>,
    /// The liquid is a CPU die temperature read with the load paused: no
    /// sensor reports it while the PC is in use.
    pub loop_from_pauses: bool,
    /// The temperature the CPU holds itself at by giving up power.
    pub cpu_limit: Option<f32>,
    pub cpu_watts: Option<HeatWatts>,
    /// Missing when the run did not tune the pump: it is then taken as it
    /// was during the run.
    pub pump: Option<PumpModel>,
    /// A share of the full CPU load, and the share of the full-load rise
    /// the CPU showed there. Missing where that was not measured, and the
    /// rise is then taken to keep step with the load.
    pub part_load: Option<(f32, f32)>,
    pub baseline: BTreeMap<Quantity, f32>,
    pub idle_fraction: BTreeMap<HeatSource, f32>,
    /// Speed combinations at which a limit was reached under that source's full load.
    pub floors: Vec<(HeatSource, Vec<u8>)>,
    /// Lighter loads as they were measured, which no fit predicts as well.
    pub loads: Vec<MeasuredLoad>,
}

/// What a slowed pump adds at the reference CPU load.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PumpModel {
    /// `(percent of the pump's range, degrees on the liquid, degrees on the
    /// CPU over the liquid)`, by rising percent.
    pub costs: Vec<(f32, f32, f32)>,
    /// A limit ended the point at this percent: nothing at or below it is
    /// for full load.
    pub barred_up_to: Option<u8>,
    pub idle_cost: Option<f32>,
    pub whine: Vec<(u8, u8)>,
    /// Nobody hears the pump up to this percent.
    pub unheard_up_to: Option<u8>,
}

impl PumpModel {
    /// Straight lines between the measured speeds and full speed, where a
    /// slowed pump adds nothing by definition. A measured gain is never
    /// taken as a pump that cools better when slower.
    pub fn extra(&self, percent: f32) -> (f32, f32) {
        let mut below = None;
        for point in self.costs.iter().chain(std::iter::once(&(100.0, 0.0, 0.0))) {
            if percent <= point.0 {
                let (liquid, cpu) = match below {
                    Some((from, liquid, cpu)) if point.0 > from => {
                        let share = (percent - from) / (point.0 - from);
                        (
                            liquid + share * (point.1 - liquid),
                            cpu + share * (point.2 - cpu),
                        )
                    }
                    _ => (point.1, point.2),
                };
                return (liquid.max(0.0), cpu.max(0.0));
            }
            below = Some(*point);
        }
        (0.0, 0.0)
    }
}

/// Which of the speeds a load was measured at suits a mode best, and the CPU
/// temperature it held there: the same trade as [`best_speeds`], with what
/// was read in the place of what a fit says.
pub fn best_measured(plant: &Plant, load: &MeasuredLoad, weight: f32) -> Option<(f32, Vec<u8>)> {
    between_steps(plant, load)
        .iter()
        .map(|step| {
            let excess: Vec<f32> = plant
                .groups
                .iter()
                .zip(&step.speeds)
                .map(|(group, speed)| interpolate(&group.excess, f32::from(*speed)))
                .collect();
            let cost = step.cpu_c + weight * total_db_over_floor(plant.floor_power, &excess);
            (cost, step)
        })
        .filter(|(cost, _)| cost.is_finite())
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, step)| (step.cpu_c, step.speeds.clone()))
}

/// The measured steps and, between each two of them, the speeds the search
/// knows. The CPU's temperature moves between them as cooling does, which is
/// not evenly with the percent.
fn between_steps(plant: &Plant, load: &MeasuredLoad) -> Vec<LoadStep> {
    let mut steps: Vec<&LoadStep> = load
        .steps
        .iter()
        .filter(|step| step.speeds.len() == plant.groups.len())
        .collect();
    let pace = |speeds: &[u8]| speeds.iter().map(|speed| u32::from(*speed)).sum::<u32>();
    steps.sort_by_key(|step| pace(&step.speeds));
    let slowness = |speeds: &[u8]| {
        let each = speeds.iter().enumerate();
        each.map(|(group, speed)| feature(plant.rpm_ratio(group, *speed)))
            .sum::<f32>()
    };
    let mut all: Vec<LoadStep> = steps.iter().map(|step| (*step).clone()).collect();
    for pair in steps.windows(2) {
        let (slow, fast) = (pair[0], pair[1]);
        let widest = slow
            .speeds
            .iter()
            .zip(&fast.speeds)
            .map(|(slow, fast)| fast.saturating_sub(*slow))
            .max()
            .unwrap_or(0);
        let parts = widest / GRID_STEP;
        for part in 1..parts {
            let share = f32::from(part) / f32::from(parts);
            let speeds: Vec<u8> = slow
                .speeds
                .iter()
                .zip(&fast.speeds)
                .map(|(slow, fast)| {
                    let (slow, fast) = (f32::from(*slow), f32::from(*fast));
                    (slow + share * (fast - slow)).round() as u8
                })
                .collect();
            let (from, to) = (slowness(&slow.speeds), slowness(&fast.speeds));
            let way = if (from - to).abs() > f32::EPSILON {
                ((from - slowness(&speeds)) / (from - to)).clamp(0.0, 1.0)
            } else {
                share
            };
            all.push(LoadStep {
                speeds,
                cpu_c: slow.cpu_c + way * (fast.cpu_c - slow.cpu_c),
            });
        }
    }
    all
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    /// Decibels above the floor.
    pub loudness_db: f32,
    pub temps: BTreeMap<TempSensor, f32>,
    pub temp_cost: f32,
    /// Percent of its power the CPU gives up to stay at its limit, beyond
    /// what it already gives up with every fan at full speed.
    pub lost_power_percent: f32,
}

/// Load on top of idle as `(cpu, gpu)` fractions of the calibration loads.
pub fn heat(scenario: Scenario) -> (f32, f32) {
    match scenario {
        Scenario::Idle => (0.0, 0.0),
        Scenario::Light => (0.25, 0.0),
        Scenario::CpuHeavy => (1.0, 0.0),
        Scenario::Gaming => (0.0, 1.0),
        Scenario::GamingBusyCpu => (0.5, 1.0),
    }
}

pub fn scenarios(plant: &Plant) -> Vec<Scenario> {
    let mut list = vec![Scenario::Idle, Scenario::Light, Scenario::CpuHeavy];
    if plant.gpu.is_some() {
        list.extend([Scenario::Gaming, Scenario::GamingBusyCpu]);
    }
    list
}

impl Plant {
    pub fn rpm_ratio(&self, group: usize, percent: u8) -> f32 {
        let table = &self.groups[group].rpm;
        let full = interpolate(table, 100.0);
        if full <= 0.0 {
            return 1.0;
        }
        (interpolate(table, f32::from(percent)) / full).clamp(0.0, 1.0)
    }

    fn ratios(&self, speeds: &[u8]) -> Vec<f32> {
        speeds
            .iter()
            .enumerate()
            .map(|(group, percent)| self.rpm_ratio(group, *percent))
            .collect()
    }

    /// The sensor a curve for the CPU side follows. A loop read from pauses
    /// in the load has no sensor to follow, so the CPU's own stands in.
    pub fn cpu_curve_sensor(&self) -> Option<TempSensor> {
        match self.cpu_side {
            Some(TempSensor::Liquid) if self.loop_from_pauses => Some(TempSensor::Cpu),
            side => side,
        }
    }

    /// The sensors whose predicted temperature limits how slow fans may go.
    pub fn limiting_sensors(&self) -> Vec<TempSensor> {
        let mut sensors: Vec<TempSensor> = self.cpu_curve_sensor().into_iter().collect();
        if self.baseline.contains_key(&Quantity::Gpu) {
            sensors.push(TempSensor::Gpu);
        }
        sensors
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Side,
    GpuTemp,
    GpuFan,
}

fn pick(model: &SourceModel, kind: Kind) -> Option<&Fit> {
    match kind {
        Kind::Side => model.side.as_ref(),
        Kind::GpuTemp => model.gpu_temp.as_ref(),
        Kind::GpuFan => model.gpu_fan.as_ref(),
    }
}

/// The share of its full-load rise over the cooler that the CPU shows at a
/// share of its full load: straight lines through nothing, the measured
/// part-load point and full load. Fewer busy cores put their heat through
/// less of the chip, so the rise need not keep step with the watts.
fn die_share(plant: &Plant, load: f32) -> f32 {
    match plant.part_load {
        Some((heat, rise)) if load <= heat => load * rise / heat,
        Some((heat, rise)) if load < 1.0 => rise + (load - heat) * (1.0 - rise) / (1.0 - heat),
        _ => load,
    }
}

// An idle PC still heats the loop, and the fits were measured on top of that
// heat. The idle share of the speed-dependent part therefore stays when the
// load goes, for the source that owns the quantity.
//
// `kept` is the share of the asked CPU load left by a CPU holding itself at
// its limit. That gives up power on every busy core alike, so the rise
// shrinks in step with it and the part-load bend, measured with fewer cores
// busy, applies to the load that was asked for.
fn rise(
    plant: &Plant,
    kind: Kind,
    (cpu_heat, gpu_heat): (f32, f32),
    kept: f32,
    ratios: &[f32],
) -> f32 {
    // Without a liquid reading the CPU's own rise is the fitted quantity,
    // and nearly all of its base is the rise over the cooler.
    let cpu_itself = matches!(kind, Kind::Side) && plant.cpu_side == Some(TempSensor::Cpu);
    let own = match kind {
        Kind::Side => Some(HeatSource::Cpu),
        Kind::GpuTemp => Some(HeatSource::Gpu),
        Kind::GpuFan => None,
    };
    let sources = [
        (HeatSource::Cpu, Some(&plant.cpu), cpu_heat, kept),
        (HeatSource::Gpu, plant.gpu.as_ref(), gpu_heat, 1.0),
    ];
    sources
        .into_iter()
        .filter_map(|(source, model, asked, kept)| {
            let load = asked * kept;
            let fit = pick(model?, kind)?;
            let slow = slowdown(fit, ratios);
            let idle = if own == Some(source) {
                plant.idle_fraction.get(&source).copied().unwrap_or(0.0)
            } else {
                0.0
            };
            let base_share = if cpu_itself && source == HeatSource::Cpu {
                die_share(plant, asked) * kept
            } else {
                load
            };
            Some(base_share * fit.base + load * slow + idle * (1.0 - load) * slow)
        })
        .sum()
}

pub fn predict(plant: &Plant, scenario: Scenario, speeds: &[u8]) -> Prediction {
    predict_at(plant, heat(scenario), speeds)
}

/// As [`predict`], for any load on top of idle.
pub fn predict_at(plant: &Plant, load: (f32, f32), speeds: &[u8]) -> Prediction {
    predict_with_pump(plant, load, speeds, 100.0)
}

/// As [`predict_at`], with the pump at a percent of its own speed range.
pub fn predict_with_pump(
    plant: &Plant,
    load: (f32, f32),
    speeds: &[u8],
    pump_percent: f32,
) -> Prediction {
    let ratios = plant.ratios(speeds);
    let (pump_liquid, pump_cpu) = plant
        .pump
        .as_ref()
        .map_or((0.0, 0.0), |pump| pump.extra(pump_percent));
    let kept = kept_cpu_share(plant, load, &ratios, pump_liquid + pump_cpu);
    let lost_power_percent = match plant.cpu_watts {
        Some(watts) if watts.load > watts.idle => {
            let wanted = load.0 * (watts.load - watts.idle);
            let total = watts.idle + wanted;
            if total > 0.0 {
                100.0 * (1.0 - kept) * wanted / total
            } else {
                0.0
            }
        }
        _ => 100.0 * (1.0 - kept),
    };
    let throttled = load.0 * kept;
    // Where the liquid is not read, the pump's whole cost shows on the CPU.
    let (pump_liquid, pump_cpu) = match plant.cpu_side {
        Some(TempSensor::Liquid) => (throttled * pump_liquid, throttled * pump_cpu),
        _ => (throttled * (pump_liquid + pump_cpu), 0.0),
    };
    let side = rise(plant, Kind::Side, load, kept, &ratios) + pump_liquid;
    let gpu = rise(plant, Kind::GpuTemp, load, kept, &ratios);
    let gpu_fan = rise(plant, Kind::GpuFan, load, kept, &ratios);

    let mut temps = BTreeMap::new();
    let base = |quantity| plant.baseline.get(&quantity).copied();
    match plant.cpu_side {
        Some(TempSensor::Liquid) => {
            if let Some(liquid) = base(Quantity::Liquid) {
                temps.insert(TempSensor::Liquid, liquid + side);
                if let Some(gap) = cpu_gap(plant, load, kept) {
                    temps.insert(TempSensor::Cpu, liquid + side + gap + pump_cpu);
                }
            }
        }
        Some(sensor) => {
            if let Some(start) = base(sensor.into()) {
                temps.insert(sensor, start + side);
            }
        }
        None => {}
    }
    if let Some(start) = base(Quantity::Gpu) {
        temps.insert(TempSensor::Gpu, start + gpu);
    }

    let excess: Vec<f32> = speeds
        .iter()
        .zip(&plant.groups)
        .map(|(percent, group)| interpolate(&group.excess, f32::from(*percent)).max(0.0))
        .collect();
    Prediction {
        loudness_db: total_db_over_floor(plant.floor_power, &excess),
        temps,
        temp_cost: side + pump_cpu + gpu + GPU_FAN_DEGREES_PER_PERCENT * gpu_fan,
        lost_power_percent,
    }
}

/// How far the CPU sits above the liquid under a load of which it keeps
/// the share `kept`.
fn cpu_gap(plant: &Plant, load: (f32, f32), kept: f32) -> Option<f32> {
    let liquid = plant.baseline.get(&Quantity::Liquid)?;
    let idle_gap = plant.baseline.get(&Quantity::Cpu)? - liquid;
    let loaded = plant.cpu_gap?;
    let gaming = plant.gaming_cpu_gap.unwrap_or(idle_gap);
    let gap = idle_gap
        + die_share(plant, load.0) * kept * (loaded - idle_gap)
        + load.1 * (gaming - idle_gap);
    Some(gap.min(loaded.max(gaming)))
}

/// The share of the asked CPU load that fits under the CPU's own limit at
/// these fan speeds. A CPU at its limit gives up power until its rise, in
/// step with its power, fits again.
fn kept_cpu_share(plant: &Plant, load: (f32, f32), ratios: &[f32], pump_rise: f32) -> f32 {
    let share = || {
        let limit = plant.cpu_limit?;
        if load.0 <= 0.0 {
            return None;
        }
        let at = |load: (f32, f32)| {
            let side = rise(plant, Kind::Side, load, 1.0, ratios) + load.0 * pump_rise;
            match plant.cpu_side? {
                TempSensor::Liquid => {
                    Some(plant.baseline.get(&Quantity::Liquid)? + side + cpu_gap(plant, load, 1.0)?)
                }
                TempSensor::Cpu => Some(plant.baseline.get(&Quantity::Cpu)? + side),
                TempSensor::Gpu => None,
            }
        };
        let (unloaded, loaded) = (at((0.0, load.1))?, at(load)?);
        (loaded > limit && loaded > unloaded)
            .then(|| ((limit - unloaded) / (loaded - unloaded)).clamp(0.0, 1.0))
    };
    share().unwrap_or(1.0)
}

fn candidates(group: &GroupModel) -> Vec<u8> {
    let min = group.min_percent.min(100);
    let mut list = vec![min];
    let mut next = (min / GRID_STEP + 1) * GRID_STEP;
    while next <= 100 {
        list.push(next);
        next += GRID_STEP;
    }
    list
}

struct Search<'a> {
    plant: &'a Plant,
    load: (f32, f32),
    weight: f32,
    limits: Vec<(TempSensor, f32)>,
    most_lost: Option<f32>,
}

impl Search<'_> {
    fn cost(&self, speeds: &[u8]) -> Option<f32> {
        let load = self.load;
        let blocked = self.plant.floors.iter().any(|(source, floor)| {
            let full_load = match source {
                HeatSource::Cpu => load.0 >= 1.0,
                HeatSource::Gpu => load.1 >= 1.0,
            };
            full_load
                && speeds
                    .iter()
                    .zip(floor)
                    .all(|(speed, limit)| speed <= limit)
        });
        if blocked {
            return None;
        }
        let prediction = predict_at(self.plant, self.load, speeds);
        let within = self.limits.iter().all(|(sensor, limit)| {
            prediction
                .temps
                .get(sensor)
                .is_none_or(|temp| temp <= limit)
        });
        let within = within
            && self
                .most_lost
                .is_none_or(|most| prediction.lost_power_percent <= most);
        let cost = prediction.temp_cost
            + LOST_POWER_DEGREES_PER_PERCENT * prediction.lost_power_percent
            + self.weight * prediction.loudness_db;
        // A cost that is not a number would otherwise win no comparison and leave
        // the first candidate, every group at its minimum, as the answer.
        (within && cost.is_finite()).then_some(cost)
    }
}

/// The speeds that minimize rise plus weighted loudness for one scenario.
pub fn best_speeds(plant: &Plant, scenario: Scenario, weight: f32) -> Vec<u8> {
    best_speeds_at(plant, heat(scenario), weight)
}

/// As [`best_speeds`], for any load on top of idle.
pub fn best_speeds_at(plant: &Plant, load: (f32, f32), weight: f32) -> Vec<u8> {
    best_speeds_within(plant, load, weight, None)
}

/// As [`best_speeds_at`], where the CPU may give up no more than this
/// percent of its power against every fan at full speed.
pub fn best_speeds_within(
    plant: &Plant,
    load: (f32, f32),
    weight: f32,
    most_lost: Option<f32>,
) -> Vec<u8> {
    let full = vec![100u8; plant.groups.len()];
    if plant.groups.is_empty() {
        return full;
    }
    let at_full = predict_at(plant, load, &full);
    let limits = plant
        .limiting_sensors()
        .into_iter()
        .filter_map(|sensor| {
            let reachable = at_full.temps.get(&sensor)? + UNREACHABLE_CEILING_SLACK;
            let allowed = (ceiling(sensor) - CEILING_MARGIN).max(reachable);
            // A CPU that holds itself at a limit goes no hotter than that
            // whatever the fans do, and what slow fans cost it there is
            // counted as lost power.
            let own_limit = plant
                .cpu_limit
                .filter(|_| sensor == TempSensor::Cpu)
                .map(|limit| limit + UNREACHABLE_CEILING_SLACK);
            Some((
                sensor,
                own_limit.map_or(allowed, |limit| allowed.max(limit)),
            ))
        })
        .collect();
    let search = Search {
        plant,
        load,
        weight,
        limits,
        // Against every fan at full speed, which a fit can put past the limit.
        most_lost: most_lost.map(|most| most + at_full.lost_power_percent.max(0.0)),
    };
    let options: Vec<Vec<u8>> = plant.groups.iter().map(candidates).collect();
    let found = if plant.groups.len() <= EXHAUSTIVE_GROUPS {
        exhaustive(&search, &options)
    } else {
        descend(&search, &options, full.clone())
    };
    found.unwrap_or(full)
}

fn exhaustive(search: &Search<'_>, options: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut index = vec![0usize; options.len()];
    let mut best: Option<(f32, Vec<u8>)> = None;
    loop {
        let speeds: Vec<u8> = index
            .iter()
            .zip(options)
            .map(|(i, list)| list[*i])
            .collect();
        if let Some(cost) = search.cost(&speeds) {
            if best.as_ref().is_none_or(|(least, _)| cost < *least) {
                best = Some((cost, speeds));
            }
        }
        let mut position = 0;
        loop {
            if position == index.len() {
                return best.map(|(_, speeds)| speeds);
            }
            index[position] += 1;
            if index[position] < options[position].len() {
                break;
            }
            index[position] = 0;
            position += 1;
        }
    }
}

fn descend(search: &Search<'_>, options: &[Vec<u8>], start: Vec<u8>) -> Option<Vec<u8>> {
    let mut speeds = start;
    let mut least = search.cost(&speeds)?;
    for _ in 0..DESCENT_SWEEPS {
        for (group, list) in options.iter().enumerate() {
            for candidate in list {
                let mut trial = speeds.clone();
                trial[group] = *candidate;
                if let Some(cost) = search.cost(&trial).filter(|cost| *cost < least) {
                    least = cost;
                    speeds = trial;
                }
            }
        }
    }
    Some(speeds)
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use crate::loudness::{estimated_power, ASSUMED_ROOM_FLOOR};
    use crate::thermal::Fit;

    fn fit(base: f32, sensitivity: [f32; 3]) -> Option<Fit> {
        Some(Fit {
            base,
            sensitivity: sensitivity.to_vec(),
            residual: None,
        })
    }

    pub fn group() -> GroupModel {
        let percents = [20.0f32, 25.0, 35.0, 45.0, 55.0, 65.0, 75.0, 85.0, 100.0];
        let quietest = estimated_power(400.0, 3);
        GroupModel {
            min_percent: 20,
            rpm: percents.iter().map(|p| (*p, p * 20.0)).collect(),
            excess: percents
                .iter()
                .map(|p| (*p, estimated_power(p * 20.0, 3) - quietest))
                .collect(),
        }
    }

    /// Group 0 cools the liquid, group 1 the graphics card, group 2 nothing.
    pub fn plant() -> Plant {
        Plant {
            groups: vec![group(), group(), group()],
            floor_power: 3.0 * estimated_power(400.0, 3) + ASSUMED_ROOM_FLOOR,
            cpu: SourceModel {
                side: fit(6.0, [4.0, 0.3, 0.0]),
                gpu_temp: fit(1.0, [0.0, 0.2, 0.0]),
                gpu_fan: None,
            },
            gpu: Some(SourceModel {
                side: fit(3.0, [2.0, 0.2, 0.0]),
                gpu_temp: fit(25.0, [0.5, 5.0, 0.0]),
                gpu_fan: fit(40.0, [0.0, 20.0, 0.0]),
            }),
            cpu_side: Some(TempSensor::Liquid),
            cpu_gap: Some(35.0),
            gaming_cpu_gap: Some(20.0),
            loop_from_pauses: false,
            cpu_limit: None,
            cpu_watts: None,
            pump: None,
            part_load: None,
            baseline: BTreeMap::from([
                (Quantity::Liquid, 30.0),
                (Quantity::Cpu, 45.0),
                (Quantity::Gpu, 40.0),
                (Quantity::GpuFan, 30.0),
            ]),
            idle_fraction: BTreeMap::from([(HeatSource::Cpu, 0.2), (HeatSource::Gpu, 0.2)]),
            floors: Vec::new(),
            loads: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::plant;
    use super::*;
    use lianli_shared::tuning::CoolingMode;

    const MODES: [CoolingMode; 3] = [
        CoolingMode::Quiet,
        CoolingMode::Normal,
        CoolingMode::Performance,
    ];

    fn best(plant: &Plant, scenario: Scenario, mode: CoolingMode) -> (Vec<u8>, Prediction) {
        let speeds = best_speeds(plant, scenario, crate::limits::weight(mode).unwrap());
        let prediction = predict(plant, scenario, &speeds);
        (speeds, prediction)
    }

    #[test]
    fn a_cpu_that_draws_nothing_at_idle_is_not_charged_lost_power() {
        let mut plant = plant();
        plant.cpu_limit = Some(60.0);
        plant.cpu_watts = Some(HeatWatts {
            idle: 0.0,
            load: 100.0,
        });
        let idle = predict_at(&plant, (0.0, 0.0), &[100, 100, 100]);
        assert_eq!(idle.lost_power_percent, 0.0);
        let slow = predict_at(&plant, (1.0, 0.0), &[20, 20, 20]);
        assert!(slow.lost_power_percent > 5.0, "{slow:?}");
    }

    #[test]
    fn modes_order_by_loudness_and_temperature() {
        let plant = plant();
        for scenario in scenarios(&plant) {
            let results: Vec<Prediction> = MODES
                .iter()
                .map(|mode| best(&plant, scenario, *mode).1)
                .collect();
            for pair in results.windows(2) {
                assert!(
                    pair[0].loudness_db <= pair[1].loudness_db + 1e-4,
                    "{scenario:?}"
                );
                assert!(
                    pair[0].temp_cost >= pair[1].temp_cost - 1e-4,
                    "{scenario:?}"
                );
            }
        }
    }

    #[test]
    fn normal_does_not_run_flat_out_under_light_load() {
        let plant = plant();
        let speeds = best(&plant, Scenario::Light, CoolingMode::Normal).0;
        assert!(speeds.iter().all(|speed| *speed <= 60), "{speeds:?}");
        let heavy = best(&plant, Scenario::CpuHeavy, CoolingMode::Performance).0;
        assert!(heavy[0] >= 70, "{heavy:?}");
    }

    #[test]
    fn modes_actually_differ_under_load() {
        let plant = plant();
        let quiet = best(&plant, Scenario::CpuHeavy, CoolingMode::Quiet).0;
        let performance = best(&plant, Scenario::CpuHeavy, CoolingMode::Performance).0;
        assert!(quiet[0] < performance[0], "{quiet:?} {performance:?}");
    }

    #[test]
    fn ineffective_group_sits_at_minimum() {
        let plant = plant();
        for scenario in scenarios(&plant) {
            for mode in MODES {
                assert_eq!(
                    best(&plant, scenario, mode).0[2],
                    20,
                    "{scenario:?} {mode:?}"
                );
            }
        }
    }

    #[test]
    fn ceiling_is_respected() {
        let mut plant = plant();
        plant.cpu.side = Some(crate::thermal::Fit {
            base: 10.0,
            sensitivity: vec![8.0, 0.0, 0.0],
            residual: None,
        });
        let (speeds, prediction) = best(&plant, Scenario::CpuHeavy, CoolingMode::Quiet);
        assert!(
            prediction.temps[&TempSensor::Liquid] <= 42.0 + 1e-3,
            "{prediction:?}"
        );
        assert!(speeds[0] >= 75, "{speeds:?}");
    }

    #[test]
    fn unreachable_ceiling_stays_within_a_degree_of_full_speed() {
        let mut plant = plant();
        plant.cpu.side = Some(crate::thermal::Fit {
            base: 14.0,
            sensitivity: vec![8.0, 0.0, 0.0],
            residual: None,
        });
        let full = predict(&plant, Scenario::CpuHeavy, &[100, 100, 100]);
        let (_, prediction) = best(&plant, Scenario::CpuHeavy, CoolingMode::Quiet);
        let liquid = TempSensor::Liquid;
        assert!(full.temps[&liquid] > 42.0);
        assert!(prediction.temps[&liquid] <= full.temps[&liquid] + 1.0 + 1e-3);
    }

    #[test]
    fn limit_floor_is_respected() {
        let mut plant = plant();
        plant.floors = vec![(HeatSource::Cpu, vec![30, 100, 100])];
        for mode in MODES {
            assert!(best(&plant, Scenario::CpuHeavy, mode).0[0] > 30);
        }
    }

    #[test]
    fn infeasible_returns_full_speed() {
        let mut plant = plant();
        plant.floors = vec![(HeatSource::Cpu, vec![100, 100, 100])];
        assert_eq!(
            best(&plant, Scenario::CpuHeavy, CoolingMode::Quiet).0,
            vec![100, 100, 100]
        );
    }

    #[test]
    fn a_broken_model_runs_fans_at_full_speed_not_minimum() {
        let mut plant = plant();
        plant.gpu.as_mut().unwrap().gpu_fan = Some(crate::thermal::Fit {
            base: f32::NAN,
            sensitivity: vec![f32::NAN, 0.0, 0.0],
            residual: None,
        });
        for mode in MODES {
            assert_eq!(
                best(&plant, Scenario::Gaming, mode).0,
                vec![100, 100, 100],
                "{mode:?}"
            );
        }
    }

    #[test]
    fn no_gpu_model_gives_three_scenarios() {
        let mut plant = plant();
        plant.gpu = None;
        assert_eq!(
            scenarios(&plant),
            vec![Scenario::Idle, Scenario::Light, Scenario::CpuHeavy]
        );
        assert_eq!(scenarios(&super::testkit::plant()).len(), 5);
    }

    #[test]
    fn idle_rise_is_the_idle_fraction_of_the_speed_dependent_part() {
        let plant = plant();
        let speeds = [20, 100, 100];
        let idle = predict(&plant, Scenario::Idle, &speeds);
        let slow = crate::thermal::feature(400.0 / 2000.0);
        let expected = 30.0 + 0.2 * 4.0 * slow;
        assert!(
            (idle.temps[&TempSensor::Liquid] - expected).abs() < 0.05,
            "{idle:?}"
        );
        let full = predict(&plant, Scenario::Idle, &[100, 100, 100]);
        assert!((full.temps[&TempSensor::Liquid] - 30.0).abs() < 1e-3);
        assert!(full.loudness_db > idle.loudness_db);
    }

    #[test]
    fn full_load_matches_the_fit() {
        let plant = plant();
        let prediction = predict(&plant, Scenario::CpuHeavy, &[100, 100, 100]);
        assert!((prediction.temps[&TempSensor::Liquid] - 36.0).abs() < 1e-3);
        assert!((prediction.temps[&TempSensor::Cpu] - 71.0).abs() < 1e-3);
    }

    #[test]
    fn card_fan_speed_counts_against_cooling() {
        let plant = plant();
        let slow = predict(&plant, Scenario::Gaming, &[100, 20, 100]);
        let fast = predict(&plant, Scenario::Gaming, &[100, 100, 100]);
        let feature = crate::thermal::feature(0.2);
        let idle_share = 0.2 * 0.3;
        let expected = (0.2 + idle_share + 5.0 + 0.25 * 20.0) * feature;
        assert!((slow.temp_cost - fast.temp_cost - expected).abs() < 0.05);
    }
}
