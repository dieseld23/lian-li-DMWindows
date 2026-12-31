use crate::conductor::{GameSeed, PumpInfo};
use crate::curves::{bare_curve, build_mode, response_for, tune_response};
use crate::limits::{
    protection_floor, AMPLIFIED_DB, APART_PERCENT, CPU_LIMIT_BAND, CPU_LIMIT_COOLING_SPREAD,
    EXPONENT, HEAT_MID_PERCENT, PUMP_COST_NOISE, WHINE_LEVEL_DB, WHINE_TONE_DB,
};
use crate::loudness::{
    db_to_power, estimated_power, excess_powers, hum_steps, slowest_worth_running,
    ASSUMED_ROOM_FLOOR,
};
use crate::optimize::{GroupModel, Plant, PumpModel, SourceModel};
use crate::parts::{add_part_legs, parts_helped};
use crate::sound::{Playback, SoundRecord};
use crate::sound_map::{quiet_ramp, sound_profile};
use crate::spectrum::TONE_DB;
use crate::sweep::{beside, interpolate, mean_rpm_at, min_spin_percent, RawSweepStep};
use crate::thermal::{self, Fit, FitPoint};
use lianli_shared::fan_response::CurveResponse;
use lianli_shared::sensors::SensorSource;
use lianli_shared::tuning::{
    BurstTrace, CoolingMode, CoolingProfile, GroupProfile, GroupSetting, HeatSource, HeatWatts,
    HumBand, LegSource, LoadStep, LoudnessSource, MeasuredLoad, ModePlan, PartLoad, PlanLeg,
    PumpCost, PumpProfile, Quantity, SteadyPoint, SweepStep, TempSensor, ThermalFit, Tone,
    TuningDepth, TuningPhase, PROFILE_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MIN_IDLE_SLOWDOWN: f32 = 0.2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub device_id: String,
    pub name: String,
    pub fan_count: u8,
    pub sweep: Vec<RawSweepStep>,
    /// The fastest asked speed at which a fan stood still in the search for the slowest usable speed.
    pub stalled_at: Option<u8>,
    /// Measured level per sweep step, where the microphone gave one.
    pub levels_db: Vec<Option<f32>>,
    /// How far the strongest tone of its own stood out at each step. Only a
    /// Sound part fills it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tones_db: Vec<f32>,
    /// What the owner chose, which no part measures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_min: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MicRejection {
    /// Full speed did not read clearly louder than 40%.
    NoDifference,
    /// The room was too unsteady to measure its floor.
    TooNoisy,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PhaseNote {
    CpuHalved {
        probe_c: f32,
    },
    CpuSkipped {
        probe_c: f32,
    },
    LimitAtFullSpeed {
        source: HeatSource,
        sensor: TempSensor,
        celsius: f32,
    },
    GpuSkipped,
    GpuUnsteady,
    /// The pump did not reach full speed when held there.
    PumpNotFollowing,
    /// A quick calibration after a full test: how much more the CPU warms
    /// for each watt, in percent.
    SinceFullTest {
        warmer_percent: f32,
    },
    /// It met a limit that the full test did not at the same speeds.
    LimitSinceFullTest,
    /// It saw a fan stand still with its group at full speed.
    FanDead {
        group: usize,
        fan: usize,
    },
}

/// A board or drive temperature that ended a load point above its ceiling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardLimit {
    pub name: String,
    pub celsius: f32,
    pub speeds: Vec<u8>,
}

/// What the PC settled at with the pump slowed and the fans held still.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PumpPoint {
    /// Percent of the pump's own speed range.
    pub percent: u8,
    pub rpm: Option<u16>,
    /// Taken at idle with the fans at their minimum, not under CPU load at
    /// the fan speeds of the first loaded point.
    pub idle: bool,
    pub values: BTreeMap<Quantity, f32>,
    /// How far the CPU sat above the liquid as last read. Unlike either
    /// temperature alone it does not lag, so it needs no settling.
    pub gap: Option<f32>,
    pub power_w: Option<f32>,
    pub limit_reached: bool,
    pub low_confidence: bool,
}

/// Everything a finished run measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub depth: TuningDepth,
    pub created_unix: u64,
    pub groups: Vec<GroupRecord>,
    pub sources: BTreeMap<TempSensor, SensorSource>,
    pub baseline: BTreeMap<Quantity, f32>,
    /// Watts each heat source drew at the idle baseline, where it could be read.
    pub idle_power: BTreeMap<HeatSource, f32>,
    pub floor_db: Option<f32>,
    pub mic_rejected: Option<MicRejection>,
    pub idle_min: Option<SteadyPoint>,
    pub points: Vec<SteadyPoint>,
    pub cpu_load_threads: u32,
    pub cpu_gap: Option<f32>,
    pub gaming_cpu_gap: Option<f32>,
    pub phase_notes: Vec<PhaseNote>,
    pub board_limits: Vec<BoardLimit>,
    pub pump_points: Vec<PumpPoint>,
    /// The pump the run held and slowed, where it did.
    pub pump: Option<PumpInfo>,
    pub aio_header_fans: bool,
    pub gpu_phase_ran: bool,
    /// The first CPU point, every fan at full speed, measured again once
    /// the fan points were done.
    pub reference_repeat: Option<SteadyPoint>,
    /// The CPU at part of its load with every fan at full speed, and the
    /// thread count that gave it.
    pub part_load: Option<(u32, SteadyPoint)>,
    pub burst: Option<BurstTrace>,
    /// Points beyond the CPU and graphics steps. They enter no fit.
    #[serde(default)]
    pub extra_points: Vec<ExtraPoint>,
    /// Drives in the order the run met them, which is how its log numbers them.
    #[serde(default)]
    pub drives: Vec<String>,
    #[serde(default)]
    pub sounds: Vec<SoundSample>,
    /// The groups only ever changed speed together, so what one of them does
    /// by itself is not known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fans_together: bool,
    /// Where the CPU held itself in an earlier run, for one that never got
    /// that hot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_cpu_limit: Option<f32>,
}

/// What the microphone heard at one moment of the run, as numbers only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundSample {
    /// Seconds into its part of the test.
    pub at_s: f32,
    pub phase: TuningPhase,
    pub step: u32,
    /// What each group was told to run at.
    pub speeds: Vec<u8>,
    /// Percent of the pump's range, when the run held it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_percent: Option<u8>,
    /// CPU load was asked for.
    #[serde(default)]
    pub loaded: bool,
    pub level_db: f32,
    /// The level held steady enough to be the PC's own.
    pub usable: bool,
    #[serde(default)]
    pub bands_db: Vec<f32>,
    #[serde(default)]
    pub tones: Vec<Tone>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtraKind {
    /// An eighth of the load threads.
    LightLoad,
    /// A quarter of the load threads.
    MediumLoad,
    /// Intakes at full speed, exhausts slow.
    IntakeFast,
    ExhaustFast,
    /// The game with part of the CPU loaded as well.
    GameWithCpu,
    Soak,
    /// The pump at one of its speeds under medium load, fans held.
    PumpMediumLoad,
    PumpLightLoad,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtraPoint {
    pub kind: ExtraKind,
    pub point: SteadyPoint,
    /// Percent of the pump's own speed range, in the Pump part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_percent: Option<u8>,
}

impl RunRecord {
    /// A run that measured nothing.
    pub fn empty() -> Self {
        Self {
            depth: TuningDepth::Quick,
            created_unix: 0,
            groups: Vec::new(),
            sources: BTreeMap::new(),
            baseline: BTreeMap::new(),
            idle_power: BTreeMap::new(),
            floor_db: None,
            mic_rejected: None,
            idle_min: None,
            points: Vec::new(),
            cpu_load_threads: 0,
            cpu_gap: None,
            gaming_cpu_gap: None,
            phase_notes: Vec::new(),
            board_limits: Vec::new(),
            pump_points: Vec::new(),
            pump: None,
            aio_header_fans: false,
            gpu_phase_ran: false,
            reference_repeat: None,
            part_load: None,
            burst: None,
            extra_points: Vec::new(),
            drives: Vec::new(),
            sounds: Vec::new(),
            fans_together: false,
            known_cpu_limit: None,
        }
    }
}

struct Loudness {
    groups: Vec<GroupProfile>,
    floor_power: f32,
}

/// Interior steps whose strongest tone stands well above that of the steps
/// to both sides: a speed at which the case or the fan resonates.
fn tone_steps(percents: &[u8], tones_db: &[f32]) -> Vec<usize> {
    (0..tones_db.len().min(percents.len()))
        .filter(|index| {
            beside(percents, *index).is_some_and(|(below, above)| {
                tones_db[*index] >= tones_db[below].max(tones_db[above]) + WHINE_TONE_DB
            })
        })
        .collect()
}

fn sorted_sweep(group: &GroupRecord) -> Vec<(RawSweepStep, Option<f32>)> {
    let mut steps: Vec<(RawSweepStep, Option<f32>)> = group
        .sweep
        .iter()
        .enumerate()
        .map(|(index, step)| (step.clone(), group.levels_db.get(index).copied().flatten()))
        .collect();
    steps.sort_by_key(|(step, _)| step.pwm_percent);
    steps
}

fn loudness(record: &RunRecord) -> Loudness {
    struct Draft {
        steps: Vec<(RawSweepStep, Option<f32>)>,
        min_percent: u8,
        quietest: f32,
        estimate: Vec<f32>,
    }
    let drafts: Vec<Draft> = record
        .groups
        .iter()
        .map(|group| {
            let steps = sorted_sweep(group);
            let min_percent = min_spin_percent(&group.sweep);
            let quietest = estimated_power(
                mean_rpm_at(&group.sweep, f32::from(min_percent)),
                group.fan_count,
            );
            let estimate = steps
                .iter()
                .map(|(step, _)| {
                    let mean = mean_rpm_at(std::slice::from_ref(step), 0.0);
                    (estimated_power(mean, group.fan_count) - quietest).max(0.0)
                })
                .collect();
            Draft {
                steps,
                min_percent,
                quietest,
                estimate,
            }
        })
        .collect();

    // The level at the slowest speed alone gives no scale for the rest.
    let floor_db = record.floor_db.filter(|_| {
        drafts.iter().any(|draft| {
            draft
                .steps
                .iter()
                .any(|(step, level)| level.is_some() && step.pwm_percent > draft.min_percent)
        })
    });
    let tables: Vec<Vec<(f32, bool)>> = drafts
        .iter()
        .map(|draft| match floor_db {
            Some(floor) => {
                let levels: Vec<Option<f32>> =
                    draft.steps.iter().map(|(_, level)| *level).collect();
                excess_powers(floor, &levels, &draft.estimate)
            }
            None => draft.estimate.iter().map(|value| (*value, false)).collect(),
        })
        .collect();
    // A group nothing was heard from keeps the estimate's shape at the scale
    // the microphone gave the others.
    let scale = floor_db.map(|_| {
        let (mut measured, mut estimated) = (0.0f32, 0.0f32);
        for (draft, table) in drafts.iter().zip(&tables) {
            for ((excess, was_measured), estimate) in table.iter().zip(&draft.estimate) {
                if *was_measured && *estimate > 0.0 {
                    measured += excess;
                    estimated += estimate;
                }
            }
        }
        if estimated > 0.0 && measured > 0.0 {
            measured / estimated
        } else {
            1.0
        }
    });

    let groups = record
        .groups
        .iter()
        .zip(&drafts)
        .zip(tables)
        .map(|((group, draft), table)| {
            // The slowest speed is the reference itself, so it says nothing
            // about how loud the group gets.
            let any_measured = table
                .iter()
                .zip(&draft.steps)
                .any(|((_, measured), (step, _))| {
                    *measured && step.pwm_percent > draft.min_percent
                });
            let rescale = match scale {
                Some(scale) if !any_measured => scale,
                _ => 1.0,
            };
            let levels: Option<Vec<f32>> = draft.steps.iter().map(|(_, level)| *level).collect();
            let percents: Vec<u8> = draft
                .steps
                .iter()
                .map(|(step, _)| step.pwm_percent)
                .collect();
            let mut humming = levels
                .map(|levels| hum_steps(&percents, &levels))
                .unwrap_or_default();
            if group.tones_db.len() == draft.steps.len() {
                humming.extend(tone_steps(&percents, &group.tones_db));
            }
            humming.sort_unstable();
            humming.dedup();
            let hum_bands = humming
                .into_iter()
                .map(|index| {
                    let percent = |at: usize| draft.steps[at].0.pwm_percent;
                    let low = (percent(index - 1) + percent(index)) / 2;
                    let high = (percent(index) + percent(index + 1)) / 2;
                    HumBand {
                        low_percent: low,
                        high_percent: high,
                        low_rpm: mean_rpm_at(&group.sweep, f32::from(low)).round() as u16,
                        high_rpm: mean_rpm_at(&group.sweep, f32::from(high)).round() as u16,
                    }
                })
                .collect();
            GroupProfile {
                device_id: group.device_id.clone(),
                name: group.name.clone(),
                fan_count: group.fan_count,
                min_percent: draft.min_percent,
                chosen_min: group.chosen_min,
                stalls_at: group.stalled_at,
                steps: draft
                    .steps
                    .iter()
                    .zip(table)
                    .map(|((step, _), (excess, measured))| SweepStep {
                        pwm_percent: step.pwm_percent,
                        rpm: step.rpm.clone(),
                        excess_power: excess * rescale,
                        measured,
                    })
                    .collect(),
                hum_bands,
                loudness: if any_measured {
                    LoudnessSource::Measured
                } else {
                    LoudnessSource::Estimated
                },
            }
        })
        .collect();
    let floor_power = match floor_db {
        Some(floor) => db_to_power(floor),
        None => drafts.iter().map(|draft| draft.quietest).sum::<f32>() + ASSUMED_ROOM_FLOOR,
    };
    Loudness {
        groups,
        floor_power,
    }
}

pub(crate) fn rpm_ratios(record: &RunRecord, speeds: &[u8]) -> Vec<f32> {
    record
        .groups
        .iter()
        .zip(speeds)
        .map(|(group, percent)| {
            let full = mean_rpm_at(&group.sweep, 100.0);
            if full <= 0.0 {
                1.0
            } else {
                (mean_rpm_at(&group.sweep, f32::from(*percent)) / full).clamp(0.0, 1.0)
            }
        })
        .collect()
}

pub(crate) fn cpu_side(record: &RunRecord) -> Option<TempSensor> {
    let mut loaded = record
        .points
        .iter()
        .filter(|point| point.source == Some(HeatSource::Cpu))
        .peekable();
    let enough =
        loaded.peek().is_none() || loaded.all(|point| point.values.contains_key(&Quantity::Liquid));
    let liquid = record.baseline.contains_key(&Quantity::Liquid) && enough;
    if liquid {
        Some(TempSensor::Liquid)
    } else {
        record
            .baseline
            .contains_key(&Quantity::Cpu)
            .then_some(TempSensor::Cpu)
    }
}

/// Below this many watts over idle, a point's power says too little to scale by.
const MIN_LOAD_WATTS: f32 = 5.0;
const HEAT_SCALE_LIMITS: (f32, f32) = (0.5, 2.0);

/// The watts a source's fitted rises refer to: what it drew with every fan
/// at full speed, or failing that the most it drew at any point.
fn reference_power(record: &RunRecord, source: HeatSource) -> Option<f32> {
    let powered = || {
        record
            .points
            .iter()
            .filter(|point| point.source == Some(source) && !point.limit_reached)
            .filter(|point| point.load_threads.is_none())
            .filter_map(|point| Some((point, point.power_w?)))
    };
    powered()
        .find(|(point, _)| point.speeds.iter().all(|speed| *speed == 100))
        .map(|(_, power)| power)
        .or_else(|| powered().map(|(_, power)| power).reduce(f32::max))
}

/// What a point's rises are multiplied by to make them the rises the
/// reference heat would have given. A CPU does not draw the same power at
/// every fan setting, and a game does not hold a graphics card steady.
fn heat_scale(record: &RunRecord, source: HeatSource, point: &SteadyPoint) -> f32 {
    power_scale(record, source, point.power_w)
}

fn power_scale(record: &RunRecord, source: HeatSource, power_w: Option<f32>) -> f32 {
    let scale = || {
        let idle = *record.idle_power.get(&source)?;
        let reference = reference_power(record, source)? - idle;
        let actual = power_w? - idle;
        (reference >= MIN_LOAD_WATTS && actual >= MIN_LOAD_WATTS)
            .then(|| (reference / actual).clamp(HEAT_SCALE_LIMITS.0, HEAT_SCALE_LIMITS.1))
    };
    scale().unwrap_or(1.0)
}

fn heat_watts(record: &RunRecord) -> BTreeMap<HeatSource, HeatWatts> {
    [HeatSource::Cpu, HeatSource::Gpu]
        .into_iter()
        .filter_map(|source| {
            let idle = *record.idle_power.get(&source)?;
            let load = reference_power(record, source)?;
            Some((source, HeatWatts { idle, load }))
        })
        .collect()
}

/// A first CPU point that read this much warmer or cooler the second time
/// says the run was too unsteady to correct for.
pub(crate) const DRIFT_CORRECTABLE: f32 = 3.0;
/// A part-load point is only worth using if it really ran at part of the
/// load and its rise is plausible.
const PART_LOAD_HEAT: (f32, f32) = (0.2, 0.85);
const PART_LOAD_MAX_RISE: f32 = 1.25;

fn cpu_reference(record: &RunRecord, part_load: bool) -> Option<&SteadyPoint> {
    record.points.iter().find(|point| {
        point.source == Some(HeatSource::Cpu)
            && !point.limit_reached
            && point.load_threads.is_some() == part_load
            && point.speeds.iter().all(|speed| *speed == 100)
    })
}

fn first_reference(record: &RunRecord) -> Option<&SteadyPoint> {
    cpu_reference(record, false)
}

/// A point's rise in a reading as the reference heat would have given it,
/// with the room's part taken out.
///
/// A point taken at part of the load is set against the part-load point
/// with every fan at full speed. Fewer busy cores run hotter for each
/// watt, which is not the fans' doing and drops out of that difference.
/// What slower fans add grows with all the heat the cooler carries, idle
/// heat included, so the difference is scaled by total watts.
fn reference_rise(
    record: &RunRecord,
    source: HeatSource,
    quantity: Quantity,
    point: &SteadyPoint,
) -> Option<f32> {
    let baseline = *record.baseline.get(&quantity)?;
    let value = |point: &SteadyPoint| point.values.get(&quantity).copied();
    let room = |point: &SteadyPoint| match source {
        HeatSource::Cpu => drift_at(record, quantity, point),
        HeatSource::Gpu => 0.0,
    };
    let at_full_load = |point: &SteadyPoint| {
        Some((value(point)? - baseline) * heat_scale(record, source, point) - room(point))
    };
    if point.load_threads.is_none() {
        return at_full_load(point);
    }
    let part = cpu_reference(record, true)?;
    let watts = match (reference_power(record, source), point.power_w) {
        (Some(full), Some(own)) if own >= MIN_LOAD_WATTS => {
            (full / own).clamp(HEAT_SCALE_LIMITS.0, HEAT_SCALE_LIMITS.1)
        }
        _ => 1.0,
    };
    // The room moves a reading by the same amount at any load, so its part
    // comes out before the difference is scaled.
    let slower_fans = (value(point)? - value(part)? - (room(point) - room(part))) * watts;
    Some(at_full_load(first_reference(record)?)? + slower_fans)
}

/// The first CPU point as it read when the fan points were done, or as it
/// first read where it was not measured again.
fn latest_reference(record: &RunRecord) -> Option<&SteadyPoint> {
    record
        .reference_repeat
        .as_ref()
        .filter(|point| !point.limit_reached)
        .or_else(|| first_reference(record))
}

/// How much more the CPU warmed for each watt than in an earlier test at the
/// same fan speeds, in percent. `None` where the two have no point under
/// full load in common.
pub fn warmer_than(before: &RunRecord, now: &RunRecord) -> Option<f32> {
    let per_watt = |record: &RunRecord, point: &SteadyPoint| {
        let rise = point.values.get(&Quantity::Cpu)? - record.baseline.get(&Quantity::Cpu)?;
        let watts = point.power_w? - record.idle_power.get(&HeatSource::Cpu)?;
        (watts >= MIN_LOAD_WATTS && rise > 1.0).then_some(rise / watts)
    };
    let full_load = |record: &RunRecord| -> Vec<SteadyPoint> {
        let points = record.points.iter().chain(record.reference_repeat.as_ref());
        points
            .filter(|point| {
                point.source == Some(HeatSource::Cpu)
                    && point.load_threads.is_none()
                    && !point.limit_reached
            })
            .cloned()
            .collect()
    };
    let earlier = full_load(before);
    // The last they have in common, where the cooler has warmed the longest.
    full_load(now).iter().rev().find_map(|point| {
        let same = earlier.iter().find(|known| known.speeds == point.speeds)?;
        Some(100.0 * (per_watt(now, point)? / per_watt(before, same)? - 1.0))
    })
}

/// How much warmer a reading was when the first CPU point was measured
/// again, at the same watts: `(seconds into the run at the first, at the
/// second, degrees)`. The room, or the PC as a whole, warmed meanwhile.
pub(crate) fn drift(record: &RunRecord, quantity: Quantity) -> Option<(f32, f32, f32)> {
    let first = first_reference(record)?;
    let again = record
        .reference_repeat
        .as_ref()
        .filter(|point| !point.limit_reached)?;
    let baseline = record.baseline.get(&quantity)?;
    let rise = |point: &SteadyPoint| {
        Some((point.values.get(&quantity)? - baseline) * heat_scale(record, HeatSource::Cpu, point))
    };
    Some((first.at_s?, again.at_s?, rise(again)? - rise(first)?))
}

/// The part of a CPU point's rise that is the room's doing, taking the room
/// to have moved evenly between the two readings of the first point.
fn drift_at(record: &RunRecord, quantity: Quantity, point: &SteadyPoint) -> f32 {
    let share = || {
        let (from, to, degrees) = drift(record, quantity)?;
        let usable =
            quantity != Quantity::GpuFan && degrees.abs() <= DRIFT_CORRECTABLE && to > from;
        let at = point.at_s.filter(|_| usable)?;
        Some(degrees * ((at - from) / (to - from)).clamp(0.0, 1.0))
    };
    share().unwrap_or(0.0)
}

fn part_load(record: &RunRecord, side: Option<TempSensor>) -> Option<PartLoad> {
    let (threads, point) = record.part_load.as_ref()?;
    // Whichever reading of the first point is nearer in time, so the room
    // has moved as little as possible between the two.
    let apart = |reference: &&SteadyPoint| {
        reference
            .at_s
            .zip(point.at_s)
            .map_or(f32::MAX, |(a, b)| (a - b).abs())
    };
    let again = record
        .reference_repeat
        .as_ref()
        .filter(|point| !point.limit_reached);
    let reference = first_reference(record)
        .into_iter()
        .chain(again)
        .min_by(|a, b| apart(a).total_cmp(&apart(b)))?;
    let idle_w = *record.idle_power.get(&HeatSource::Cpu)?;
    let heat_share = (point.power_w? - idle_w) / (reference.power_w? - idle_w);
    let idle_c = *record.baseline.get(&Quantity::Cpu)?;
    let cpu = |point: &SteadyPoint| point.values.get(&Quantity::Cpu).copied();
    let rise_share = match side? {
        TempSensor::Liquid => {
            let idle_gap = idle_c - record.baseline.get(&Quantity::Liquid)?;
            let gap = cpu(point)? - point.values.get(&Quantity::Liquid)?;
            (gap - idle_gap) / (record.cpu_gap? - idle_gap)
        }
        TempSensor::Cpu => (cpu(point)? - idle_c) / (cpu(reference)? - idle_c),
        TempSensor::Gpu => return None,
    };
    let usable = (PART_LOAD_HEAT.0..=PART_LOAD_HEAT.1).contains(&heat_share)
        && rise_share > 0.0
        && rise_share <= PART_LOAD_MAX_RISE;
    usable.then_some(PartLoad {
        threads: *threads,
        heat_share,
        rise_share,
    })
}

fn fit_quantity(record: &RunRecord, source: HeatSource, quantity: Quantity) -> Option<ThermalFit> {
    record.baseline.get(&quantity)?;
    let all: Vec<(bool, FitPoint)> = record
        .points
        .iter()
        .filter(|point| point.source == Some(source) && !point.limit_reached)
        .filter_map(|point| {
            let is_check = !record.fans_together
                && point.speeds.iter().all(|speed| *speed == HEAT_MID_PERCENT);
            Some((
                is_check,
                FitPoint {
                    rpm_ratio: rpm_ratios(record, &point.speeds),
                    rise: reference_rise(record, source, quantity, point)?,
                },
            ))
        })
        .collect();
    let unknowns = record.groups.len() + 1;
    let held_out = all.iter().filter(|(is_check, _)| !is_check).count() >= unknowns;
    let check = all
        .iter()
        .find(|(is_check, _)| *is_check && held_out)
        .map(|(_, point)| point.clone());
    let points: Vec<FitPoint> = all
        .into_iter()
        .filter(|(is_check, _)| !(*is_check && held_out))
        .map(|(_, point)| point)
        .collect();
    let fitted = if record.fans_together {
        thermal::fit_together(&points)?
    } else {
        thermal::fit(&points, check.as_ref())?
    };
    Some(ThermalFit {
        source,
        quantity,
        base_rise: fitted.base,
        sensitivity: fitted.sensitivity,
        residual: fitted.residual,
    })
}

fn as_fit(fit: &ThermalFit) -> Fit {
    Fit {
        base: fit.base_rise,
        sensitivity: fit.sensitivity.clone(),
        residual: fit.residual,
    }
}

fn idle_fractions(
    record: &RunRecord,
    fits: &[ThermalFit],
    side: Option<TempSensor>,
) -> BTreeMap<HeatSource, f32> {
    let Some(idle) = &record.idle_min else {
        return BTreeMap::new();
    };
    let ratios = rpm_ratios(record, &idle.speeds);
    [
        (HeatSource::Cpu, side.map(Quantity::from)),
        (HeatSource::Gpu, Some(Quantity::Gpu)),
    ]
    .into_iter()
    .filter_map(|(source, quantity)| {
        let quantity = quantity?;
        let fit = fits
            .iter()
            .find(|fit| fit.source == source && fit.quantity == quantity)?;
        let slow = thermal::slowdown(&as_fit(fit), &ratios);
        if slow < MIN_IDLE_SLOWDOWN {
            return None;
        }
        let rise = idle.values.get(&quantity)? - record.baseline.get(&quantity)?;
        Some((source, (rise / slow).clamp(0.0, 1.0)))
    })
    .collect()
}

/// A pump moves heat, so slowing it cannot cost an idle PC more than a loaded
/// one. Where it seems to, another program was busy meanwhile, and the cost
/// under load says what it is at idle: as much less as there is less heat.
fn believable_idle_cost(
    record: &RunRecord,
    reference: &SteadyPoint,
    costs: &[PumpCost],
    idle_cost: f32,
) -> f32 {
    let slowest = costs.iter().filter(|cost| !cost.limit_reached);
    let Some(slowest) = slowest.min_by_key(|cost| cost.percent) else {
        return idle_cost;
    };
    let loaded = (slowest.loop_rise + slowest.cpu_rise).max(0.0);
    let idle_w = record.idle_power.get(&HeatSource::Cpu);
    let Some((idle_w, load_w)) = idle_w
        .zip(reference.power_w)
        .filter(|(_, load)| *load > 0.0)
    else {
        return idle_cost.min(loaded.max(PUMP_COST_NOISE));
    };
    if idle_cost <= loaded.max(PUMP_COST_NOISE) {
        return idle_cost;
    }
    loaded * (idle_w / load_w).min(1.0)
}

/// What slowing the pump cost, against the first CPU point, where
/// everything ran at full. All at the reference watts, like the fan fits.
fn pump_profile(record: &RunRecord, side: Option<TempSensor>) -> Option<PumpProfile> {
    let info = record.pump.as_ref()?;
    if record.pump_points.is_empty() {
        return None;
    }
    // The pump points follow the fan points, so the first point as it was
    // measured again is the closer comparison.
    // A Pump part has one point with the pump at full, at speeds of its own.
    let reference = latest_reference(record).or_else(|| {
        let points = record.points.iter();
        let mut loaded = points.filter(|point| point.source == Some(HeatSource::Cpu));
        loaded.find(|point| !point.limit_reached && point.load_threads.is_none())
    })?;
    let reference_scale = heat_scale(record, HeatSource::Cpu, reference);
    let cpu_idle = *record.baseline.get(&Quantity::Cpu)?;
    let cpu_reference = (reference.values.get(&Quantity::Cpu)? - cpu_idle) * reference_scale;
    let liquid_idle = record
        .baseline
        .get(&Quantity::Liquid)
        .filter(|_| side == Some(TempSensor::Liquid));
    let costs: Vec<PumpCost> = record
        .pump_points
        .iter()
        .filter(|point| !point.idle)
        .filter_map(|point| {
            let scale = power_scale(record, HeatSource::Cpu, point.power_w);
            let split = liquid_idle.and_then(|idle| {
                let slowed = point.values.get(&Quantity::Liquid)? - idle;
                let full = (reference.values.get(&Quantity::Liquid)? - idle) * reference_scale;
                let idle_gap = cpu_idle - idle;
                let over_liquid = (point.gap? - idle_gap) * scale - (record.cpu_gap? - idle_gap);
                Some((slowed * scale - full, over_liquid))
            });
            let (loop_rise, cpu_rise) = match split {
                Some(split) => split,
                None => {
                    let slowed = point.values.get(&Quantity::Cpu)? - cpu_idle;
                    (0.0, slowed * scale - cpu_reference)
                }
            };
            Some(PumpCost {
                percent: point.percent,
                rpm: point.rpm,
                loop_rise,
                cpu_rise,
                limit_reached: point.limit_reached,
                low_confidence: point.low_confidence,
            })
        })
        .collect();
    let idle_cost = record
        .pump_points
        .iter()
        .find(|point| point.idle)
        .zip(record.idle_min.as_ref())
        .and_then(|(slowed, full)| {
            Some(slowed.values.get(&Quantity::Cpu)? - full.values.get(&Quantity::Cpu)?)
        });
    let idle_cost = idle_cost.map(|cost| believable_idle_cost(record, reference, &costs, cost));
    Some(PumpProfile {
        device_id: info.device_id.clone(),
        min_rpm: info.min_rpm,
        max_rpm: info.max_rpm,
        costs,
        idle_cost,
        whine: pump_whine(&record.sounds),
        unheard_up_to: None,
    })
}

/// Speeds the pump was heard to whine at, each as the quieter speeds on
/// either side of it. Only the unloaded sweep counts, where nothing but the
/// pump changed.
fn pump_whine(sounds: &[SoundSample]) -> Vec<(u8, u8)> {
    let mut heard: BTreeMap<u8, Vec<(f32, f32)>> = BTreeMap::new();
    for sound in sounds
        .iter()
        .filter(|sound| sound.phase == TuningPhase::Pump && !sound.loaded && sound.usable)
    {
        let Some(percent) = sound.pump_percent else {
            continue;
        };
        let tone = sound
            .tones
            .iter()
            .map(|tone| tone.prominence_db)
            // Nothing fainter is reported, so its absence says no more than this.
            .fold(TONE_DB, f32::max);
        heard
            .entry(percent)
            .or_default()
            .push((tone, sound.level_db));
    }
    // The least of the windows, so one passing noise is not taken for a whine.
    let least: Vec<(u8, f32, f32)> = heard
        .into_iter()
        .map(|(percent, windows)| {
            let least = |value: fn(&(f32, f32)) -> f32| {
                windows.iter().map(value).fold(f32::INFINITY, f32::min)
            };
            (percent, least(|window| window.0), least(|window| window.1))
        })
        .collect();
    let percents: Vec<u8> = least.iter().map(|(percent, ..)| *percent).collect();
    (0..least.len())
        .filter(|index| {
            beside(&percents, *index).is_some_and(|(below, above)| {
                let (below, at, above) = (least[below], least[*index], least[above]);
                at.1 >= below.1.max(above.1) + WHINE_TONE_DB
                    || at.2 >= below.2.max(above.2) + WHINE_LEVEL_DB
            })
        })
        .map(|index| (percents[index - 1], percents[index + 1]))
        .collect()
}

/// What the Sound part adds to what slowing the pump costs.
fn heard_pump(mut pump: PumpProfile, sound: &SoundRecord) -> PumpProfile {
    let samples = sound.pump_samples();
    // A single speed beside the slowest cannot show a whine, and says less
    // than the Pump part did.
    if samples.len() > 2 {
        pump.whine = pump_whine(&samples);
        pump.unheard_up_to = sound.pump_unheard_up_to();
    }
    pump
}

fn pump_model(pump: &PumpProfile) -> PumpModel {
    let mut costs: Vec<(f32, f32, f32)> = pump
        .costs
        .iter()
        .filter(|cost| !cost.limit_reached)
        .map(|cost| (f32::from(cost.percent), cost.loop_rise, cost.cpu_rise))
        .collect();
    costs.sort_by(|a, b| a.0.total_cmp(&b.0));
    PumpModel {
        costs,
        barred_up_to: pump
            .costs
            .iter()
            .filter(|cost| cost.limit_reached)
            .map(|cost| cost.percent)
            .max(),
        idle_cost: pump.idle_cost,
        whine: pump.whine.clone(),
        unheard_up_to: pump.unheard_up_to,
    }
}

/// The temperature the CPU held itself at by giving up power: load points
/// that ended at one CPU temperature although their cooling differed. The
/// cooling is the liquid's temperature where it is read, and otherwise the
/// rise the CPU would have shown had it kept its full power.
///
/// Without a liquid reading, one point is enough when it is the hottest and
/// the CPU plainly shed power there: at the watts of the first point it
/// would have run that many degrees hotter, and it did not.
pub(crate) fn cpu_limit(record: &RunRecord, side: Option<TempSensor>) -> Option<f32> {
    shown_limit(record, side).or(record.known_cpu_limit)
}

/// The limit this run shows by itself.
pub fn own_cpu_limit(record: &RunRecord) -> Option<f32> {
    shown_limit(record, cpu_side(record))
}

fn shown_limit(record: &RunRecord, side: Option<TempSensor>) -> Option<f32> {
    let idle = *record.baseline.get(&Quantity::Cpu)?;
    let liquid = side == Some(TempSensor::Liquid);
    // (CPU temperature, cooling, degrees avoided by shedding power)
    let points: Vec<(f32, f32, f32)> = record
        .points
        .iter()
        .filter(|point| point.source == Some(HeatSource::Cpu) && !point.limit_reached)
        // A limit shows at full load; under part of it the CPU has room.
        .filter(|point| point.load_threads.is_none())
        .filter_map(|point| {
            let cpu = *point.values.get(&Quantity::Cpu)?;
            if liquid {
                let cooling = *point.values.get(&Quantity::Liquid)?;
                let room = drift_at(record, Quantity::Liquid, point);
                return Some((cpu, cooling - room, 0.0));
            }
            let scaled = (cpu - idle) * heat_scale(record, HeatSource::Cpu, point);
            let room = drift_at(record, Quantity::Cpu, point);
            Some((cpu, scaled - room, scaled - (cpu - idle)))
        })
        .collect();
    let hottest = points.iter().map(|point| point.0).reduce(f32::max)?;
    let held: Vec<(f32, f32, f32)> = points
        .into_iter()
        .filter(|point| hottest - point.0 <= CPU_LIMIT_BAND)
        .collect();
    let cooling = held.iter().map(|point| point.1);
    let spread = cooling.clone().reduce(f32::max)? - cooling.reduce(f32::min)?;
    let shed_power = held.iter().any(|point| point.2 > CPU_LIMIT_COOLING_SPREAD);
    // The hottest of them: one that ended a little cooler had not quite
    // reached the limit.
    let limited = shed_power || (held.len() >= 2 && spread > CPU_LIMIT_COOLING_SPREAD);
    limited.then_some(hottest)
}

/// The model the optimizer works on, rebuilt from what a profile stores.
pub fn plant(profile: &CoolingProfile) -> Plant {
    let side = profile.cpu_side.map(Quantity::from);
    let model = |source: HeatSource| {
        let pick = |quantity: Option<Quantity>| {
            profile
                .fits
                .iter()
                .find(|fit| fit.source == source && Some(fit.quantity) == quantity)
                .map(as_fit)
        };
        SourceModel {
            side: pick(side),
            gpu_temp: pick(Some(Quantity::Gpu)),
            gpu_fan: pick(Some(Quantity::GpuFan)),
        }
    };
    let has_gpu = profile.fits.iter().any(|fit| fit.source == HeatSource::Gpu);
    Plant {
        groups: profile
            .groups
            .iter()
            .map(|group| {
                let usable = group
                    .steps
                    .iter()
                    .filter(|step| step.pwm_percent >= group.min_percent);
                GroupModel {
                    min_percent: group.min_percent,
                    rpm: usable
                        .clone()
                        .map(|step| {
                            let mean = step.rpm.iter().map(|rpm| f32::from(*rpm)).sum::<f32>()
                                / step.rpm.len().max(1) as f32;
                            (f32::from(step.pwm_percent), mean)
                        })
                        .collect(),
                    excess: usable
                        .map(|step| (f32::from(step.pwm_percent), step.excess_power))
                        .collect(),
                }
            })
            .collect(),
        floor_power: profile.floor_power,
        cpu: model(HeatSource::Cpu),
        gpu: has_gpu.then(|| model(HeatSource::Gpu)),
        cpu_side: profile.cpu_side,
        cpu_gap: profile.cpu_gap,
        gaming_cpu_gap: profile.gaming_cpu_gap,
        loop_from_pauses: profile.loop_from_pauses,
        cpu_limit: profile.cpu_limit,
        cpu_watts: profile.heat_watts.get(&HeatSource::Cpu).copied(),
        pump: profile.pump.as_ref().map(pump_model),
        part_load: profile
            .part_load
            .map(|part| (part.heat_share, part.rise_share)),
        baseline: profile.baseline.clone(),
        idle_fraction: profile.idle_fraction.clone(),
        floors: floors(profile),
        loads: profile.loads.clone(),
    }
}

/// The light and medium loads of the Fans and CPU part. A step cut short by
/// a limit is left out: its temperature says nothing about its speed.
fn measured_loads(record: &RunRecord) -> Vec<MeasuredLoad> {
    [ExtraKind::LightLoad, ExtraKind::MediumLoad]
        .into_iter()
        .filter_map(|kind| {
            let points: Vec<&SteadyPoint> = record
                .extra_points
                .iter()
                .filter(|extra| extra.kind == kind && !extra.point.limit_reached)
                .map(|extra| &extra.point)
                .collect();
            let (points, warmed) = without_the_repeat(points);
            let watts: Vec<f32> = points.iter().filter_map(|point| point.power_w).collect();
            let steps: Vec<LoadStep> = points
                .iter()
                .filter_map(|point| {
                    Some(LoadStep {
                        speeds: point.speeds.clone(),
                        cpu_c: *point.values.get(&Quantity::Cpu)? - warmed(point),
                    })
                })
                .collect();
            (steps.len() > 1).then(|| MeasuredLoad {
                watts: (!watts.is_empty()).then(|| watts.iter().sum::<f32>() / watts.len() as f32),
                steps,
            })
        })
        .collect()
}

/// The points of one load without the first one's repeat, and how much
/// warmer the air going into the PC had made each by the time it was taken.
fn without_the_repeat(
    mut points: Vec<&SteadyPoint>,
) -> (Vec<&SteadyPoint>, impl Fn(&SteadyPoint) -> f32) {
    let repeated = |points: &[&SteadyPoint]| {
        let (first, last) = (points.first()?, points.last()?);
        (points.len() > 2 && first.speeds == last.speeds).then_some(())?;
        let cpu = |point: &SteadyPoint| point.values.get(&Quantity::Cpu).copied();
        Some((first.at_s?, last.at_s?, cpu(last)? - cpu(first)?))
    };
    let moved = repeated(&points).filter(|(from, to, _)| to > from);
    if moved.is_some() {
        points.pop();
    }
    let warmed = move |point: &SteadyPoint| {
        let share = || {
            let (from, to, degrees) = moved.filter(|moved| moved.2.abs() <= DRIFT_CORRECTABLE)?;
            Some(degrees * ((point.at_s? - from) / (to - from)).clamp(0.0, 1.0))
        };
        share().unwrap_or(0.0)
    };
    (points, warmed)
}

/// Speed combinations no mode runs under a source's full load.
fn floors(profile: &CoolingProfile) -> Vec<(HeatSource, Vec<u8>)> {
    let mut list = Vec::new();
    for point in &profile.points {
        let Some(source) = point.source else {
            continue;
        };
        if point.limit_reached || point.blocked {
            list.push((source, point.speeds.clone()));
        }
        // A board or drive sensor over its ceiling with several groups
        // slowed. A group is let off where the same load ran it as slowly
        // and the sensor stayed cool. The others may be the one it needs,
        // so none of them runs as slowly there.
        if !point.blocked {
            continue;
        }
        for (group, speed) in point.speeds.iter().enumerate() {
            let let_off = profile.points.iter().any(|other| {
                other.source == point.source
                    && other.load_threads == point.load_threads
                    && !other.limit_reached
                    && !other.blocked
                    && other.speeds.get(group).is_some_and(|slow| slow <= speed)
            });
            if !let_off && *speed < 100 {
                let mut alone = vec![100; point.speeds.len()];
                alone[group] = *speed;
                list.push((source, alone));
            }
        }
    }
    list
}

/// The minimum speeds a Game part takes over from this Fans and CPU part.
pub fn game_seed(record: &RunRecord) -> GameSeed {
    GameSeed {
        group_min: loudness(record)
            .groups
            .iter()
            .map(|group| group.min_percent)
            .collect(),
    }
}

/// One record from the two parts of a full test. `None` when they were not
/// run on the same fans in the same order.
pub fn merge_game(fans_cpu: &RunRecord, game: &RunRecord) -> Option<RunRecord> {
    if !same_fans(&fans_cpu.groups, &game.groups) {
        return None;
    }
    let mut merged = fans_cpu.clone();
    // Each part measured its own idle baseline. The difference between them is
    // the room, so the game's readings are moved to the first part's room.
    let shifted = |values: &BTreeMap<Quantity, f32>| -> BTreeMap<Quantity, f32> {
        values
            .iter()
            .map(|(quantity, value)| {
                let moved = fans_cpu
                    .baseline
                    .get(quantity)
                    .zip(game.baseline.get(quantity))
                    .map_or(0.0, |(first, second)| first - second);
                (*quantity, value + moved)
            })
            .collect()
    };
    let graphics = game
        .points
        .iter()
        .filter(|point| point.source == Some(HeatSource::Gpu));
    merged.points.extend(graphics.map(|point| SteadyPoint {
        values: shifted(&point.values),
        // The parts have separate clocks.
        at_s: None,
        ..point.clone()
    }));
    merged
        .extra_points
        .extend(game.extra_points.iter().map(|extra| ExtraPoint {
            kind: extra.kind,
            pump_percent: extra.pump_percent,
            point: SteadyPoint {
                values: shifted(&extra.point.values),
                at_s: None,
                ..extra.point.clone()
            },
        }));
    for (sensor, source) in &game.sources {
        merged
            .sources
            .entry(*sensor)
            .or_insert_with(|| source.clone());
    }
    for (quantity, value) in &game.baseline {
        merged.baseline.entry(*quantity).or_insert(*value);
    }
    for (source, watts) in &game.idle_power {
        merged.idle_power.entry(*source).or_insert(*watts);
    }
    for drive in &game.drives {
        if !merged.drives.contains(drive) {
            merged.drives.push(drive.clone());
        }
    }
    merged.sounds.extend(game.sounds.iter().cloned());
    merged.gaming_cpu_gap = game.gaming_cpu_gap;
    merged.gpu_phase_ran = game.gpu_phase_ran;
    merged.phase_notes.extend(game.phase_notes.iter().copied());
    merged
        .board_limits
        .extend(game.board_limits.iter().cloned());
    Some(merged)
}

pub fn same_fans(a: &[GroupRecord], b: &[GroupRecord]) -> bool {
    let fans = |groups: &[GroupRecord]| -> Vec<(String, u8)> {
        groups
            .iter()
            .map(|group| (group.device_id.clone(), group.fan_count))
            .collect()
    };
    fans(a) == fans(b)
}

/// Lets the groups that get loud when they speed up quickly take the time
/// they were heard to need. Performance keeps its pace: it is there for the
/// load that is about to come.
fn soften_ramps(plan: &mut ModePlan, profile: &CoolingProfile) {
    let Some(sound) = &profile.sound else {
        return;
    };
    if !matches!(plan.mode, CoolingMode::Quiet | CoolingMode::Normal) {
        return;
    }
    let softened: Vec<Option<CurveResponse>> = profile
        .groups
        .iter()
        .zip(&plan.groups)
        .map(|(group, setting)| {
            let GroupSetting::Curve { sensor, .. } = setting else {
                return None;
            };
            let slowly = quiet_ramp(sound, &group.device_id)?;
            let usual = response_for(plan, profile.cpu_limit, *sensor)?;
            (usual.up_percent_per_second > slowly).then_some(CurveResponse {
                up_percent_per_second: slowly,
                ..usual
            })
        })
        .collect();
    if softened.iter().any(Option::is_some) {
        plan.group_responses = softened;
    }
}

/// Where two groups were heard to amplify each other, lets the one that
/// costs less noise run a little faster, so that they do not turn alike.
/// Performance keeps its speeds: it is not there to be quiet.
fn keep_apart(plan: &mut ModePlan, profile: &CoolingProfile) {
    let Some(sound) = &profile.sound else {
        return;
    };
    if !matches!(plan.mode, CoolingMode::Quiet | CoolingMode::Normal) {
        return;
    }
    // A pair that was heard to stay as loud with one of them faster gains
    // nothing from it.
    let helps = |clash: &&lianli_shared::tuning::SoundClash| {
        let still = |apart: f32| apart >= AMPLIFIED_DB && apart > clash.louder_db - AMPLIFIED_DB;
        !clash.apart_db.is_some_and(still)
    };
    let pairs = sound.clashes.iter().filter(|clash| !clash.pump);
    for clash in pairs.filter(helps) {
        let place = |id: &String| {
            let mut groups = profile.groups.iter();
            groups.position(|group| group.device_id == *id)
        };
        let [first, second] = &clash.device_ids[..] else {
            continue;
        };
        let (Some(first), Some(second)) = (place(first), place(second)) else {
            continue;
        };
        let loudest = |group: usize| {
            let steps = profile.groups[group].steps.iter();
            steps.map(|step| step.excess_power).fold(0.0, f32::max)
        };
        let (stays, moves) = if loudest(first) > loudest(second) {
            (first, second)
        } else {
            (second, first)
        };
        let (
            Some(GroupSetting::Curve {
                sensor: a,
                points: held,
            }),
            Some(GroupSetting::Curve {
                sensor: b,
                points: moved,
            }),
        ) = (plan.groups.get(stays), plan.groups.get(moves))
        else {
            continue;
        };
        if a != b {
            continue;
        }
        let band = f32::from(clash.low_percent) - 2.5..=f32::from(clash.high_percent) + 2.5;
        let raised = raised_apart(held, moved, &band);
        plan.groups[moves] = GroupSetting::Curve {
            sensor: *b,
            points: raised,
        };
    }
}

/// Marks the groups that Quiet and Balanced never run alike where they
/// amplify each other, so that nothing is claimed that does not hold.
fn note_kept_apart(profile: &mut CoolingProfile) {
    let place = |groups: &[GroupProfile], id: &String| {
        let mut groups = groups.iter();
        groups.position(|group| group.device_id == *id)
    };
    let plans: Vec<&ModePlan> = profile
        .modes
        .iter()
        .filter(|plan| matches!(plan.mode, CoolingMode::Quiet | CoolingMode::Normal))
        .collect();
    let Some(sound) = &mut profile.sound else {
        return;
    };
    for clash in sound.clashes.iter_mut().filter(|clash| !clash.pump) {
        let [first, second] = &clash.device_ids[..] else {
            continue;
        };
        let (Some(first), Some(second)) = (
            place(&profile.groups, first),
            place(&profile.groups, second),
        ) else {
            continue;
        };
        let band = f32::from(clash.low_percent)..=f32::from(clash.high_percent);
        clash.kept_apart = plans.iter().all(|plan| {
            let (
                Some(GroupSetting::Curve {
                    sensor: a,
                    points: one,
                }),
                Some(GroupSetting::Curve {
                    sensor: b,
                    points: other,
                }),
            ) = (plan.groups.get(first), plan.groups.get(second))
            else {
                return false;
            };
            a == b
                && (20..=100).all(|celsius| {
                    let one = interpolate(one, celsius as f32);
                    let other = interpolate(other, celsius as f32);
                    let both = band.contains(&one) && band.contains(&other);
                    !both || (one - other).abs() >= f32::from(APART_PERCENT) / 2.0
                })
        });
    }
}

/// `moved` with every speed inside the band that is close to the other
/// curve's raised past it. Never lower than it was, and never falling.
fn raised_apart(
    held: &[(f32, f32)],
    moved: &[(f32, f32)],
    band: &std::ops::RangeInclusive<f32>,
) -> Vec<(f32, f32)> {
    let known = || held.iter().chain(moved).map(|point| point.0);
    let (Some(from), Some(to)) = (known().reduce(f32::min), known().reduce(f32::max)) else {
        return moved.to_vec();
    };
    // Curves can come close to each other between their points too.
    let between = (from.ceil() as i32..to as i32).map(|celsius| celsius as f32);
    let mut at: Vec<f32> = known().chain(between).collect();
    at.sort_by(f32::total_cmp);
    at.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    let mut fastest = 0.0f32;
    let apart = f32::from(APART_PERCENT);
    let raised = at
        .into_iter()
        .map(|celsius| {
            let other = interpolate(held, celsius);
            let own = interpolate(moved, celsius);
            let alike = band.contains(&own) && band.contains(&other) && (own - other).abs() < apart;
            let speed = if alike {
                (other + apart).min(100.0).max(own)
            } else {
                own
            };
            fastest = fastest.max(speed);
            (celsius, fastest)
        })
        .collect();
    fewer_points(raised)
}

/// The same curve without the points that lie on the line between others. A
/// point is never dropped where that would lower the curve by more than a
/// hair.
fn fewer_points(points: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    const HAIR_PERCENT: f32 = 0.3;
    let mut kept: Vec<(f32, f32)> = Vec::new();
    let mut from = 0;
    while from < points.len() {
        kept.push(points[from]);
        let fits = |to: &usize| {
            let line = [points[from], points[*to]];
            points[from + 1..*to]
                .iter()
                .all(|point| (interpolate(&line, point.0) - point.1).abs() <= HAIR_PERCENT)
        };
        from = (from + 1..points.len())
            .take_while(fits)
            .last()
            .unwrap_or(from + 1);
    }
    kept
}

/// The speeds each mode gives at a light and at a heavy load, to be played
/// and listened to.
pub fn playbacks(profile: &CoolingProfile) -> Vec<Playback> {
    // The last is where the CPU sits under full load, or close to it: the
    // loudest a mode gets for long.
    let hottest = profile.cpu_limit.unwrap_or(85.0).clamp(76.0, 95.0);
    let played_at = [55, 75, hottest.round() as u8];
    let listened = [
        CoolingMode::Quiet,
        CoolingMode::Normal,
        CoolingMode::Performance,
    ];
    let at = |setting: &GroupSetting, celsius: u8| match setting {
        GroupSetting::Constant { percent } => Some(*percent),
        GroupSetting::Curve {
            sensor: TempSensor::Cpu,
            points,
        } => Some(interpolate(points, f32::from(celsius)).round() as u8),
        _ => None,
    };
    let mut found: Vec<Playback> = Vec::new();
    for plan in profile
        .offered()
        .iter()
        .filter(|plan| listened.contains(&plan.mode))
    {
        for cpu_c in played_at {
            let fans = plan.groups.iter().zip(&profile.groups);
            let playback = Playback {
                mode: plan.mode,
                cpu_c,
                fans: fans
                    .map(|(setting, group)| match setting {
                        GroupSetting::Untouched => group.min_percent,
                        _ => at(setting, cpu_c)
                            .unwrap_or_else(|| slowest_worth_running(group, profile.floor_power)),
                    })
                    .collect(),
                pump: plan.pump.as_ref().and_then(|setting| at(setting, cpu_c)),
            };
            let same =
                |other: &Playback| (&other.fans, other.pump) == (&playback.fans, playback.pump);
            if !found.iter().any(same) {
                found.push(playback);
            }
        }
    }
    found
}

/// Each group with the slowest speed a mode gives it.
pub(crate) fn least_speeds(profile: &CoolingProfile) -> Vec<(String, u8)> {
    profile
        .groups
        .iter()
        .map(|group| {
            let slowest = slowest_worth_running(group, profile.floor_power);
            (group.device_id.clone(), slowest)
        })
        .collect()
}

pub fn build_profile(record: RunRecord) -> CoolingProfile {
    build_profile_with_parts(record, None, None)
}

/// `pump_part` is a finished Pump part. It carries its own reference points,
/// so what it says about the pump does not depend on the other parts' room.
/// `sound` is already merged into `record`, and is here for what it says of
/// single fans and the pump.
pub fn build_profile_with_parts(
    mut record: RunRecord,
    pump_part: Option<&RunRecord>,
    sound: Option<&SoundRecord>,
) -> CoolingProfile {
    let stuck = PhaseNote::PumpNotFollowing;
    if let Some(part) = pump_part {
        record.phase_notes.retain(|note| *note != stuck);
        if part.phase_notes.contains(&stuck) {
            record.phase_notes.push(stuck);
        }
    }
    let pump_part = pump_part.and_then(|part| pump_profile(part, cpu_side(part)));
    let Loudness {
        groups,
        floor_power,
    } = loudness(&record);
    let side = cpu_side(&record);
    let quantities: Vec<Quantity> = side
        .map(Quantity::from)
        .into_iter()
        .chain([Quantity::Gpu, Quantity::GpuFan])
        .collect();
    let fits: Vec<ThermalFit> = [HeatSource::Cpu, HeatSource::Gpu]
        .into_iter()
        .flat_map(|source| {
            quantities
                .iter()
                .filter_map(|quantity| fit_quantity(&record, source, *quantity))
                .collect::<Vec<_>>()
        })
        .collect();
    let idle_fraction = idle_fractions(&record, &fits, side);

    let mut profile = CoolingProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        created_unix: record.created_unix,
        depth: record.depth,
        groups,
        sources: record.sources.clone(),
        cpu_side: side,
        cpu_gap: record.cpu_gap,
        loop_from_pauses: false,
        cpu_limit: cpu_limit(&record, side),
        gaming_cpu_gap: record.gaming_cpu_gap,
        cpu_load_threads: record.cpu_load_threads,
        baseline: record.baseline.clone(),
        floor_power,
        exponent: EXPONENT,
        idle_fraction,
        heat_watts: heat_watts(&record),
        fits,
        points: record.points.clone(),
        modes: Vec::new(),
        findings: Vec::new(),
        pump: pump_part
            .or_else(|| pump_profile(&record, side))
            .map(|pump| match sound {
                Some(sound) => heard_pump(pump, sound),
                None => pump,
            }),
        room_drift: side
            .and_then(|side| drift(&record, side.into()))
            .map(|drift| drift.2),
        part_load: part_load(&record, side),
        burst: record.burst.clone(),
        sound: sound.map(sound_profile),
        loads: measured_loads(&record),
        helps: parts_helped(&record),
        checks: Vec::new(),
        part_sources: BTreeMap::new(),
        part_dates: BTreeMap::new(),
        imported: None,
    };
    let plant = plant(&profile);
    let least = least_speeds(&profile);
    profile.modes = CoolingMode::BUILT
        .into_iter()
        .map(|mode| {
            let mut plan = build_mode(&plant, &profile.groups, mode, record.gpu_phase_ran);
            tune_response(&mut plan, profile.cpu_limit, record.burst.as_ref());
            add_part_legs(&mut plan, &profile.helps, &least);
            if record.fans_together && mode != CoolingMode::Full {
                guard_card(&mut plan, &profile, &least);
            }
            for (group, setting) in plan.groups.iter_mut().enumerate() {
                let has_legs = plan.also.get(group).is_some_and(|legs| !legs.is_empty());
                if (has_legs || record.fans_together) && *setting == GroupSetting::Untouched {
                    *setting = bare_curve(&profile, least[group].1);
                }
            }
            keep_apart(&mut plan, &profile);
            soften_ramps(&mut plan, &profile);
            plan
        })
        .collect();
    note_kept_apart(&mut profile);
    profile.findings = crate::findings::findings(&record, &profile, &plant);
    profile
}

/// Lets every group answer to a hot graphics card. A quick calibration does
/// not know which of them feed it.
fn guard_card(plan: &mut ModePlan, profile: &CoolingProfile, least: &[(String, u8)]) {
    plan.also.resize(least.len(), Vec::new());
    if !profile.sources.contains_key(&TempSensor::Gpu) {
        return;
    }
    let (from, knots) = protection_floor(TempSensor::Gpu);
    for (legs, (_, least)) in plan.also.iter_mut().zip(least) {
        let least = f32::from(*least);
        let points = std::iter::once((from, least))
            .chain(knots.map(|(celsius, percent)| (celsius, percent.max(least))))
            .collect();
        legs.push(PlanLeg {
            follows: LegSource::Sensor(TempSensor::Gpu),
            points,
        });
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use crate::thermal::feature;
    use lianli_shared::sensors::{NvidiaMetric, SensorSource};

    pub const PERCENTS: [u8; 9] = [20, 25, 35, 45, 55, 65, 75, 85, 100];

    pub fn sweep(slow_fan: Option<usize>) -> Vec<RawSweepStep> {
        PERCENTS
            .iter()
            .map(|percent| RawSweepStep {
                pwm_percent: *percent,
                rpm: (0..3)
                    .map(|fan| {
                        let rpm = u16::from(*percent) * 20;
                        if slow_fan == Some(fan) {
                            rpm * 6 / 10
                        } else {
                            rpm
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    fn group(index: usize, slow_fan: Option<usize>) -> GroupRecord {
        GroupRecord {
            device_id: format!("wireless:0{index}"),
            name: format!("Group {index}"),
            fan_count: 3,
            sweep: sweep(slow_fan),
            stalled_at: None,
            levels_db: vec![None; PERCENTS.len()],
            tones_db: Vec::new(),
            chosen_min: None,
        }
    }

    fn ratio(percent: u8) -> f32 {
        f32::from(percent) / 100.0
    }

    fn slow(sensitivity: [f32; 3], speeds: &[u8]) -> f32 {
        sensitivity
            .iter()
            .zip(speeds)
            .map(|(s, percent)| s * feature(ratio(*percent)))
            .sum()
    }

    const PLAN: [[u8; 3]; 5] = [
        [100, 100, 100],
        [30, 100, 100],
        [100, 30, 100],
        [100, 100, 30],
        [60, 60, 60],
    ];

    /// A Quick run on a PC where group 0 cools the liquid, group 1 the
    /// graphics card and group 2 nothing; fan 2 of group 1 is slow.
    pub fn record() -> RunRecord {
        let mut points = Vec::new();
        for speeds in PLAN {
            let liquid = 30.0 + 6.0 + slow([4.0, 0.3, 0.0], &speeds);
            points.push(SteadyPoint {
                source: Some(HeatSource::Cpu),
                speeds: speeds.to_vec(),
                values: BTreeMap::from([
                    (Quantity::Liquid, liquid),
                    (Quantity::Cpu, liquid + 35.0),
                    (Quantity::Gpu, 40.0 + 1.0 + slow([0.0, 0.2, 0.0], &speeds)),
                    (Quantity::GpuFan, 30.0),
                ]),
                limit_reached: false,
                low_confidence: false,
                power_w: None,
                blocked: false,
                extras: BTreeMap::new(),
                at_s: None,
                load_threads: None,
            });
        }
        for speeds in PLAN {
            let liquid = 30.0 + 3.0 + slow([2.0, 0.2, 0.0], &speeds);
            points.push(SteadyPoint {
                source: Some(HeatSource::Gpu),
                speeds: speeds.to_vec(),
                values: BTreeMap::from([
                    (Quantity::Liquid, liquid),
                    (Quantity::Cpu, liquid + 20.0),
                    (Quantity::Gpu, 40.0 + 25.0 + slow([0.5, 5.0, 0.0], &speeds)),
                    (
                        Quantity::GpuFan,
                        30.0 + 40.0 + slow([0.0, 20.0, 0.0], &speeds),
                    ),
                ]),
                limit_reached: false,
                low_confidence: false,
                power_w: None,
                blocked: false,
                extras: BTreeMap::new(),
                at_s: None,
                load_threads: None,
            });
        }
        let idle_speeds = [20u8, 20, 20];
        RunRecord {
            depth: TuningDepth::Quick,
            created_unix: 1_798_000_000,
            groups: vec![group(0, None), group(1, Some(2)), group(2, None)],
            sources: BTreeMap::from([
                (
                    TempSensor::Liquid,
                    SensorSource::WirelessCoolant {
                        device_id: "hydroshift:1".into(),
                    },
                ),
                (
                    TempSensor::Gpu,
                    SensorSource::NvidiaGpu {
                        gpu_index: 0,
                        metric: NvidiaMetric::Temp,
                    },
                ),
            ]),
            baseline: BTreeMap::from([
                (Quantity::Liquid, 30.0),
                (Quantity::Cpu, 45.0),
                (Quantity::Gpu, 40.0),
                (Quantity::GpuFan, 30.0),
            ]),
            idle_power: BTreeMap::new(),
            floor_db: None,
            mic_rejected: None,
            idle_min: Some(SteadyPoint {
                source: None,
                speeds: idle_speeds.to_vec(),
                values: BTreeMap::from([
                    (
                        Quantity::Liquid,
                        30.0 + 0.2 * slow([4.0, 0.3, 0.0], &idle_speeds),
                    ),
                    (
                        Quantity::Gpu,
                        40.0 + 0.2 * slow([0.5, 5.0, 0.0], &idle_speeds),
                    ),
                ]),
                limit_reached: false,
                low_confidence: false,
                power_w: None,
                blocked: false,
                extras: BTreeMap::new(),
                at_s: None,
                load_threads: None,
            }),
            points,
            cpu_load_threads: 16,
            cpu_gap: Some(35.0),
            gaming_cpu_gap: Some(20.0),
            phase_notes: Vec::new(),
            board_limits: Vec::new(),
            pump_points: Vec::new(),
            pump: None,
            aio_header_fans: false,
            gpu_phase_ran: true,
            reference_repeat: None,
            part_load: None,
            burst: None,
            extra_points: Vec::new(),
            drives: Vec::new(),
            sounds: Vec::new(),
            fans_together: false,
            known_cpu_limit: None,
        }
    }

    pub fn group_profiles() -> Vec<GroupProfile> {
        build_profile(record()).groups
    }

    /// What the third calibration on real hardware measured (2026-12-26): a
    /// Ryzen 7 9800X3D under a 360 mm cooler with no liquid reading. Groups
    /// in order: two rear intake fans, three fans on the radiator, three
    /// bottom intake fans.
    pub fn hardware_run() -> RunRecord {
        let sweep = |fans: usize, rpm: [u16; 9]| -> Vec<RawSweepStep> {
            [11u8, 25, 35, 45, 55, 65, 75, 85, 100]
                .into_iter()
                .zip(rpm)
                .map(|(pwm_percent, rpm)| RawSweepStep {
                    pwm_percent,
                    rpm: vec![rpm; fans],
                })
                .collect()
        };
        let group = |name: &str, fans: usize, rpm: [u16; 9]| GroupRecord {
            device_id: format!("wireless:{name}"),
            name: name.into(),
            fan_count: fans as u8,
            sweep: sweep(fans, rpm),
            stalled_at: None,
            levels_db: vec![None; 9],
            tones_db: Vec::new(),
            chosen_min: None,
        };
        let point = |source, speeds: [u8; 3], cpu: f32, watts: f32| SteadyPoint {
            source,
            speeds: speeds.to_vec(),
            values: BTreeMap::from([(Quantity::Cpu, cpu)]),
            limit_reached: false,
            low_confidence: false,
            power_w: Some(watts),
            blocked: false,
            extras: BTreeMap::new(),
            at_s: None,
            load_threads: None,
        };
        let cpu = Some(HeatSource::Cpu);
        RunRecord {
            depth: TuningDepth::Quick,
            created_unix: 1_798_322_886,
            groups: vec![
                group(
                    "rear",
                    2,
                    [223, 546, 775, 1015, 1223, 1474, 1691, 1939, 2292],
                ),
                group(
                    "radiator",
                    3,
                    [376, 611, 782, 949, 1119, 1287, 1456, 1635, 1731],
                ),
                group(
                    "bottom",
                    3,
                    [226, 550, 773, 990, 1236, 1473, 1702, 1940, 2248],
                ),
            ],
            sources: BTreeMap::from([(
                TempSensor::Cpu,
                SensorSource::Hwmon {
                    name: "k10temp".into(),
                    label: "temp1".into(),
                    device_path: String::new(),
                },
            )]),
            baseline: BTreeMap::from([(Quantity::Cpu, 42.9)]),
            idle_power: BTreeMap::from([(HeatSource::Cpu, 31.1)]),
            floor_db: None,
            mic_rejected: None,
            idle_min: Some(point(None, [11, 11, 11], 43.9, 31.1)),
            points: vec![
                point(cpu, [100, 100, 100], 83.2, 136.0),
                point(cpu, [30, 100, 100], 83.6, 135.9),
                point(cpu, [100, 30, 100], 85.1, 134.4),
                point(cpu, [100, 100, 30], 84.7, 135.4),
                point(cpu, [60, 60, 60], 84.6, 132.7),
            ],
            cpu_load_threads: 16,
            cpu_gap: None,
            gaming_cpu_gap: None,
            phase_notes: Vec::new(),
            board_limits: Vec::new(),
            pump_points: Vec::new(),
            pump: None,
            aio_header_fans: false,
            gpu_phase_ran: false,
            reference_repeat: None,
            part_load: None,
            burst: None,
            extra_points: Vec::new(),
            drives: Vec::new(),
            sounds: Vec::new(),
            fans_together: false,
            known_cpu_limit: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::record;
    use super::*;
    use lianli_shared::tuning::{CoolingMode, HeatWatts, LoudnessSource, PROFILE_SCHEMA_VERSION};

    const IDLE_WATTS: f32 = 40.0;
    const LOAD_WATTS: f32 = 150.0;

    /// The test kit's run with the CPU's power recorded: every CPU point at
    /// the same load.
    fn with_cpu_power(mut record: RunRecord) -> RunRecord {
        record.idle_power.insert(HeatSource::Cpu, IDLE_WATTS);
        for point in &mut record.points {
            if point.source == Some(HeatSource::Cpu) {
                point.power_w = Some(LOAD_WATTS);
            }
        }
        record
    }

    /// Makes one CPU point look as it would had the CPU given off only
    /// `share` of its heat there: every rise and the power shrink together.
    fn sag(record: &mut RunRecord, cpu_point: usize, share: f32) {
        let baseline = record.baseline.clone();
        let point = record
            .points
            .iter_mut()
            .filter(|point| point.source == Some(HeatSource::Cpu))
            .nth(cpu_point)
            .unwrap();
        for (quantity, value) in &mut point.values {
            let idle = baseline[quantity];
            *value = idle + (*value - idle) * share;
        }
        point.power_w = Some(IDLE_WATTS + (LOAD_WATTS - IDLE_WATTS) * share);
    }

    fn cpu_fit(profile: &CoolingProfile) -> (f32, Vec<f32>) {
        let fit = fit(profile, HeatSource::Cpu, Quantity::Liquid);
        (fit.base_rise, fit.sensitivity.clone())
    }

    fn close(a: &(f32, Vec<f32>), b: &(f32, Vec<f32>), tolerance: f32) -> bool {
        (a.0 - b.0).abs() <= tolerance
            && a.1
                .iter()
                .zip(&b.1)
                .all(|(a, b)| (a - b).abs() <= tolerance)
    }

    #[test]
    fn a_point_taken_at_less_heat_is_scaled_to_the_reference_heat() {
        let steady = build_profile(with_cpu_power(record()));
        let mut sagged = with_cpu_power(record());
        sag(&mut sagged, 1, 0.8);
        let corrected = build_profile(sagged.clone());
        assert!(
            close(&cpu_fit(&corrected), &cpu_fit(&steady), 0.02),
            "{:?} against {:?}",
            cpu_fit(&corrected),
            cpu_fit(&steady)
        );

        // The same readings without their watts give a different, wrong fit.
        for point in &mut sagged.points {
            point.power_w = None;
        }
        let blind = build_profile(sagged);
        assert!(!close(&cpu_fit(&blind), &cpu_fit(&steady), 0.2));
    }

    #[test]
    fn the_profile_keeps_the_watts_the_fit_refers_to() {
        let profile = build_profile(with_cpu_power(record()));
        assert_eq!(
            profile.heat_watts.get(&HeatSource::Cpu),
            Some(&HeatWatts {
                idle: IDLE_WATTS,
                load: LOAD_WATTS
            })
        );
        assert!(!profile.heat_watts.contains_key(&HeatSource::Gpu));
        assert!(build_profile(record()).heat_watts.is_empty());
    }

    #[test]
    fn an_implausible_power_reading_does_not_scale_a_point() {
        let steady = build_profile(with_cpu_power(record()));
        let mut odd = with_cpu_power(record());
        // Barely above idle: dividing by it would blow the rise up.
        odd.points
            .iter_mut()
            .filter(|point| point.source == Some(HeatSource::Cpu))
            .nth(2)
            .unwrap()
            .power_w = Some(IDLE_WATTS + 2.0);
        assert!(close(
            &cpu_fit(&build_profile(odd)),
            &cpu_fit(&steady),
            0.02
        ));
    }

    fn fit(profile: &CoolingProfile, source: HeatSource, quantity: Quantity) -> &ThermalFit {
        profile
            .fits
            .iter()
            .find(|fit| fit.source == source && fit.quantity == quantity)
            .unwrap()
    }

    #[test]
    fn build_profile_from_synthetic_record() {
        let profile = build_profile(record());
        assert_eq!(profile.schema_version, PROFILE_SCHEMA_VERSION);
        assert_eq!(profile.cpu_side, Some(TempSensor::Liquid));
        let modes: Vec<CoolingMode> = profile.modes.iter().map(|mode| mode.mode).collect();
        assert_eq!(modes, CoolingMode::BUILT);
        let side = fit(&profile, HeatSource::Cpu, Quantity::Liquid);
        assert!((side.base_rise - 6.0).abs() < 0.6, "{side:?}");
        for (got, want) in side.sensitivity.iter().zip([4.0, 0.3, 0.0]) {
            assert!((got - want).abs() < 0.6, "{side:?}");
        }
        assert!(side.residual.unwrap() < 0.5);
        let card = fit(&profile, HeatSource::Gpu, Quantity::GpuFan);
        assert!((card.sensitivity[1] - 20.0).abs() < 0.6, "{card:?}");
        assert!((profile.idle_fraction[&HeatSource::Cpu] - 0.2).abs() < 0.05);
        assert!((profile.idle_fraction[&HeatSource::Gpu] - 0.2).abs() < 0.05);
    }

    #[test]
    fn a_mode_is_played_no_slower_than_it_runs() {
        let mut record = record();
        record.groups[1].chosen_min = Some(60);
        let played = playbacks(&build_profile(record));
        assert!(!played.is_empty());
        for playback in played {
            assert!(playback.fans[1] >= 60, "{playback:?}");
        }
    }

    #[test]
    fn groups_carry_minimum_and_estimated_loudness() {
        let profile = build_profile(record());
        let group = &profile.groups[0];
        assert_eq!(group.min_percent, 20);
        assert_eq!(group.loudness, LoudnessSource::Estimated);
        assert_eq!(group.steps[0].excess_power, 0.0);
        assert!(group
            .steps
            .windows(2)
            .all(|pair| pair[1].excess_power > pair[0].excess_power));
        assert!(profile.floor_power > 0.0);
    }

    #[test]
    fn measured_levels_replace_the_estimate() {
        let mut record = record();
        record.floor_db = Some(-50.0);
        record.groups[0].levels_db = (0..9).map(|step| Some(-50.0 + 2.0 * step as f32)).collect();
        let profile = build_profile(record);
        assert_eq!(profile.groups[0].loudness, LoudnessSource::Measured);
        assert!(profile.groups[0].steps.iter().all(|step| step.measured));
        assert_eq!(profile.groups[1].loudness, LoudnessSource::Estimated);
        assert!((profile.floor_power - crate::loudness::db_to_power(-50.0)).abs() < 1e-9);
        let measured_top = profile.groups[0].steps.last().unwrap().excess_power;
        let estimated_top = profile.groups[1].steps.last().unwrap().excess_power;
        assert!(
            (estimated_top / measured_top - 1.0).abs() < 0.5,
            "{estimated_top} {measured_top}"
        );
    }

    #[test]
    fn hum_step_becomes_a_band_with_rpm() {
        let mut record = record();
        record.floor_db = Some(-60.0);
        let mut levels: Vec<Option<f32>> =
            (0..9).map(|step| Some(-58.0 + 3.0 * step as f32)).collect();
        levels[4] = Some(-58.0 + 12.0 + 6.0);
        record.groups[0].levels_db = levels;
        let profile = build_profile(record);
        let band = &profile.groups[0].hum_bands[0];
        assert_eq!((band.low_percent, band.high_percent), (50, 60));
        assert_eq!((band.low_rpm, band.high_rpm), (1000, 1200));
    }

    #[test]
    fn limit_reached_points_are_floors_not_fit_data() {
        let mut record = record();
        record.points[1].limit_reached = true;
        record.points[1].values.insert(Quantity::Liquid, 48.0);
        let profile = build_profile(record);
        assert!(profile.fits.iter().all(|fit| {
            fit.source != HeatSource::Cpu || fit.quantity != Quantity::Liquid || fit.base_rise < 8.0
        }));
        let plant = plant(&profile);
        assert_eq!(plant.floors, vec![(HeatSource::Cpu, vec![30, 100, 100])]);
    }

    #[test]
    fn a_real_run_ranks_the_radiator_first_and_the_rear_intake_last() {
        let profile = build_profile(super::testkit::hardware_run());
        let fit = fit(&profile, HeatSource::Cpu, Quantity::Cpu);
        let [rear, radiator, bottom] = fit.sensitivity[..] else {
            panic!("{fit:?}");
        };
        assert!((fit.base_rise - 40.3).abs() < 0.3, "{fit:?}");
        assert!((1.8..3.0).contains(&radiator), "{fit:?}");
        assert!((0.7..1.4).contains(&bottom), "{fit:?}");
        assert!((0.1..0.5).contains(&rear), "{fit:?}");
        // Its hottest points sat within a degree of each other on nearly
        // the same watts, which is no evidence of a limit.
        assert_eq!(profile.cpu_limit, None);
    }

    /// The real run with two points added at half load, twenty watts
    /// lighter: every fan at full speed, then the radiator group slowed,
    /// which costs 2 °C there. `room` is how much warmer the first point
    /// reads when it is measured again forty minutes later.
    fn with_part_load_points(room: f32) -> RunRecord {
        let mut record = super::testkit::hardware_run();
        record.points[0].at_s = Some(1000.0);
        let at = |seconds: f32, speeds: [u8; 3], cpu: f32| {
            let mut point = record.points[0].clone();
            point.at_s = Some(seconds);
            point.speeds = speeds.to_vec();
            point.load_threads = Some(8);
            point.power_w = Some(110.0);
            let warmed = room * (seconds - 1000.0) / 2400.0;
            point.values.insert(Quantity::Cpu, cpu + warmed);
            point
        };
        let reference = at(1400.0, [100, 100, 100], 75.0);
        let slowed = at(2200.0, [100, 35, 100], 77.0);
        let mut again = record.points[0].clone();
        again.at_s = Some(3400.0);
        *again.values.get_mut(&Quantity::Cpu).unwrap() += room;
        record.part_load = Some((8, reference.clone()));
        record.points.extend([reference, slowed]);
        record.reference_repeat = Some(again);
        record
    }

    #[test]
    fn a_warming_room_is_taken_out_of_a_part_load_point_before_it_is_scaled() {
        let steady = build_profile(with_part_load_points(0.0));
        let warming = build_profile(with_part_load_points(3.0));
        assert!((warming.room_drift.unwrap() - 3.0).abs() < 0.01);
        let radiator =
            |profile: &CoolingProfile| fit(profile, HeatSource::Cpu, Quantity::Cpu).sensitivity[1];
        assert!(
            (radiator(&warming) - radiator(&steady)).abs() < 0.03,
            "{} against {}",
            radiator(&warming),
            radiator(&steady)
        );
    }

    #[test]
    fn the_part_load_point_is_set_against_the_full_load_point_nearest_in_time() {
        let mut record = super::testkit::hardware_run();
        record.points[0].at_s = Some(1000.0);
        let mut part = record.points[0].clone();
        part.at_s = Some(1400.0);
        part.load_threads = Some(8);
        part.power_w = Some(110.0);
        part.values.insert(Quantity::Cpu, 75.0);
        record.points.insert(1, part.clone());
        record.part_load = Some((8, part));
        // Forty minutes on the room is 3 °C warmer and so is the repeat.
        let mut again = record.points[0].clone();
        again.at_s = Some(3400.0);
        again.values.insert(Quantity::Cpu, 86.2);
        record.reference_repeat = Some(again);
        let share = build_profile(record).part_load.expect("part load");
        let expected = (75.0 - 42.9) / (83.2 - 42.9);
        assert!((share.rise_share - expected).abs() < 0.005, "{share:?}");
    }

    #[test]
    fn without_liquid_the_cpu_is_the_side_sensor() {
        let mut record = record();
        record.baseline.remove(&Quantity::Liquid);
        for point in record.points.iter_mut().chain(record.idle_min.iter_mut()) {
            point.values.remove(&Quantity::Liquid);
        }
        let profile = build_profile(record);
        assert_eq!(profile.cpu_side, Some(TempSensor::Cpu));
        assert!(profile
            .fits
            .iter()
            .any(|fit| fit.source == HeatSource::Cpu && fit.quantity == Quantity::Cpu));
    }
}
