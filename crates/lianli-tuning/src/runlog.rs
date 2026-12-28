//! The second-by-second record of a run, as CSV.

use crate::conductor::{ClientInput, FanCommand, Observation, PumpCommand};
use crate::limits::board_ceiling;
use lianli_shared::tuning::TuningStatus;

/// Turns ticks into rows. It remembers the drives it has seen so that each
/// keeps its number when another one's reading goes missing.
#[derive(Debug, Default)]
pub struct RunLog {
    groups: usize,
    drives: Vec<String>,
}

impl RunLog {
    pub fn new(groups: usize) -> Self {
        Self {
            groups,
            drives: Vec::new(),
        }
    }

    pub fn header(&self) -> String {
        let mut columns: Vec<String> = [
            "t_s", "phase", "step", "load", "threads", "cpu_c", "gpu_c", "liquid_c", "cpu_w",
            "gpu_w", "cpu_use", "gpu_use", "gpu_fan",
        ]
        .map(String::from)
        .into();
        for group in 1..=self.groups {
            columns.push(format!("g{group}_cmd"));
            columns.push(format!("g{group}_rpm"));
        }
        columns.extend(["board", "mic_db", "pump_cmd", "pump_rpm"].map(String::from));
        columns.join(",")
    }

    pub fn row(
        &mut self,
        obs: &Observation,
        client: &ClientInput,
        fans: &FanCommand,
        pump: PumpCommand,
        status: &TuningStatus,
    ) -> String {
        let number =
            |value: Option<f32>| value.map_or(String::new(), |value| format!("{value:.1}"));
        let mut cells = vec![
            format!("{:.0}", obs.now_s),
            status.phase.map_or(String::new(), phase_name),
            status.step.to_string(),
            u8::from(status.wants_cpu_load).to_string(),
            status.cpu_load_threads.to_string(),
            number(obs.cpu_c),
            number(obs.gpu_c),
            number(obs.liquid_c),
            number(obs.cpu_power_w),
            number(obs.gpu_power_w),
            number(obs.cpu_usage),
            number(obs.gpu_usage),
            number(obs.gpu_fan_percent),
        ];
        for group in 0..self.groups {
            cells.push(match fans {
                FanCommand::Percent(speeds) => speeds
                    .get(group)
                    .map_or(String::new(), |percent| percent.to_string()),
                FanCommand::Each(fans) => fans.get(group).map_or(String::new(), |fans| {
                    if fans.iter().all(|percent| *percent == fans[0]) {
                        fans[0].to_string()
                    } else {
                        fans.map(|percent| percent.to_string()).join("/")
                    }
                }),
                FanCommand::Full => "100".into(),
                FanCommand::Release => String::new(),
            });
            let rpm = obs.rpm.get(group).and_then(Option::as_ref);
            cells.push(rpm.map_or(String::new(), |fans| {
                let fans: Vec<String> = fans.iter().map(u16::to_string).collect();
                fans.join("/")
            }));
        }
        let board: Vec<String> = obs
            .extras
            .iter()
            .map(|extra| format!("{}={:.1}", self.public_name(&extra.name), extra.celsius))
            .collect();
        cells.push(board.join(";"));
        cells.push(number(client.loudness.as_ref().map(|heard| heard.level_db)));
        cells.push(match pump {
            PumpCommand::Leave => String::new(),
            PumpCommand::Percent(percent) => percent.to_string(),
            PumpCommand::Full => "100".into(),
        });
        cells.push(obs.pump_rpm.map_or(String::new(), |rpm| rpm.to_string()));
        cells.join(",")
    }

    /// Board inputs keep their plain names. A drive's name is its model, which
    /// is not for an export.
    fn public_name(&mut self, name: &str) -> String {
        if board_ceiling(name).is_some() {
            return name.replace([',', ';', '='], " ");
        }
        let index = match self.drives.iter().position(|known| known == name) {
            Some(index) => index,
            None => {
                self.drives.push(name.to_owned());
                self.drives.len() - 1
            }
        };
        format!("Drive {}", index + 1)
    }
}

fn phase_name(phase: lianli_shared::tuning::TuningPhase) -> String {
    serde_json::to_value(phase)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conductor::ExtraReading;
    use lianli_shared::tuning::{LoudnessReport, TuningPhase};

    fn extra(name: &str, celsius: f32) -> ExtraReading {
        ExtraReading {
            name: name.into(),
            celsius,
            ceiling: 100.0,
        }
    }

    fn cell<'a>(header: &'a str, row: &'a str, column: &str) -> &'a str {
        let index = header.split(',').position(|name| name == column).unwrap();
        row.split(',').nth(index).unwrap()
    }

    #[test]
    fn a_row_carries_what_was_observed_asked_and_heard() {
        let mut log = RunLog::new(2);
        let obs = Observation {
            now_s: 61.02,
            cpu_c: Some(71.26),
            cpu_power_w: Some(88.0),
            pump_rpm: Some(3000),
            rpm: vec![Some(vec![780, 790]), None],
            extras: vec![extra("MOS", 55.5), extra("Fast 2TB", 41.0)],
            ..Observation::default()
        };
        let client = ClientInput {
            loudness: Some(LoudnessReport {
                step_id: 1,
                level_db: -42.25,
                spread_db: 0.5,
                ..LoudnessReport::default()
            }),
            ..ClientInput::default()
        };
        let status = TuningStatus {
            phase: Some(TuningPhase::CpuHeat),
            step: 31,
            wants_cpu_load: true,
            cpu_load_threads: 4,
            ..TuningStatus::default()
        };
        let fans = FanCommand::Percent(vec![30, 60]);
        let row = log.row(&obs, &client, &fans, PumpCommand::Percent(50), &status);
        let header = log.header();
        let cell = |column| cell(&header, &row, column);

        assert_eq!(row.split(',').count(), header.split(',').count());
        assert_eq!(
            (cell("t_s"), cell("phase"), cell("step")),
            ("61", "cpu_heat", "31")
        );
        assert_eq!((cell("load"), cell("threads")), ("1", "4"));
        assert_eq!((cell("cpu_c"), cell("cpu_w")), ("71.3", "88.0"));
        assert_eq!((cell("gpu_c"), cell("liquid_c")), ("", ""));
        assert_eq!((cell("g1_cmd"), cell("g1_rpm")), ("30", "780/790"));
        assert_eq!((cell("g2_cmd"), cell("g2_rpm")), ("60", ""));
        assert_eq!((cell("pump_cmd"), cell("pump_rpm")), ("50", "3000"));
        assert_eq!(cell("board"), "MOS=55.5;Drive 1=41.0");
        assert_eq!(cell("mic_db"), "-42.2");
    }

    #[test]
    fn a_drive_keeps_its_number_and_never_shows_its_model() {
        let mut log = RunLog::new(0);
        let mut board = |extras: Vec<ExtraReading>| {
            let obs = Observation {
                extras,
                ..Observation::default()
            };
            let row = log.row(
                &obs,
                &ClientInput::default(),
                &FanCommand::Full,
                PumpCommand::Leave,
                &TuningStatus::default(),
            );
            row.split(',').rev().nth(3).unwrap().to_owned()
        };
        assert_eq!(
            board(vec![extra("Fast 2TB", 40.0), extra("Big 4TB", 45.0)]),
            "Drive 1=40.0;Drive 2=45.0"
        );
        assert_eq!(board(vec![extra("Big 4TB", 46.0)]), "Drive 2=46.0");
    }
}
