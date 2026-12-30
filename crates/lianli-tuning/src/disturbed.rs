//! Tells from the power the CPU drew whether another program was busy during
//! a part. The load threads give way to everything else, so a busy program
//! takes power away from a full load and adds it to a medium one.

use crate::mode_check::TriedModes;
use crate::profile::{ExtraKind, RunRecord};
use lianli_shared::tuning::{
    CheckedLoad, CoolingFinding, HeatSource, Quantity, SteadyPoint, TuningPart,
};
use lianli_shared::ui_message::UiMessage;

/// One load in a clean run stays within about 3%.
const SAME_POWER: f32 = 0.06;
const SAME_POWER_WATTS: f32 = 4.0;
/// A CPU this close to where it holds itself draws what the cooling allows.
const CLEAR_OF_LIMIT: f32 = 2.0;
/// Stands in for the limit of a CPU that was never seen at one.
const LIMIT_UNSEEN: f32 = 80.0;

/// The parts that load the CPU, each as it was last run.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadedParts<'a> {
    pub fans_cpu: Option<&'a RunRecord>,
    pub pump: Option<&'a RunRecord>,
    pub modes: Option<&'a TriedModes>,
}

#[derive(Debug, Clone, PartialEq)]
struct Drawn {
    load: CheckedLoad,
    speeds: Vec<u8>,
    pump: u8,
    cpu_c: f32,
    watts: f32,
}

impl Drawn {
    fn of(load: CheckedLoad, point: &SteadyPoint, pump: u8) -> Option<Self> {
        let settled = !(point.limit_reached || point.blocked || point.low_confidence);
        (settled && point.source == Some(HeatSource::Cpu)).then_some(())?;
        Some(Self {
            load,
            speeds: point.speeds.clone(),
            pump,
            cpu_c: *point.values.get(&Quantity::Cpu)?,
            watts: point.power_w?,
        })
    }

    fn cooled_less_than(&self, other: &Self) -> bool {
        let mut fans = self.speeds.iter().zip(&other.speeds);
        let no_faster = fans.all(|(own, others)| own <= others) && self.pump <= other.pump;
        no_faster && (&self.speeds, self.pump) != (&other.speeds, other.pump)
    }
}

fn of_record(record: &RunRecord) -> Vec<Drawn> {
    let at_full = |point: &&SteadyPoint| point.load_threads.is_none();
    let full = record.points.iter().chain(&record.reference_repeat);
    let full = full
        .filter(at_full)
        .filter_map(|point| Drawn::of(CheckedLoad::Full, point, 100));
    let held = record.points.first().filter(at_full);
    let slowed_pump = record.pump_points.iter().filter_map(|point| {
        let settled = !(point.idle || point.limit_reached || point.low_confidence);
        Some(Drawn {
            load: CheckedLoad::Full,
            speeds: held.filter(|_| settled)?.speeds.clone(),
            pump: point.percent,
            cpu_c: *point.values.get(&Quantity::Cpu)?,
            watts: point.power_w?,
        })
    });
    let medium = record.extra_points.iter().filter_map(|extra| {
        matches!(
            extra.kind,
            ExtraKind::MediumLoad | ExtraKind::PumpMediumLoad
        )
        .then(|| {
            Drawn::of(
                CheckedLoad::Medium,
                &extra.point,
                extra.pump_percent.unwrap_or(100),
            )
        })?
    });
    full.chain(slowed_pump).chain(medium).collect()
}

fn of_modes(tried: &TriedModes) -> Vec<Drawn> {
    let settled = tried
        .steps
        .iter()
        .filter(|step| !(step.limit_reached || step.unsure));
    settled
        .filter_map(|step| {
            Some(Drawn {
                load: step.load,
                speeds: step.speeds.clone(),
                pump: step.pump_percent.unwrap_or(100),
                cpu_c: step.cpu_c,
                watts: step.power_w?,
            })
        })
        .collect()
}

fn far_apart(low: f32, high: f32) -> bool {
    high - low >= SAME_POWER_WATTS && high - low >= SAME_POWER * low
}

/// The least and the most one load drew within a part, where neither the
/// cooling nor the CPU's own limit accounts for the difference.
fn changed_within(drawn: &[Drawn], limit: Option<f32>) -> Option<(f32, f32)> {
    let free_below = limit.unwrap_or(LIMIT_UNSEEN) - CLEAR_OF_LIMIT;
    let pairs = drawn
        .iter()
        .flat_map(|less| drawn.iter().map(move |more| (less, more)));
    pairs
        .filter(|(less, more)| less.load == more.load && far_apart(less.watts, more.watts))
        .filter(|(less, more)| {
            less.cpu_c.max(more.cpu_c) < free_below || more.cooled_less_than(less)
        })
        .map(|(less, more)| (less.watts, more.watts))
        .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
}

fn usual_medium(drawn: &[Drawn]) -> Option<f32> {
    let medium = drawn
        .iter()
        .filter(|drawn| drawn.load == CheckedLoad::Medium);
    let mut watts: Vec<f32> = medium.map(|drawn| drawn.watts).collect();
    watts.sort_by(f32::total_cmp);
    watts.get(watts.len() / 2).copied()
}

/// One finding for each part another program probably disturbed.
pub fn disturbed(parts: LoadedParts<'_>, limit: Option<f32>) -> Vec<CoolingFinding> {
    let parts: Vec<(TuningPart, Vec<Drawn>)> = [
        (TuningPart::FansCpu, parts.fans_cpu.map(of_record)),
        (TuningPart::Pump, parts.pump.map(of_record)),
        (TuningPart::Modes, parts.modes.map(of_modes)),
    ]
    .into_iter()
    .filter_map(|(part, drawn)| Some((part, drawn?)))
    .collect();
    let calmest = parts
        .iter()
        .filter_map(|(_, drawn)| usual_medium(drawn))
        .min_by(f32::total_cmp);
    parts
        .iter()
        .filter_map(|(part, drawn)| {
            if let Some((low, high)) = changed_within(drawn, limit) {
                let message = format!("The same CPU load drew {low:.0} W at one time and {high:.0} W at another. Another program was probably busy meanwhile, so these figures are less reliable. Close programs that work in the background and run this calibration again");
                let ui = UiMessage::new("daemon.tuning.finding.loadUnsteady");
                return Some(finding("loadUnsteady", ui, message, *part, (low, high)));
            }
            let (low, high) = calmest.zip(usual_medium(drawn))?;
            far_apart(low, high).then(|| {
                let message = format!("Medium CPU load drew {high:.0} W here and {low:.0} W in another calibration. Another program was probably busy during this one, so its figures are less reliable. Close programs that work in the background and run this calibration again");
                let ui = UiMessage::new("daemon.tuning.finding.loadHigher");
                finding("loadHigher", ui, message, *part, (low, high))
            })
        })
        .collect()
}

fn finding(
    code: &str,
    ui: UiMessage,
    message: String,
    part: TuningPart,
    (low, high): (f32, f32),
) -> CoolingFinding {
    CoolingFinding {
        code: code.into(),
        message,
        ui: ui
            .param("low", format!("{low:.0}"))
            .param("high", format!("{high:.0}")),
        device_id: None,
        part: Some(part),
    }
}

#[cfg(test)]
mod tests;
