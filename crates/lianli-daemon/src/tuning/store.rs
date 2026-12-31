use anyhow::Result;
use lianli_shared::pc_description::PcDescription;
use lianli_shared::tuning::{
    CoolingProfile, HeatSource, Quantity, RoomMoment, RoomReadings, SteadyPoint, TuningPart,
    PROFILE_SCHEMA_VERSION,
};
use lianli_tuning::limits::CPU_LIMIT_BAND;
use lianli_tuning::mode_check::TriedModes;
use lianli_tuning::profile::{merge_game, own_cpu_limit, same_fans, GroupRecord, RunRecord};
use lianli_tuning::quick::{check_up, take_stops, QuickRecord};
use lianli_tuning::sound::SoundRecord;
use lianli_tuning::sound_map::merge_sound;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The profile lives beside the configuration file.
pub fn profile_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("cooling_profile.json")
}

/// The measurements lie beside the profile built from them.
pub fn run_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("cooling_run.json")
}

/// The parts that were deleted last, in case they are wanted back.
pub fn deleted_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("cooling_run_deleted.json")
}

/// Every part that keeps results of its own.
pub const KEPT: [TuningPart; 6] = [
    TuningPart::FansCpu,
    TuningPart::Game,
    TuningPart::Pump,
    TuningPart::Sound,
    TuningPart::Quick,
    TuningPart::Modes,
];

fn description_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("cooling_setup.json")
}

pub fn load_description(profile_path: &Path) -> PcDescription {
    let Ok(text) = std::fs::read_to_string(description_path(profile_path)) else {
        return PcDescription::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!("Ignoring unreadable PC description: {error}");
        PcDescription::default()
    })
}

pub fn save_description(profile_path: &Path, description: PcDescription) -> Result<()> {
    crate::persistence::write_json(&description_path(profile_path), &description.tidied())
}

/// A missing, unreadable or other-schema file means no profile. One that is
/// there but cannot be used is kept under another name: a newer version may
/// have written it, and the next save here would write over it.
pub fn load(path: &Path) -> Option<CoolingProfile> {
    let text = std::fs::read_to_string(path).ok()?;
    let why = match serde_json::from_str::<CoolingProfile>(&text) {
        Ok(profile) if profile.schema_version == PROFILE_SCHEMA_VERSION => return Some(profile),
        Ok(profile) => format!("schema version {}", profile.schema_version),
        Err(error) => error.to_string(),
    };
    tracing::warn!("Setting a cooling profile aside that this version cannot use: {why}");
    if let Err(error) = std::fs::rename(path, unusable_path(path)) {
        tracing::warn!("It could not be set aside: {error}");
    }
    None
}

const MOST_SET_ASIDE: u32 = 5;

/// Where a file that cannot be used goes. One set aside earlier keeps its
/// name, since it may be the one worth having; past a few, the last gives way.
fn unusable_path(path: &Path) -> PathBuf {
    let numbered = |number: u32| match number {
        1 => path.with_extension("unreadable.json"),
        later => path.with_extension(format!("unreadable.{later}.json")),
    };
    let mut names = (1..=MOST_SET_ASIDE).map(numbered);
    names
        .find(|name| !name.exists())
        .unwrap_or_else(|| numbered(MOST_SET_ASIDE))
}

pub fn save(path: &Path, profile: &CoolingProfile) -> Result<()> {
    crate::persistence::write_json(path, profile)
}

/// The last run of each part of the full test.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoredRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fans_cpu: Option<RunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<RunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<RunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<SoundRecord>,
    /// A Sound part that was stopped, to go on from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_started: Option<SoundRecord>,
    /// The last quick calibration, while no newer Fans and CPU part exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick: Option<QuickRecord>,
    /// The last check of the modes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<TriedModes>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rooms: BTreeMap<TuningPart, RoomReadings>,
    /// Read before a part that has not finished yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub coming_rooms: BTreeMap<TuningPart, RoomReadings>,
    /// Where the CPU was last seen to hold itself. In a cool room it may not
    /// get there, and the next calibration then shows no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_limit: Option<f32>,
}

impl StoredRun {
    /// Takes in a finished part. The game and pump parts belong to the fans
    /// they were run with, so they do not outlive a change of them. One that
    /// measured nothing, such as a skipped game, leaves an earlier one
    /// standing. Returns whether the part was taken.
    pub fn keep(&mut self, part: TuningPart, record: RunRecord) -> bool {
        self.remember_limit();
        let gaming = |point: &SteadyPoint| point.source == Some(HeatSource::Gpu);
        let nothing_new = match part {
            TuningPart::Game => self.game.is_some() && !record.points.iter().any(gaming),
            TuningPart::Pump => self.pump.is_some() && record.pump_points.is_empty(),
            TuningPart::FansCpu | TuningPart::Whole => false,
            // These keep records of their own kind.
            TuningPart::Sound | TuningPart::SoundCheck | TuningPart::Quick | TuningPart::Modes => {
                true
            }
        };
        let room = self.coming_rooms.remove(&part);
        // Even a part that measured nothing ran on the full test's fans.
        if matches!(part, TuningPart::Game | TuningPart::Pump) {
            self.drop_quick_of_other_fans();
        }
        if nothing_new {
            return false;
        }
        self.rooms.insert(part, room.unwrap_or_default());
        if matches!(part, TuningPart::FansCpu | TuningPart::Whole) {
            self.quick = None;
        }
        match part {
            TuningPart::Game => self.game = Some(record),
            TuningPart::Pump => self.pump = Some(record),
            TuningPart::FansCpu => {
                for other in [&mut self.game, &mut self.pump] {
                    other.take_if(|other| !same_fans(&other.groups, &record.groups));
                }
                self.sound
                    .take_if(|sound| !heard_these_fans(sound, &record.groups));
                self.fans_cpu = Some(record);
            }
            TuningPart::Whole => {
                self.game = None;
                self.pump = None;
                self.sound
                    .take_if(|sound| !heard_these_fans(sound, &record.groups));
                self.fans_cpu = Some(record);
            }
            TuningPart::Sound | TuningPart::SoundCheck | TuningPart::Quick | TuningPart::Modes => {}
        }
        true
    }

    /// Lets go of what one part measured. The game and pump parts stay when
    /// the fans part goes, unused until the same fans are tested again.
    pub fn forget(&mut self, part: TuningPart) {
        self.remember_limit();
        self.rooms.remove(&part);
        self.coming_rooms.remove(&part);
        match part {
            TuningPart::FansCpu | TuningPart::Whole => self.fans_cpu = None,
            TuningPart::Game => self.game = None,
            TuningPart::Pump => self.pump = None,
            TuningPart::Sound => {
                self.sound = None;
                self.sound_started = None;
            }
            TuningPart::Quick => self.quick = None,
            TuningPart::Modes => self.modes = None,
            TuningPart::SoundCheck => {}
        }
    }

    /// Takes down the limit the stored runs show, before one of them goes.
    fn remember_limit(&mut self) {
        let quick = self.quick.as_ref().map(|quick| &quick.heat);
        let shown = [self.fans_cpu.as_ref(), quick];
        let shown = shown.into_iter().flatten().find_map(own_cpu_limit);
        self.cpu_limit = shown.or_else(|| self.known_limit());
    }

    /// The remembered limit, unless the CPU has been hotter since.
    fn known_limit(&self) -> Option<f32> {
        let quick = self.quick.as_ref().map(|quick| &quick.heat);
        let records = [
            self.fans_cpu.as_ref(),
            self.game.as_ref(),
            self.pump.as_ref(),
            quick,
        ];
        let measured = records.into_iter().flatten().flat_map(|record| {
            let points = record.points.iter().map(|point| &point.values);
            let extras = record.extra_points.iter().map(|extra| &extra.point.values);
            let pump = record.pump_points.iter().map(|point| &point.values);
            points.chain(extras).chain(pump)
        });
        let measured = measured.filter_map(|values| values.get(&Quantity::Cpu).copied());
        let tried = self.modes.iter().flat_map(|modes| &modes.steps);
        let hottest = measured.chain(tried.map(|step| step.cpu_c));
        let hottest = hottest.fold(f32::MIN, f32::max);
        self.cpu_limit
            .filter(|limit| hottest <= limit + CPU_LIMIT_BAND)
    }

    pub fn has(&self, part: TuningPart) -> bool {
        match part {
            TuningPart::FansCpu | TuningPart::Whole => self.fans_cpu.is_some(),
            TuningPart::Game => self.game.is_some(),
            TuningPart::Pump => self.pump.is_some(),
            TuningPart::Sound => self.sound.is_some() || self.sound_started.is_some(),
            TuningPart::Quick => self.quick.is_some(),
            TuningPart::Modes => self.modes.is_some(),
            TuningPart::SoundCheck => false,
        }
    }

    /// Takes over what another holds of one part.
    pub fn copy_part(&mut self, from: &Self, part: TuningPart) {
        self.forget(part);
        if let Some(room) = from.rooms.get(&part) {
            self.rooms.insert(part, *room);
        }
        match part {
            TuningPart::FansCpu | TuningPart::Whole => self.fans_cpu.clone_from(&from.fans_cpu),
            TuningPart::Game => self.game.clone_from(&from.game),
            TuningPart::Pump => self.pump.clone_from(&from.pump),
            TuningPart::Sound => {
                self.sound.clone_from(&from.sound);
                self.sound_started.clone_from(&from.sound_started);
            }
            TuningPart::Quick => self.quick.clone_from(&from.quick),
            TuningPart::Modes => self.modes.clone_from(&from.modes),
            TuningPart::SoundCheck => {}
        }
    }

    /// The fans a part was run on.
    fn fans_of(&self, part: TuningPart) -> Option<Vec<(String, u8)>> {
        let fans = |record: &RunRecord| -> Vec<(String, u8)> {
            let groups = record.groups.iter();
            groups
                .map(|group| (group.device_id.clone(), group.fan_count))
                .collect()
        };
        match part {
            TuningPart::FansCpu | TuningPart::Whole => self.fans_cpu.as_ref().map(fans),
            TuningPart::Game => self.game.as_ref().map(fans),
            TuningPart::Pump => self.pump.as_ref().map(fans),
            TuningPart::Sound => {
                let record = self.sound.as_ref().or(self.sound_started.as_ref())?;
                let groups = record.groups.iter();
                Some(
                    groups
                        .map(|group| (group.device_id.clone(), group.fan_count))
                        .collect(),
                )
            }
            TuningPart::Quick => self.quick.as_ref().map(|quick| fans(&quick.heat)),
            TuningPart::Modes => self.modes.as_ref().map(|tried| tried.groups.clone()),
            TuningPart::SoundCheck => None,
        }
    }

    /// The parts of a deleted run that would fit in beside what is here: no
    /// newer test has taken their place, and they ran on the same fans.
    pub fn missing_of(&self, deleted: &Self) -> Vec<TuningPart> {
        let absent = |part: TuningPart| match part {
            // One that was only begun does not stand in for a finished one.
            TuningPart::Sound => self.sound.is_none(),
            part => !self.has(part),
        };
        // A quick calibration checks up on the full test before it.
        let outdated = |part: TuningPart| {
            let full = self.fans_cpu.as_ref().map(|full| full.created_unix);
            let quick = deleted.quick.as_ref().map(|quick| quick.heat.created_unix);
            part == TuningPart::Quick && full.zip(quick).is_some_and(|(full, quick)| quick <= full)
        };
        let mut finished = KEPT.iter().filter(|part| !absent(**part));
        let ours = finished.find_map(|part| self.fans_of(*part));
        let ours = ours.or_else(|| KEPT.iter().find_map(|part| deleted.fans_of(*part)));
        KEPT.into_iter()
            .filter(|part| absent(*part) && deleted.has(*part) && !outdated(*part))
            .filter(|part| deleted.fans_of(*part) == ours)
            .collect()
    }

    /// Takes in a finished quick calibration. The full test stays: it knows
    /// more, and is only set aside while other fans are fitted.
    /// What an earlier one saw a fan fail to do, or heard, outlives one that
    /// saw it work or had no microphone.
    pub fn keep_quick(&mut self, mut record: QuickRecord) {
        self.remember_limit();
        let before = self
            .quick
            .take()
            .filter(|before| same_fans(&before.heat.groups, &record.heat.groups));
        if let Some(before) = before {
            for (group, seen) in record.heat.groups.iter_mut().zip(&before.heat.groups) {
                take_stops(group, seen);
            }
            record.sound = record.sound.or(before.sound);
        }
        self.quick = Some(record);
    }

    /// A part of the full test has just run, so its fans are the ones fitted.
    fn drop_quick_of_other_fans(&mut self) {
        if let Some(full) = &self.fans_cpu {
            self.quick
                .take_if(|quick| !same_fans(&full.groups, &quick.heat.groups));
        }
    }

    /// The Fans and CPU part with what a quick calibration on the same fans
    /// has seen since, for what another part takes over from it.
    pub fn tested(&self) -> Option<RunRecord> {
        let mut full = self.fans_cpu.clone()?;
        let quick = self.quick.as_ref();
        if let Some(quick) = quick.filter(|quick| same_fans(&full.groups, &quick.heat.groups)) {
            check_up(&mut full, &quick.heat);
        }
        Some(full)
    }

    /// The Fans and CPU part, unless the fans have changed since.
    fn full_test(&self) -> Option<&RunRecord> {
        self.fans_cpu.as_ref().filter(|full| {
            self.quick
                .as_ref()
                .is_none_or(|quick| same_fans(&full.groups, &quick.heat.groups))
        })
    }

    /// The parts of the test that the modes are built from.
    pub fn parts(&self) -> Vec<TuningPart> {
        let full = self.full_test().is_some();
        let kept = [
            (TuningPart::FansCpu, full),
            (TuningPart::Game, full && self.game.is_some()),
            (TuningPart::Pump, full && self.pump.is_some()),
            (
                TuningPart::Sound,
                self.heard()
                    .is_some_and(|heard| Some(heard) == self.sound.as_ref()),
            ),
            (TuningPart::Quick, self.quick.is_some()),
            (
                TuningPart::Modes,
                self.modes.is_some() && (full || self.quick.is_some()),
            ),
        ];
        kept.into_iter()
            .filter_map(|(part, there)| there.then_some(part))
            .collect()
    }

    /// When each of those parts was begun. The Sound part may be made up over
    /// several days, so it goes by its end.
    pub fn dates(&self) -> BTreeMap<TuningPart, u64> {
        let begun = |part: &TuningPart| match part {
            TuningPart::Game => self.game.as_ref().map(|game| game.created_unix),
            TuningPart::Pump => self.pump.as_ref().map(|pump| pump.created_unix),
            TuningPart::Sound => self.sound.as_ref().map(SoundRecord::ended),
            TuningPart::Quick => self.quick.as_ref().map(|quick| quick.heat.created_unix),
            TuningPart::Modes => self.modes.as_ref().map(|tried| tried.created_unix),
            _ => self.fans_cpu.as_ref().map(|fans| fans.created_unix),
        };
        let parts = self.parts().into_iter();
        parts
            .filter_map(|part| Some((part, begun(&part)?)))
            .collect()
    }

    pub fn pump_part(&self) -> Option<&RunRecord> {
        self.pump.as_ref().filter(|_| self.full_test().is_some())
    }

    /// What was heard of the fans: by the Sound part, or by a quick
    /// calibration where the full test heard nothing at all.
    pub fn heard(&self) -> Option<&SoundRecord> {
        let quick = || self.quick.as_ref()?.sound.as_ref();
        let Some(full) = self.full_test() else {
            let fans = &self.quick.as_ref()?.heat.groups;
            let theirs = |sound: &&SoundRecord| heard_these_fans(sound, fans);
            return self.sound.as_ref().filter(theirs).or_else(quick);
        };
        let mut levels = full.groups.iter().flat_map(|group| &group.levels_db);
        let listened = levels.any(Option::is_some);
        self.sound
            .as_ref()
            .filter(|sound| heard_these_fans(sound, &full.groups))
            .or_else(|| quick().filter(|_| !listened))
    }

    pub fn unfinished_sound(self, now_unix: u64) -> Option<SoundRecord> {
        self.sound_started
            .filter(|record| record.may_go_on(now_unix))
    }

    /// What a new Sound part may build on: one that was stopped, or for a
    /// close look a finished one that has none.
    pub fn sound_before(mut self, enhanced: bool, now_unix: u64) -> Option<SoundRecord> {
        let finished = self.sound.take().filter(|_| enhanced).map(|mut record| {
            // Older records do not say when they ended.
            record.ended_unix = Some(record.ended());
            record
        });
        self.unfinished_sound(now_unix)
            .or_else(|| finished.filter(|record| record.may_be_added_to(now_unix)))
    }

    /// Takes in a finished Sound part.
    pub fn keep_sound(&mut self, mut record: SoundRecord) {
        // A part without a close look does not take away an earlier one.
        if let Some(former) = self.sound.take().filter(|_| record.held.is_empty()) {
            let fans = |record: &SoundRecord| -> Vec<(String, u8)> {
                let groups = record.groups.iter();
                groups
                    .map(|group| (group.device_id.clone(), group.fan_count))
                    .collect()
            };
            if fans(&former) == fans(&record) && former.microphone == record.microphone {
                record.held = former.held;
            }
        }
        let room = self.coming_rooms.remove(&TuningPart::Sound);
        self.rooms
            .insert(TuningPart::Sound, room.unwrap_or_default());
        self.sound = Some(record);
        self.sound_started = None;
        self.drop_quick_of_other_fans();
    }

    /// A reading taken before a part starts waits for that run to finish, so
    /// a cancelled one does not change what the last measurements say.
    pub fn note_room(&mut self, part: TuningPart, moment: RoomMoment, celsius: Option<f32>) {
        // These are not asked about, and a daemon from before them could not
        // read a file that names them here.
        if matches!(part, TuningPart::Quick | TuningPart::Modes) {
            return;
        }
        match moment {
            RoomMoment::Start => {
                let room = RoomReadings {
                    start_c: celsius,
                    end_c: None,
                };
                self.coming_rooms.insert(part, room);
            }
            RoomMoment::End => self.rooms.entry(part).or_default().end_c = celsius,
        }
    }

    /// Everything measured, as one record. Nothing can be built without the
    /// fans part or a quick calibration.
    pub fn merged(&self) -> Option<RunRecord> {
        let quick = self.quick.as_ref().map(|quick| &quick.heat);
        let mut record = match self.full_test() {
            Some(fans_cpu) => {
                let with_game = self
                    .game
                    .as_ref()
                    .and_then(|game| merge_game(fans_cpu, game));
                let mut record = with_game.unwrap_or_else(|| fans_cpu.clone());
                if let Some(quick) = quick {
                    check_up(&mut record, quick);
                }
                record
            }
            None => quick?.clone(),
        };
        if let Some(sound) = self.heard() {
            merge_sound(&mut record, sound);
        }
        record.known_cpu_limit = self.known_limit();
        Some(record)
    }
}

fn heard_these_fans(sound: &SoundRecord, groups: &[GroupRecord]) -> bool {
    sound.groups.len() == groups.len()
        && sound.groups.iter().zip(groups).all(|(heard, ours)| {
            heard.device_id == ours.device_id && heard.fan_count == ours.fan_count
        })
}

pub fn load_run(path: &Path) -> StoredRun {
    let Ok(text) = std::fs::read_to_string(path) else {
        return StoredRun::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!("Setting unreadable cooling measurements aside: {error}");
        // The next test would write over hours of measuring.
        if let Err(error) = std::fs::rename(path, unusable_path(path)) {
            tracing::warn!("They could not be set aside: {error}");
        }
        StoredRun::default()
    })
}

pub fn save_run(path: &Path, run: &StoredRun) -> Result<()> {
    crate::persistence::write_json(path, run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::apply::testkit::profile;
    use lianli_tuning::sweep::RawSweepStep;

    #[test]
    fn save_then_load_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = profile_path(&directory.path().join("config.json"));
        assert_eq!(path.file_name().unwrap(), "cooling_profile.json");
        assert!(load(&path).is_none());
        save(&path, &profile()).unwrap();
        assert_eq!(load(&path), Some(profile()));
    }

    #[test]
    fn garbage_and_old_schema_load_as_none() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cooling_profile.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(load(&path).is_none());
        let mut old = profile();
        old.schema_version = 0;
        std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();
        assert!(load(&path).is_none());
    }

    #[test]
    fn a_profile_this_version_cannot_use_survives_the_next_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cooling_profile.json");
        let mut newer = serde_json::to_value(profile()).unwrap();
        newer["part_dates"] = serde_json::json!({ "a_part_of_a_later_version": 1 });
        let written = serde_json::to_string(&newer).unwrap();
        std::fs::write(&path, &written).unwrap();
        let aside = unusable_path(&path);
        assert!(load(&path).is_none());
        save(&path, &profile()).unwrap();
        save(&path, &profile()).unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), written);
        assert_eq!(load(&path), Some(profile()));

        // One that turns up later does not take the first one's place.
        std::fs::write(&path, "{ not json").unwrap();
        assert!(load(&path).is_none());
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), written);
        assert_ne!(unusable_path(&path), aside);
    }

    fn record(fans: &[(&str, u8)], gpu_phase_ran: bool) -> RunRecord {
        RunRecord {
            groups: fans
                .iter()
                .map(|(device_id, fan_count)| GroupRecord {
                    device_id: (*device_id).into(),
                    name: "Fans".into(),
                    fan_count: *fan_count,
                    sweep: Vec::new(),
                    stalled_at: None,
                    levels_db: Vec::new(),
                    tones_db: Vec::new(),
                    chosen_min: None,
                })
                .collect(),
            gpu_phase_ran,
            ..RunRecord::empty()
        }
    }

    fn quick(fans: &[(&str, u8)]) -> QuickRecord {
        QuickRecord {
            heat: RunRecord {
                fans_together: true,
                ..record(fans, false)
            },
            sound: Some(SoundRecord {
                created_unix: 2,
                groups: Vec::new(),
                references: Vec::new(),
                takes: Vec::new(),
                ..SoundRecord::default()
            }),
        }
    }

    #[test]
    fn a_quick_calibration_stands_alone_until_there_is_a_full_test() {
        let fans = [("wireless:aa", 3)];
        let mut run = StoredRun::default();
        assert!(run.merged().is_none());
        run.keep_quick(quick(&fans));
        assert_eq!(run.parts(), [TuningPart::Quick]);
        assert!(run.merged().unwrap().fans_together);
        assert!(run.heard().is_some());

        assert!(run.keep(TuningPart::FansCpu, record(&fans, false)));
        assert_eq!(run.parts(), [TuningPart::FansCpu]);
        assert!(!run.merged().unwrap().fans_together);
        assert!(run.heard().is_none());
    }

    #[test]
    fn a_quick_calibration_adds_to_a_full_test_and_replaces_it_only_for_other_fans() {
        let fans = [("wireless:aa", 3), ("wireless:bb", 2)];
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, record(&fans, false));
        run.keep(TuningPart::Pump, record(&fans, false));
        run.keep_quick(quick(&fans));
        assert!(!run.merged().unwrap().fans_together);
        assert!(run.pump_part().is_some());
        assert!(run.heard().is_some());

        run.pump.as_mut().unwrap().created_unix = 700;
        run.quick.as_mut().unwrap().heat.created_unix = 900;
        let dates = run.dates();
        assert_eq!(dates[&TuningPart::Pump], 700);
        assert_eq!(dates[&TuningPart::Quick], 900);
        assert!(!dates.contains_key(&TuningPart::Game));

        run.keep_quick(quick(&fans[..1]));
        assert!(!run.dates().contains_key(&TuningPart::Pump));
        assert!(run.merged().unwrap().fans_together);
        assert!(run.pump_part().is_none());
        assert_eq!(run.parts(), [TuningPart::Quick]);

        run.keep(TuningPart::Pump, record(&fans, false));
        assert_eq!(run.parts(), [TuningPart::FansCpu, TuningPart::Pump]);
    }

    #[test]
    fn quick_noise_never_stands_in_for_what_the_full_test_heard() {
        let fans = [("wireless:aa", 3)];
        let mut listened = record(&fans, false);
        listened.groups[0].levels_db = vec![Some(-60.0)];
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, listened);
        run.keep_quick(quick(&fans));
        assert!(run.heard().is_none());
    }

    #[test]
    fn a_sound_part_needs_no_full_test_and_clears_the_one_that_was_stopped() {
        let fans = [("wireless:aa", 3)];
        let heard = |created_unix: u64| SoundRecord {
            created_unix,
            groups: vec![lianli_tuning::sound::SoundGroup {
                device_id: "wireless:aa".into(),
                fan_count: 3,
                min_percent: 11,
                separate: false,
                silent: Vec::new(),
            }],
            ..SoundRecord::default()
        };
        let mut run = StoredRun {
            sound_started: Some(heard(5)),
            ..StoredRun::default()
        };
        run.keep_sound(heard(7));
        assert!(run.sound_started.is_none());
        assert!(run.merged().is_none(), "noise alone makes no modes");
        run.keep_quick(quick(&fans));
        assert_eq!(run.heard().unwrap().created_unix, 7);
        assert_eq!(run.parts(), [TuningPart::Sound, TuningPart::Quick]);
        run.keep_quick(quick(&[("wireless:bb", 3)]));
        assert_eq!(
            run.heard().unwrap().created_unix,
            2,
            "other fans were heard"
        );
    }

    #[test]
    fn a_close_look_builds_on_a_finished_part_and_outlives_a_plain_one() {
        let heard = |created_unix: u64, percents: &[u8]| SoundRecord {
            created_unix,
            groups: vec![lianli_tuning::sound::SoundGroup {
                device_id: "wireless:aa".into(),
                fan_count: 3,
                min_percent: 11,
                separate: false,
                silent: Vec::new(),
            }],
            done: vec![lianli_tuning::sound::Piece::Everything],
            held: percents
                .iter()
                .map(|percent| lianli_tuning::sound::HeldTake {
                    part: lianli_tuning::sound::Part::Everything { percent: *percent },
                    rpm: Vec::new(),
                    pump_rpm: None,
                    level_db: -50.0,
                    reference_db: -66.0,
                    close_db: Vec::new(),
                    tones: Vec::new(),
                    unsure: false,
                    reached: true,
                    recording: None,
                })
                .collect(),
            ..SoundRecord::default()
        };
        let day = 24 * 3600;
        let mut run = StoredRun::default();
        run.keep_sound(heard(100, &[]));
        assert!(run.clone().sound_before(false, day).is_none());
        let before = run.clone().sound_before(true, 2 * day).unwrap();
        assert_eq!(before.ended_unix, Some(100));
        assert!(run.clone().sound_before(true, 9 * day).is_none());

        run.keep_sound(heard(200, &[40, 100]));
        assert!(run.clone().sound_before(true, day).is_none());
        run.keep_sound(heard(300, &[]));
        assert_eq!(run.sound.as_ref().unwrap().held.len(), 2);
        run.keep_sound(SoundRecord {
            groups: Vec::new(),
            ..heard(400, &[])
        });
        assert!(run.sound.unwrap().held.is_empty(), "other fans");
    }

    #[test]
    fn a_stop_seen_once_and_noise_heard_once_outlive_the_next_quick_calibration() {
        let fans = [("wireless:aa", 1)];
        let step = |pwm_percent: u8, rpm: u16| RawSweepStep {
            pwm_percent,
            rpm: vec![rpm],
        };
        let mut stopping = quick(&fans);
        stopping.heat.groups[0].sweep = vec![step(11, 0), step(30, 600)];
        let mut fine = quick(&fans);
        fine.heat.groups[0].sweep = vec![step(11, 220), step(30, 600)];
        fine.sound = None;
        let mut run = StoredRun::default();
        run.keep_quick(stopping);
        run.keep_quick(fine);
        let kept = run.quick.unwrap();
        assert_eq!(kept.heat.groups[0].sweep[0].rpm, [0]);
        assert_eq!(kept.heat.groups[0].stalled_at, Some(11));
        assert!(kept.sound.is_some());
    }

    /// Full load with the fans at full speed and slowed, as degrees and watts.
    fn loaded(points: [(f32, f32); 2]) -> RunRecord {
        let mut record = lianli_tuning::profile::RunRecord::empty();
        record.baseline = BTreeMap::from([(Quantity::Cpu, 45.0)]);
        record.idle_power = BTreeMap::from([(HeatSource::Cpu, 28.0)]);
        record.points = [100u8, 30]
            .into_iter()
            .zip(points)
            .map(|(percent, (cpu, watts))| SteadyPoint {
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
            })
            .collect();
        record
    }

    fn limit_of(run: &StoredRun) -> Option<f32> {
        lianli_tuning::profile::build_profile(run.merged().unwrap()).cpu_limit
    }

    const WARM_ROOM: [(f32, f32); 2] = [(84.9, 134.1), (85.25, 119.9)];
    const COLD_ROOM: [(f32, f32); 2] = [(77.1, 127.4), (83.3, 128.5)];

    #[test]
    fn a_limit_the_cpu_once_showed_outlives_a_calibration_that_stays_below_it() {
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, loaded(COLD_ROOM));
        assert_eq!(limit_of(&run), None);
        run.keep(TuningPart::FansCpu, loaded(WARM_ROOM));
        assert_eq!(limit_of(&run), Some(85.25));
        for _ in 0..2 {
            run.keep(TuningPart::FansCpu, loaded(COLD_ROOM));
            assert_eq!(limit_of(&run), Some(85.25));
        }
        run.forget(TuningPart::FansCpu);
        run.keep(TuningPart::FansCpu, loaded(COLD_ROOM));
        assert_eq!(limit_of(&run), Some(85.25));

        let text = serde_json::to_string(&run).unwrap();
        assert_eq!(limit_of(&serde_json::from_str(&text).unwrap()), Some(85.25));
    }

    #[test]
    fn a_cpu_seen_hotter_than_its_old_limit_no_longer_has_it() {
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, loaded(WARM_ROOM));
        run.keep(TuningPart::FansCpu, loaded([(80.0, 134.0), (88.0, 134.5)]));
        assert_eq!(limit_of(&run), None);

        run.keep(TuningPart::FansCpu, loaded(COLD_ROOM));
        assert_eq!(limit_of(&run), None);

        run.keep(TuningPart::FansCpu, loaded(WARM_ROOM));
        run.keep(TuningPart::FansCpu, loaded(COLD_ROOM));
        assert_eq!(limit_of(&run), Some(85.25));
        run.keep(TuningPart::Pump, loaded([(80.0, 134.0), (87.0, 134.5)]));
        assert_eq!(limit_of(&run), None);
    }

    #[test]
    fn a_limit_found_anew_takes_the_place_of_the_old_one() {
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, loaded(WARM_ROOM));
        run.keep(TuningPart::FansCpu, loaded([(74.8, 110.0), (75.0, 98.0)]));
        run.keep(TuningPart::FansCpu, loaded([(66.0, 108.0), (72.0, 109.0)]));
        assert_eq!(limit_of(&run), Some(75.0));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_set_aside_and_none_ever_names_the_quick_part() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cooling_run.json");
        std::fs::write(&path, r#"{"rooms":{"later":{}}}"#).unwrap();
        assert_eq!(load_run(&path), StoredRun::default());
        assert!(!path.exists());
        assert!(path.with_extension("unreadable.json").exists());

        let mut run = StoredRun::default();
        run.note_room(TuningPart::Quick, RoomMoment::Start, Some(20.0));
        run.note_room(TuningPart::Quick, RoomMoment::End, Some(21.0));
        assert_eq!(run, StoredRun::default());
    }

    #[test]
    fn stored_measurements_round_trip_and_garbage_counts_as_none() {
        let directory = tempfile::tempdir().unwrap();
        let path = run_path(&profile_path(&directory.path().join("config.json")));
        assert_eq!(path.file_name().unwrap(), "cooling_run.json");
        assert_eq!(load_run(&path), StoredRun::default());
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        run.keep(TuningPart::Game, record(&[("wireless:aa", 3)], true));
        save_run(&path, &run).unwrap();
        assert_eq!(load_run(&path), run);
        std::fs::write(&path, "[]").unwrap();
        assert_eq!(load_run(&path), StoredRun::default());
    }

    #[test]
    fn a_game_part_stays_with_the_fans_it_was_run_with() {
        let mut run = StoredRun::default();
        assert!(run.merged().is_none());
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        assert!(!run.merged().unwrap().gpu_phase_ran);
        run.keep(TuningPart::Game, record(&[("wireless:aa", 3)], true));
        assert!(run.merged().unwrap().gpu_phase_ran);

        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        assert!(run.merged().unwrap().gpu_phase_ran);
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 2)], false));
        assert!(run.game.is_none());

        run.keep(TuningPart::Game, record(&[("wireless:aa", 2)], true));
        run.keep(TuningPart::Whole, record(&[("wireless:aa", 2)], false));
        assert!(run.game.is_none());
    }

    #[test]
    fn a_part_that_measured_nothing_does_not_replace_one_that_did() {
        let fans = [("wireless:aa", 3)];
        let point: SteadyPoint =
            serde_json::from_str(r#"{"source":"gpu","speeds":[60],"values":{"gpu":65.0}}"#)
                .unwrap();
        let measured = RunRecord {
            points: vec![point],
            ..record(&fans, true)
        };
        let mut run = StoredRun::default();
        run.note_room(TuningPart::Game, RoomMoment::Start, Some(21.0));
        assert!(run.keep(TuningPart::Game, measured.clone()));
        run.note_room(TuningPart::Game, RoomMoment::Start, Some(26.0));
        assert!(!run.keep(TuningPart::Game, record(&fans, false)));
        assert_eq!(run.game, Some(measured));
        assert_eq!(run.rooms[&TuningPart::Game].start_c, Some(21.0));
        assert!(run.coming_rooms.is_empty());

        assert!(run.keep(TuningPart::Pump, record(&fans, false)));
        assert!(!run.keep(TuningPart::Pump, record(&fans, false)));
    }

    #[test]
    fn a_sound_part_is_merged_in_and_lasts_until_the_fans_change() {
        use lianli_tuning::sound::{Part, SoundGroup, Take};
        let take = |part: Part, level_db: f32, rpm: u16| Take {
            part,
            at_s: 0.0,
            rpm: vec![vec![rpm; 3]],
            pump_rpm: None,
            level_db,
            reference_db: -70.0,
            bands_db: Vec::new(),
            tones: Vec::new(),
            spectrum_db: Vec::new(),
            unsure: false,
            missed: false,
        };
        let sound = SoundRecord {
            created_unix: 5,
            groups: vec![SoundGroup {
                device_id: "wireless:aa".into(),
                fan_count: 3,
                min_percent: 11,
                separate: false,
                silent: Vec::new(),
            }],
            references: vec![take(Part::Reference, -70.0, 220)],
            takes: vec![take(
                Part::Group {
                    group: 0,
                    percent: 45,
                },
                -60.0,
                1000,
            )],
            ..SoundRecord::default()
        };
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        run.note_room(TuningPart::Sound, RoomMoment::Start, Some(20.0));
        run.keep_sound(sound);
        assert_eq!(run.rooms[&TuningPart::Sound].start_c, Some(20.0));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cooling_run.json");
        save_run(&path, &run).unwrap();
        assert_eq!(load_run(&path), run);

        let merged = run.merged().unwrap();
        assert_eq!(merged.floor_db, Some(-70.0));
        assert_eq!(merged.groups[0].sweep[1].rpm, [1000; 3]);
        assert!((merged.groups[0].levels_db[1].unwrap() + 60.0).abs() < 0.01);

        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        assert!(run.sound.is_some());
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 2)], false));
        assert!(run.sound.is_none());
    }

    #[test]
    fn a_pump_part_is_kept_across_saving_until_the_fans_change() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cooling_run.json");
        let mut run = StoredRun::default();
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        run.keep(TuningPart::Pump, record(&[("wireless:aa", 3)], false));
        save_run(&path, &run).unwrap();
        let mut run = load_run(&path);
        assert!(run.pump.is_some());
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 3)], false));
        assert!(run.pump.is_some());
        run.keep(TuningPart::FansCpu, record(&[("wireless:aa", 2)], false));
        assert!(run.pump.is_none());
    }
}
