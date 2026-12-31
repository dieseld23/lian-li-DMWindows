use super::*;
use crate::conductor::{ExtraReading, PumpInfo};
use crate::cooldown::COOLDOWN_MAX_SECONDS;
use crate::limits::{HELD_FANS, RAMP_LOUD_DB};
use crate::loudness::{db_to_power, power_to_db};
use crate::sound_map::{merge_sound, sound_profile};
use lianli_shared::sensors::SensorSource;
use lianli_shared::tuning::{SoundMoment, SoundProfile, TuningAction, TuningFocus};
use std::collections::BTreeMap;

const LEAST: u8 = 11;
const BLADES: f32 = 9.0;

/// A PC whose every part has a known loudness, a room around it, and an app
/// that listens.
enum Run {
    Few(Box<SoundRun>),
    Whole(Box<WholeRun>),
}

impl Run {
    fn tick(&mut self, obs: &Observation, client: &ClientInput) -> Output {
        match self {
            Self::Few(run) => run.tick(obs, client),
            Self::Whole(run) => run.tick(obs, client),
        }
    }
}

fn plan(counts: &[u8]) -> WholePlan {
    WholePlan {
        groups: groups(counts),
        available: available(true),
        microphone: None,
        minimums: Some(vec![LEAST; counts.len()]),
        playbacks: Vec::new(),
        before: None,
        enhanced: false,
    }
}

struct Rig {
    run: Run,
    groups: Vec<GroupInfo>,
    now: f64,
    /// Sound power of one fan at 1000 rpm, per group and fan.
    fans: Vec<Vec<f32>>,
    turning: Vec<Vec<f32>>,
    asked: Vec<[u8; 4]>,
    /// The fans report by radio, as real wireless groups do: with pauses of
    /// twelve seconds, and turning evenly.
    radio: bool,
    reported: Vec<Vec<f32>>,
    /// The fans of a group all follow its first slot.
    ganged: bool,
    /// Which fan answers each slot.
    wiring: [usize; 4],
    pump_at_full: f32,
    pump_rpm: f32,
    /// How far over what it was told the pump turns.
    pump_offset: f32,
    /// A fan whose speed reads zero until so many seconds in.
    mute_fan_until: Option<(usize, usize, f64)>,
    pump_asked: u8,
    room: f32,
    /// Added to the room from the first second to the second.
    heating: Option<(f64, f64, f32)>,
    /// A pitch one fan makes besides that of its blades.
    odd_tone: Option<(usize, usize, f32)>,
    listening: Option<(ListenRequest, f64)>,
    moments: Vec<SoundMoment>,
    card: Option<u8>,
    card_rpm: f32,
    card_at_full: f32,
    gpu_c: f32,
    gpu_usage: f32,
    /// A group whose fans stand still below this speed.
    stands_below: Option<(usize, u8)>,
    /// A group that is this much louder between two of its speeds, in rpm.
    rings: Option<(usize, f32, f32, f32)>,
    /// Reports stand still from the first second to the second.
    frozen: Option<(usize, f64, f64)>,
    /// Two groups that amplify each other between two speeds, in rpm.
    clash: Option<(usize, usize, f32, f32)>,
    /// They do so within this many rpm of each other.
    clash_within: f32,
    /// The level at every tick since the listen began.
    series: Vec<f32>,
    /// A group that roars while it gains more than so many rpm in a second.
    roars: Option<(usize, f32)>,
    roaring: bool,
    deaf: bool,
    /// The room's level wanders by a few decibels from one moment to the next.
    restless: bool,
    silent_from: Option<f64>,
    cpu_c: f32,
    cpu_usage: f32,
    board: Option<f32>,
    action: Option<TuningAction>,
    cancel: bool,
    /// Recordings of a minute never reach the daemon.
    loses_long_recordings: bool,
    pump_stands: bool,
    card_stands: bool,
    card_stuck: bool,
    outputs: Vec<Output>,
}

fn groups(counts: &[u8]) -> Vec<GroupInfo> {
    counts
        .iter()
        .enumerate()
        .map(|(index, count)| GroupInfo {
            device_id: format!("wireless:0{index}"),
            name: format!("Fans {index}"),
            fan_count: *count,
            firmware_min_percent: LEAST,
            role: None,
        })
        .collect()
}

fn available(pump: bool) -> Available {
    Available {
        sources: BTreeMap::from([(TempSensor::Cpu, SensorSource::CpuUsage)]),
        gpu_fan: false,
        aio_header_fans: false,
        pump: pump.then(|| PumpInfo {
            device_id: "hydroshift:1".into(),
            min_rpm: 2200,
            max_rpm: 3800,
        }),
        card: None,
        logical_cores: 16,
        heard: false,
    }
}

fn rpm_at(percent: u8) -> f32 {
    f32::from(percent) * 20.0
}

impl Rig {
    fn new(counts: &[u8], checking: bool) -> Self {
        let run = if checking {
            let check = SoundRun::check(1, 100, groups(counts), available(true), None, None);
            Run::Few(Box::new(check.unwrap()))
        } else {
            Run::Whole(Box::new(WholeRun::new(1, 100, plan(counts)).unwrap()))
        };
        Self {
            run,
            groups: groups(counts),
            moments: Vec::new(),
            card: None,
            card_rpm: 0.0,
            card_at_full: 1e-6,
            gpu_c: 40.0,
            gpu_usage: 2.0,
            stands_below: None,
            rings: None,
            frozen: None,
            clash: None,
            clash_within: 100.0,
            now: 0.0,
            fans: counts
                .iter()
                .map(|count| vec![2e-7; usize::from(*count)])
                .collect(),
            turning: counts
                .iter()
                .map(|count| vec![600.0; usize::from(*count)])
                .collect(),
            asked: vec![[30; 4]; counts.len()],
            radio: false,
            reported: Vec::new(),
            ganged: false,
            wiring: [0, 1, 2, 3],
            pump_at_full: 3e-8,
            pump_rpm: 2600.0,
            pump_offset: 0.0,
            mute_fan_until: None,
            pump_asked: 0,
            room: 1e-8,
            heating: None,
            odd_tone: None,
            listening: None,
            series: Vec::new(),
            roars: None,
            roaring: false,
            deaf: false,
            restless: false,
            silent_from: None,
            cpu_c: 45.0,
            cpu_usage: 3.0,
            board: None,
            action: None,
            cancel: false,
            loses_long_recordings: false,
            pump_stands: false,
            card_stands: false,
            card_stuck: false,
            outputs: Vec::new(),
        }
    }

    fn sound(&self) -> LoudnessReport {
        let law = |rpm: f32| (rpm / 1000.0).powi(5);
        let own: f32 = self
            .fans
            .iter()
            .zip(&self.turning)
            .flat_map(|(gains, rpm)| gains.iter().zip(rpm))
            .map(|(gain, rpm)| gain * law(*rpm))
            .sum();
        let heating = self
            .heating
            .filter(|(from, to, _)| (*from..*to).contains(&self.now))
            .map_or(0.0, |(_, _, power)| power);
        let hiss = if self.deaf { 1e-2 } else { 0.0 };
        let own = if self.roaring { own * 4.0 } else { own };
        let turns = |group: usize| self.turning[group][0];
        let rings = self
            .rings
            .filter(|(group, from, to, _)| (*from..*to).contains(&turns(*group)))
            .map_or(1.0, |(.., gain)| gain);
        let clash = self.clash.is_some_and(|(a, b, from, to)| {
            (from..to).contains(&turns(a)) && (turns(a) - turns(b)).abs() < self.clash_within
        });
        let own = own * rings * if clash { 3.0 } else { 1.0 };
        let card = self.card_at_full * (self.card_rpm / 3000.0).powi(5);
        let mut tones: Vec<Tone> = vec![Tone {
            hz: 120.0,
            prominence_db: 12.0,
        }];
        for (group, fans) in self.turning.iter().enumerate() {
            for (fan, rpm) in fans.iter().enumerate() {
                if *rpm < 1000.0 {
                    continue;
                }
                let mut turn = |order: f32, prominence_db: f32| {
                    tones.push(Tone {
                        hz: rpm / 60.0 * order,
                        prominence_db,
                    });
                };
                turn(BLADES, 10.0);
                if let Some((_, _, order)) =
                    self.odd_tone.filter(|odd| (odd.0, odd.1) == (group, fan))
                {
                    turn(order, 15.0);
                }
            }
        }
        LoudnessReport {
            step_id: 0,
            level_db: power_to_db(
                self.room * self.wander()
                    + heating
                    + hiss
                    + own
                    + card
                    + self.pump_at_full * (self.pump_rpm / 3800.0).powi(5),
            ),
            spread_db: 0.5,
            bands_db: Vec::new(),
            tones,
            ..LoudnessReport::default()
        }
    }

    /// Over a whole listen, as the app gives it.
    fn heard_db(&self) -> f32 {
        if !self.restless {
            return self.sound().level_db;
        }
        let powers = self.series.iter().map(|level| db_to_power(*level));
        power_to_db(powers.sum::<f32>() / self.series.len() as f32)
    }

    fn wander(&self) -> f32 {
        if !self.restless {
            return 1.0;
        }
        let drawn = (self.now * 12.9898).sin() * 43_758.547;
        db_to_power((drawn - drawn.floor()) as f32 * 5.0 - 2.5)
    }

    fn tick(&mut self) -> Option<Outcome> {
        self.now += 1.0;
        for (group, fans) in self.turning.iter_mut().enumerate() {
            let slots = self.asked[group];
            let before = fans[0];
            for slot in 0..fans.len() {
                let fan = self.wiring[slot];
                let wanted = rpm_at(slots[if self.ganged { 0 } else { slot }]);
                let stands = self
                    .stands_below
                    .is_some_and(|(still, below)| still == group && slots[slot] < below);
                let wanted = if stands { 0.0 } else { wanted };
                fans[fan] += (wanted - fans[fan]).clamp(-400.0, 400.0);
            }
            if let Some((_, most)) = self.roars.filter(|(roars, _)| *roars == group) {
                self.roaring = fans[0] - before > most;
            }
        }
        let card = self.card.filter(|_| !self.card_stands);
        self.card_rpm = card.map_or(0.0, |percent| f32::from(percent) * 30.0);
        if let Some((_, asked)) = &self.listening {
            let sound = self.sound();
            self.series.extend([sound.level_db; 4]);
            let at_s = (self.now - asked) as f32;
            self.moments
                .extend([at_s - 0.5, at_s].map(|at_s| SoundMoment {
                    at_s,
                    level_db: sound.level_db,
                    tones: sound.tones.clone(),
                    spectrum_db: vec![sound.level_db as i8; 4],
                }));
        }
        let pump = 2200.0 + 16.0 * f32::from(self.pump_asked) + self.pump_offset;
        let pump = if self.pump_stands { 2200.0 } else { pump };
        self.pump_rpm += (pump - self.pump_rpm).clamp(-300.0, 300.0);
        let wobble = if self.radio {
            (self.now as u64 / 4 % 2) as f32
        } else {
            (self.now as u64 % 3) as f32 * 2.0
        };
        self.reported.resize(self.turning.len(), Vec::new());
        for (group, reported) in self.reported.iter_mut().enumerate() {
            let quiet = (self.radio && (self.now as usize + 7 * group) % 25 < 12)
                || self
                    .frozen
                    .is_some_and(|(of, from, to)| of == group && (from..to).contains(&self.now));
            if !quiet || reported.is_empty() {
                *reported = self.turning[group].iter().map(|rpm| rpm + wobble).collect();
            }
        }
        let obs = Observation {
            now_s: self.now,
            cpu_c: Some(self.cpu_c),
            pump_rpm: Some(self.pump_rpm as u16),
            cpu_usage: Some(self.cpu_usage),
            gpu_c: Some(self.gpu_c),
            gpu_usage: Some(self.gpu_usage),
            card_rpm: Some(self.card_rpm as u16),
            card_stuck: self.card_stuck,
            extras: self
                .board
                .map(|celsius| ExtraReading {
                    name: "MOS".into(),
                    celsius,
                    ceiling: 100.0,
                })
                .into_iter()
                .collect(),
            rpm: self
                .reported
                .iter()
                .enumerate()
                .map(|(group, fans)| {
                    let read = |(fan, rpm): (usize, &f32)| {
                        let muted = self.mute_fan_until.is_some_and(|(g, f, until)| {
                            (g, f) == (group, fan) && self.now < until
                        });
                        if muted {
                            0
                        } else {
                            *rpm as u16
                        }
                    };
                    Some(fans.iter().enumerate().map(read).collect())
                })
                .collect(),
            ..Observation::default()
        };
        let answered = self
            .listening
            .take_if(|(request, asked)| self.now - *asked >= f64::from(request.seconds.unwrap()));
        let long = answered
            .as_ref()
            .is_some_and(|(request, _)| request.seconds > Some(30));
        let silent = self.silent_from.is_some_and(|from| self.now >= from)
            || (self.loses_long_recordings && long);
        let client = ClientInput {
            last_seen_s: Some(self.now),
            loudness: answered
                .filter(|_| !silent)
                .map(|(request, asked)| LoudnessReport {
                    step_id: request.step_id,
                    began_ago_s: Some((self.now - asked) as f32),
                    level_db: self.heard_db(),
                    moments: if request.moments {
                        self.moments.clone()
                    } else {
                        Vec::new()
                    },
                    close_db: if request.close.is_some() {
                        vec![(self.sound().level_db * 10.0) as i16; 4]
                    } else {
                        Vec::new()
                    },
                    series_db: if request.series {
                        self.series.clone()
                    } else {
                        Vec::new()
                    },
                    ..self.sound()
                }),
            action: self.action,
            cancel: self.cancel,
            ..ClientInput::default()
        };
        let output = self.run.tick(&obs, &client);
        if let FanCommand::Each(speeds) = &output.fans {
            self.asked.clone_from(speeds);
        }
        self.card = output.card;
        if let PumpCommand::Percent(percent) = output.pump {
            self.pump_asked = percent;
        }
        match &output.status.listen {
            Some(request)
                if self
                    .listening
                    .as_ref()
                    .is_none_or(|(before, _)| before.step_id != request.step_id) =>
            {
                self.listening = Some((request.clone(), self.now));
                self.series.clear();
                self.moments.clear();
            }
            Some(_) => {}
            None => self.listening = None,
        }
        let outcome = output.outcome.clone();
        self.outputs.push(output);
        outcome
    }

    fn finish(&mut self) -> Outcome {
        for _ in 0..3 * 3600 {
            if let Some(outcome) = self.tick() {
                return outcome;
            }
        }
        panic!("the part never ended");
    }

    fn record(&mut self) -> SoundRecord {
        match self.finish() {
            Outcome::Sounded(record) => *record,
            other => panic!("{other:?}"),
        }
    }

    fn power_at_rest(&self) -> f32 {
        let fans: f32 = self.fans.iter().flatten().sum();
        self.room
            + fans * (rpm_at(LEAST) / 1000.0).powi(5)
            + self.pump_at_full * (2200.0f32 / 3800.0).powi(5)
    }

    /// What a fan of this gain should add, in decibels, going from its
    /// slowest to a speed.
    fn added(&self, gain: f32, percent: u8) -> f32 {
        let law = |percent: u8| (rpm_at(percent) / 1000.0).powi(5);
        let rest = self.power_at_rest();
        power_to_db(rest + gain * (law(percent) - law(LEAST))) - power_to_db(rest)
    }
}

fn step(sound: &lianli_shared::tuning::PartSound, percent: u8) -> lianli_shared::tuning::SoundStep {
    *sound
        .steps
        .iter()
        .find(|step| step.percent == percent)
        .unwrap()
}

fn heard(rig: &mut Rig) -> SoundProfile {
    sound_profile(&rig.record())
}

#[test]
fn every_part_is_heard_by_itself_and_at_its_own_loudness() {
    let mut rig = Rig::new(&[2, 3], false);
    rig.fans = vec![vec![2e-7, 8e-7], vec![1e-7; 3]];
    let profile = heard(&mut rig);
    for (group, gains) in rig.fans.clone().iter().enumerate() {
        let sound = &profile.groups[group];
        let total: f32 = gains.iter().sum();
        for percent in [35, 65, 100] {
            let got = step(&sound.whole, percent).added_db;
            let want = rig.added(total, percent);
            assert!(
                (got - want).abs() < 0.5,
                "group {group} at {percent}: {got} for {want}"
            );
        }
        assert_eq!(sound.fans.len(), gains.len());
        for (fan, gain) in gains.iter().enumerate() {
            let got = step(&sound.fans[fan], 100).added_db;
            let want = rig.added(*gain, 100);
            assert!(
                (got - want).abs() < 0.5,
                "fan {fan} of {group}: {got} for {want}"
            );
        }
    }
    let pump = profile.pump.as_ref().unwrap();
    assert!(pump.steps.len() > 15, "{}", pump.steps.len());
    assert!(pump
        .steps
        .windows(2)
        .all(|pair| pair[1].added_db >= pair[0].added_db - 0.2));
    assert!(profile
        .groups
        .iter()
        .all(|group| group.whole.steps.iter().all(|step| !step.unsure)));
}

#[test]
fn everything_else_rests_while_one_fan_is_listened_to() {
    let mut rig = Rig::new(&[2, 3], false);
    rig.record();
    let mut alone = 0;
    for output in &rig.outputs {
        let (FanCommand::Each(speeds), Some(_)) = (&output.fans, &output.status.listen) else {
            continue;
        };
        let faster = speeds
            .iter()
            .flatten()
            .filter(|percent| **percent > LEAST)
            .count();
        assert!(matches!(faster, 0 | 1 | 4 | 8), "{speeds:?}");
        alone += usize::from(faster == 1);
        assert!(!output.status.wants_cpu_load);
    }
    assert!(alone > 0);
    let last = rig.outputs.last().unwrap();
    assert_eq!(last.fans, FanCommand::Release);
    assert_eq!(last.pump, PumpCommand::Leave);
    assert_eq!(last.status.state, TuningState::Finished);
}

#[test]
fn a_heating_fan_that_comes_on_does_not_change_what_is_found() {
    let mut calm = Rig::new(&[2, 3], false);
    let quiet_record = calm.record();
    let quiet = sound_profile(&quiet_record);
    let mut rig = Rig::new(&[2, 3], false);
    // As loud as the whole PC at its slowest, for four minutes.
    rig.heating = Some((100.0, 330.0, rig.power_at_rest()));
    let record = rig.record();
    assert!(
        rig.now > calm.now,
        "blocks with a change are measured again"
    );
    let profile = sound_profile(&record);
    for (before, after) in quiet.groups.iter().zip(&profile.groups) {
        for (before, after) in before.whole.steps.iter().zip(&after.whole.steps) {
            // The same added power over a louder room reads as fewer
            // decibels, so loud steps are what must agree.
            if before.added_db > 12.0 {
                assert!(
                    (before.added_db - after.added_db).abs() < 3.2,
                    "{before:?} {after:?}"
                );
            }
            assert!(!after.unsure, "{after:?}");
        }
    }
    let mut merged = fans_record(&rig);
    merge_sound(&mut merged, &record);
    let mut plain = fans_record(&calm);
    merge_sound(&mut plain, &quiet_record);
    for (with, without) in merged.groups.iter().zip(&plain.groups) {
        let level = |group: &crate::profile::GroupRecord| *group.levels_db.last().unwrap();
        let (with, without) = (level(with).unwrap(), level(without).unwrap());
        assert!((with - without).abs() < 0.3, "{with} {without}");
    }
}

#[test]
fn a_room_that_never_settles_ends_the_part_and_misleads_no_one() {
    let mut calm = Rig::new(&[1], false);
    let quiet = calm.record();
    let mut rig = Rig::new(&[1], false);
    let rest = rig.power_at_rest();
    let mut outcome = None;
    while outcome.is_none() {
        // Louder and quieter by turns, slower than any repeat can dodge.
        let loud = (rig.now as u64 / 97) % 2 == 1;
        rig.heating = loud.then_some((0.0, f64::MAX, rest * 3.0));
        outcome = rig.tick();
        assert!(
            rig.now < 3600.0,
            "a noisy room must not keep the part going"
        );
    }
    let Some(Outcome::Sounded(record)) = outcome else {
        panic!("{outcome:?}");
    };
    for take in record.takes.iter().filter(|take| !take.unsure) {
        let same = quiet.takes.iter().find(|calm| calm.part == take.part);
        let same = same.unwrap();
        // Over a louder room a part stands out less, but never more.
        let more = take.added_db() - same.added_db();
        assert!(more < 3.0, "{more} {take:?}");
        if same.added_db() > 12.0 {
            let apart = take.level_db - same.level_db;
            assert!(apart.abs() < 3.0, "{apart} {take:?}");
        }
    }
}

fn fans_record(rig: &Rig) -> crate::profile::RunRecord {
    let mut record = crate::profile::RunRecord::empty();
    record.groups = rig
        .groups
        .iter()
        .map(|group| crate::profile::GroupRecord {
            device_id: group.device_id.clone(),
            name: group.name.clone(),
            fan_count: group.fan_count,
            sweep: [(LEAST, 220), (45, 781)]
                .map(|(pwm_percent, rpm)| crate::sweep::RawSweepStep {
                    pwm_percent,
                    rpm: vec![rpm; usize::from(group.fan_count)],
                })
                .into(),
            stalled_at: None,
            levels_db: vec![None; 2],
            tones_db: Vec::new(),
            chosen_min: None,
        })
        .collect();
    record
}

#[test]
fn speeds_and_levels_take_the_place_of_what_the_other_part_recorded() {
    let mut rig = Rig::new(&[2, 3], false);
    let sound = rig.record();
    let mut record = fans_record(&rig);
    merge_sound(&mut record, &sound);
    let group = &record.groups[0];
    let percents: Vec<u8> = group.sweep.iter().map(|step| step.pwm_percent).collect();
    let expected: Vec<u8> = std::iter::once(LEAST)
        .chain((15..=100).step_by(5))
        .collect();
    assert_eq!(percents, expected);
    let at_45 = &group.sweep[7];
    assert!((i32::from(at_45.rpm[0]) - 900).abs() < 60, "{at_45:?}");
    assert!(group.levels_db.iter().all(Option::is_some));
    let floor = record.floor_db.unwrap();
    assert!((db_to_power(floor) / rig.power_at_rest() - 1.0).abs() < 0.05);

    let mut other = fans_record(&rig);
    other.groups[0].device_id = "wireless:99".into();
    let before = other.clone();
    merge_sound(&mut other, &sound);
    assert_eq!(other, before, "other fans were heard than were measured");
}

#[test]
fn few_and_unsure_measurements_make_no_group_loud_and_no_speed_a_whine() {
    let mut rig = Rig::new(&[3, 3], false);
    let mut sound = rig.record();
    // What a quick calibration on real fans gave: two speeds of each group,
    // one group's of no use, and the tone of a fan's blades at both.
    sound.takes.retain(
        |take| matches!(take.part, Part::Group { percent, .. } if [65, 100].contains(&percent)),
    );
    for take in &mut sound.takes {
        take.unsure = matches!(take.part, Part::Group { group: 1, .. });
        take.tones = vec![Tone {
            hz: 9.0 * f32::from(take.rpm[0][0]) / 60.0,
            prominence_db: 18.0,
        }];
    }
    let mut record = fans_record(&rig);
    for group in &mut record.groups {
        group.sweep = crate::plan::sweep_percents(LEAST)
            .into_iter()
            .map(|percent| crate::sweep::RawSweepStep {
                pwm_percent: percent,
                rpm: vec![rpm_at(percent) as u16; 3],
            })
            .collect();
        group.levels_db = vec![None; group.sweep.len()];
    }
    merge_sound(&mut record, &sound);
    let profile = crate::profile::build_profile(record);
    let loudest = |group: usize| profile.groups[group].steps.last().unwrap().excess_power;
    let ratio = loudest(1) / loudest(0);
    assert!((0.3..3.0).contains(&ratio), "{ratio}");
    for group in &profile.groups {
        assert!(group.hum_bands.is_empty(), "{:?}", group.hum_bands);
    }
}

#[test]
fn a_group_that_roars_when_it_speeds_up_is_given_the_time_it_needs() {
    use crate::sound_map::quiet_ramp;
    let mut rig = Rig::new(&[2, 3], false);
    rig.roars = Some((1, 130.0));
    let record = rig.record();
    let of = |group: usize| -> Vec<(u8, bool)> {
        record
            .ramps
            .iter()
            .filter(|ramp| ramp.group == group)
            .map(|ramp| (ramp.seconds, ramp.louder_db >= RAMP_LOUD_DB))
            .collect()
    };
    assert_eq!(of(0), [(0, false)], "a quiet jump needs no slower one");
    assert_eq!(of(1), [(0, true), (4, true), (8, false)]);
    let profile = sound_profile(&record);
    assert_eq!(quiet_ramp(&profile, "wireless:00"), None);
    assert_eq!(quiet_ramp(&profile, "wireless:01"), Some(5.0));
}

#[test]
fn a_group_that_roars_however_slowly_is_not_slowed_for_nothing() {
    let mut rig = Rig::new(&[2], false);
    rig.roars = Some((0, 5.0));
    let record = rig.record();
    assert_eq!(record.ramps.len(), 4);
    let profile = sound_profile(&record);
    assert_eq!(crate::sound_map::quiet_ramp(&profile, "wireless:00"), None);
}

#[test]
fn an_older_sound_part_does_not_bring_back_a_speed_at_which_fans_now_stall() {
    let mut rig = Rig::new(&[2], false);
    let mut sound = rig.record();
    sound.created_unix = 10;
    let mut record = fans_record(&rig);
    record.created_unix = 20;
    record.groups[0].sweep[0].pwm_percent = 19;
    record.groups[0].sweep[0].rpm = vec![380; 2];
    merge_sound(&mut record, &sound);
    let group = &record.groups[0];
    assert_eq!(group.sweep[0].pwm_percent, 19);
    let at_45 = group.sweep.iter().find(|step| step.pwm_percent == 45);
    assert_eq!(
        at_45.unwrap().rpm,
        [781; 2],
        "the newer part's speeds stand"
    );
}

#[test]
fn fans_that_did_not_get_there_change_nothing_known_about_that_speed() {
    let mut rig = Rig::new(&[2], false);
    let mut sound = rig.record();
    for take in &mut sound.takes {
        if matches!(take.part, Part::Group { percent: 45, .. }) {
            take.missed = true;
            take.rpm = vec![vec![2300; 2]];
        }
    }
    let mut record = fans_record(&rig);
    merge_sound(&mut record, &sound);
    let group = &record.groups[0];
    let index = group.sweep.iter().position(|step| step.pwm_percent == 45);
    assert_eq!(group.sweep[index.unwrap()].rpm, [781; 2]);
    assert_eq!(group.levels_db[index.unwrap()], None);
}

#[test]
fn a_restless_quiet_room_does_not_drag_the_part_out() {
    // Fans that are barely heard up to half speed, 19 dB over the room at full.
    const ROOM: f32 = 1.6e-7;
    let mut calm = Rig::new(&[2], false);
    calm.room = ROOM;
    let quiet = calm.record();
    let mut rig = Rig::new(&[2], false);
    rig.room = ROOM;
    rig.restless = true;
    let record = rig.record();
    assert!(rig.now < calm.now * 1.3, "{} against {}", rig.now, calm.now);
    let unsure = record.takes.iter().filter(|take| take.unsure).count();
    assert!(unsure * 20 < record.takes.len(), "{unsure}");
    for (take, calm) in record.takes.iter().zip(&quiet.takes) {
        let apart = take.level_db - calm.level_db;
        assert!(take.unsure || apart.abs() < 3.0, "{apart} {take:?}");
    }
}

#[test]
fn a_pump_off_its_published_range_does_not_drag_the_part_out() {
    let mut calm = Rig::new(&[2], false);
    calm.record();
    let mut rig = Rig::new(&[2], false);
    rig.pump_offset = 250.0;
    let record = rig.record();
    assert!(record.takes.iter().all(|take| !take.missed && !take.unsure));
    assert!(rig.now < calm.now * 1.5, "{} against {}", rig.now, calm.now);
}

#[test]
fn a_fan_that_reads_nothing_at_first_does_not_drag_the_part_out() {
    let mut calm = Rig::new(&[3], false);
    calm.record();
    let mut rig = Rig::new(&[3], false);
    rig.mute_fan_until = Some((0, 1, 40.0));
    let record = rig.record();
    assert!(rig.now < calm.now * 1.3, "{} against {}", rig.now, calm.now);
    assert!(record.takes.iter().filter(|take| take.missed).count() <= 1);
}

#[test]
fn a_tone_goes_to_the_fan_whose_speed_it_follows() {
    let mut rig = Rig::new(&[2, 3], false);
    rig.odd_tone = Some((1, 2, 5.5));
    let profile = heard(&mut rig);
    let odd = |fan: usize| {
        profile.groups[1].fans[fan]
            .tones
            .iter()
            .any(|tone| (tone.per_turn - 5.5).abs() < 0.1)
    };
    assert_eq!([odd(0), odd(1), odd(2)], [false, false, true]);
    let blades = &profile.groups[0].fans[0].tones;
    assert!(
        blades
            .iter()
            .any(|tone| (tone.per_turn - BLADES).abs() < 0.2),
        "{blades:?}"
    );
    assert!(profile.steady_tones.iter().any(|tone| tone.hz == 120.0));
    let everywhere = profile.groups.iter().flat_map(|group| &group.fans);
    assert!(everywhere
        .flat_map(|fan| &fan.tones)
        .all(|tone| (tone.hz - 120.0).abs() > 5.0));
}

#[test]
fn fans_that_only_run_together_are_measured_as_a_group() {
    let mut rig = Rig::new(&[2, 3], false);
    rig.ganged = true;
    let record = rig.record();
    assert!(record.groups.iter().all(|group| !group.separate));
    assert!(record
        .takes
        .iter()
        .all(|take| !matches!(take.part, Part::Fan { .. })));
    let profile = sound_profile(&record);
    assert!(profile.groups.iter().all(|group| group.fans.is_empty()));
    assert!(profile.groups[1].whole.steps.len() > 15);
}

#[test]
fn a_fan_goes_by_the_place_its_speed_is_reported_at() {
    let mut rig = Rig::new(&[3], false);
    rig.wiring = [2, 1, 0, 3];
    rig.fans = vec![vec![2e-7, 2e-7, 1.6e-6]];
    let profile = heard(&mut rig);
    let added: Vec<f32> = profile.groups[0]
        .fans
        .iter()
        .map(|fan| step(fan, 100).added_db)
        .collect();
    assert!(added[2] > added[0] + 5.0, "{added:?}");
    assert!((added[0] - added[1]).abs() < 0.5, "{added:?}");
}

#[test]
fn the_rooms_own_share_is_told_from_the_slowest_pc() {
    let mut rig = Rig::new(&[2, 3], false);
    // Loud enough at their slowest that the room is well under them.
    rig.fans = vec![vec![2e-6; 2], vec![2e-6; 3]];
    rig.pump_at_full = 4e-7;
    rig.room = 1e-7;
    let want = power_to_db(rig.room) - power_to_db(rig.power_at_rest());
    let got = heard(&mut rig).room_below_db.expect("a share");
    assert!((got - want).abs() < 1.5, "{got} for {want}");
}

#[test]
fn a_microphone_that_hears_no_fans_ends_the_part_at_once() {
    let mut rig = Rig::new(&[2, 3], false);
    rig.deaf = true;
    assert_eq!(rig.finish(), Outcome::Aborted(AbortReason::NotHeard));
    assert!(rig.now < 180.0, "{}", rig.now);
}

#[test]
fn a_microphone_that_stops_answering_ends_the_part() {
    let mut rig = Rig::new(&[2], false);
    rig.silent_from = Some(100.0);
    let ended = rig.finish();
    assert!(
        matches!(ended, Outcome::Unfinished(_, AbortReason::MicrophoneLost)),
        "{ended:?}"
    );
    assert!(rig.now < 400.0, "{}", rig.now);
}

#[test]
fn it_says_which_part_of_the_pc_it_is_on() {
    let mut rig = Rig::new(&[2, 3, 1], false);
    rig.record();
    let id = |group: usize| rig.groups[group].device_id.clone();
    let shown: Vec<&TuningFocus> = rig
        .outputs
        .iter()
        .filter_map(|output| output.status.focus.as_ref())
        .collect();
    for expected in [
        TuningFocus::Quiet,
        TuningFocus::Everything,
        TuningFocus::Group { device_id: id(1) },
        TuningFocus::Fan {
            device_id: id(0),
            fan: 1,
        },
        TuningFocus::Pair {
            first: id(0),
            second: id(1),
        },
        TuningFocus::Pump,
        TuningFocus::FansAndPump,
        TuningFocus::Ramp { device_id: id(0) },
    ] {
        assert!(shown.contains(&&expected), "{expected:?}");
    }
    let alone = TuningFocus::Group { device_id: id(0) };
    for output in &rig.outputs {
        assert!(!output.status.again);
        assert_eq!(output.status.readings.cpu_percent, Some(rig.cpu_usage));
        let (FanCommand::Each(fans), Some(focus)) = (&output.fans, &output.status.focus) else {
            continue;
        };
        if *focus == alone {
            assert_eq!(fans[1], [LEAST; 4]);
        }
        if *focus == TuningFocus::Quiet {
            assert!(fans.iter().all(|fans| *fans == [LEAST; 4]));
        }
    }
}

#[test]
fn heat_ends_the_part_and_holds_the_fans_at_full() {
    for warm in [
        |rig: &mut Rig| rig.cpu_c = 91.0,
        |rig: &mut Rig| rig.board = Some(101.0),
    ] {
        let mut rig = Rig::new(&[2], false);
        for _ in 0..60 {
            assert!(rig.tick().is_none());
        }
        warm(&mut rig);
        let from = rig.now;
        assert!(matches!(rig.finish(), Outcome::Aborted(_)));
        assert!(rig.now - from >= COOLDOWN_MAX_SECONDS);
        assert!(rig.outputs[61..rig.outputs.len() - 1]
            .iter()
            .all(|output| output.fans == FanCommand::Full && output.pump == PumpCommand::Full));
    }
}

#[test]
fn the_check_says_what_the_microphone_hears_and_keeps_nothing() {
    let mut rig = Rig::new(&[2, 3], true);
    assert_eq!(rig.finish(), Outcome::Checked);
    let status = &rig.outputs.last().unwrap().status;
    let check = status.sound_check.unwrap();
    assert!(
        check.hears_fans && check.hears_slow_fans && !check.unsteady,
        "{check:?}"
    );
    assert!(check.slowest_db < check.low_db && check.low_db < check.full_db);
    assert_eq!(status.state, TuningState::Finished);
    assert!(rig.now < 120.0, "{}", rig.now);

    let mut deaf = Rig::new(&[2, 3], true);
    deaf.deaf = true;
    assert_eq!(deaf.finish(), Outcome::Checked);
    let check = deaf.outputs.last().unwrap().status.sound_check.unwrap();
    assert!(!check.hears_fans && !check.hears_slow_fans);
}

#[test]
fn a_busy_pc_is_asked_about_before_its_fans_are_slowed() {
    let mut rig = Rig::new(&[2], false);
    rig.cpu_usage = 60.0;
    for _ in 0..30 {
        rig.tick();
    }
    let waiting = rig.outputs.last().unwrap();
    assert_eq!(waiting.status.prompt, Some(TuningPrompt::IdleBusy));
    assert_eq!(waiting.fans, FanCommand::Full);
    rig.action = Some(TuningAction::Continue);
    assert!(matches!(rig.finish(), Outcome::Sounded(_)));
}

#[test]
fn wireless_fans_that_report_late_and_evenly_are_waited_for_and_no_longer() {
    let run = SoundRun::shortened(
        1,
        100,
        groups(&[2, 3, 3]),
        available(true),
        None,
        vec![LEAST; 3],
    );
    let mut rig = Rig::new(&[2, 3, 3], false);
    rig.run = Run::Few(Box::new(run.unwrap()));
    rig.radio = true;
    let record = rig.record();
    assert!(record.takes.iter().all(|take| !take.missed));
    assert!(record.references.iter().all(|take| !take.missed));
    let per_take = rig.now / (record.takes.len() + record.references.len()) as f64;
    assert!(per_take < 32.0, "{per_take} s for each");
}

#[test]
fn the_time_given_up_front_is_about_what_it_takes() {
    let mut rig = Rig::new(&[2, 3, 3], false);
    rig.radio = true;
    rig.record();
    let planned = f64::from(whole_seconds(
        &groups(&[2, 3, 3]),
        true,
        false,
        0,
        false,
        &[],
    ));
    assert!(
        (0.8..=1.25).contains(&(rig.now / planned)),
        "{} of {planned}",
        rig.now
    );
}

#[test]
fn a_part_that_is_stopped_goes_on_where_it_was() {
    let mut whole = Rig::new(&[2, 3], false);
    let full = whole.record();
    let mut rig = Rig::new(&[2, 3], false);
    while rig.now < 250.0 {
        assert!(rig.tick().is_none());
    }
    rig.cancel = true;
    let Outcome::Unfinished(before, AbortReason::Cancelled) = rig.finish() else {
        panic!("nothing was kept");
    };
    assert!(before.done.len() >= 2, "{:?}", before.done);
    let again = |created: u64, before: &SoundRecord| {
        let mut rig = Rig::new(&[2, 3], false);
        let plan = WholePlan {
            before: Some(before.clone()),
            ..plan(&[2, 3])
        };
        rig.run = Run::Whole(Box::new(WholeRun::new(2, created, plan).unwrap()));
        let record = rig.record();
        (rig.now, record)
    };
    let (took, record) = again(1_000, &before);
    assert!(took < whole.now - 120.0, "{took} of {}", whole.now);
    assert_eq!(record.done.len(), full.done.len());
    assert_eq!(record.takes.len(), full.takes.len());
    let (took, _) = again(100 + 2 * 24 * 3600, &before);
    assert!(took > whole.now - 30.0, "an old one is not gone on with");
}

#[test]
fn groups_without_a_known_slowest_speed_are_raised_until_their_fans_turn() {
    let mut rig = Rig::new(&[2, 3], false);
    let plan = WholePlan {
        minimums: None,
        ..plan(&[2, 3])
    };
    rig.run = Run::Whole(Box::new(WholeRun::new(1, 100, plan).unwrap()));
    rig.stands_below = Some((1, 20));
    let record = rig.record();
    let least: Vec<u8> = record
        .groups
        .iter()
        .map(|group| group.min_percent)
        .collect();
    assert_eq!(least, [LEAST, 25]);
}

#[test]
fn a_resonance_between_two_speeds_of_the_old_steps_is_found() {
    let mut rig = Rig::new(&[2, 3], false);
    // Between 48 and 53%, which steps of 45 and 55% would both miss.
    rig.rings = Some((1, 960.0, 1060.0, 6.0));
    let sound = rig.record();
    let mut record = fans_record(&rig);
    merge_sound(&mut record, &sound);
    let profile = crate::profile::build_profile(record);
    assert!(profile.groups[0].hum_bands.is_empty());
    let bands = &profile.groups[1].hum_bands;
    assert!(
        bands
            .iter()
            .any(|band| band.low_percent <= 50 && band.high_percent >= 50),
        "{bands:?}"
    );
}

#[test]
fn the_cards_fans_are_heard_only_while_the_card_is_calm() {
    let with_card = || {
        let mut rig = Rig::new(&[2], false);
        let mut plan = plan(&[2]);
        plan.available.card = Some(crate::conductor::CardInfo { min_percent: 30 });
        rig.run = Run::Whole(Box::new(WholeRun::new(1, 100, plan).unwrap()));
        rig
    };
    let mut rig = with_card();
    let record = rig.record();
    let heard: Vec<u8> = record
        .takes
        .iter()
        .filter_map(|take| match take.part {
            Part::Card { percent } => Some(percent),
            _ => None,
        })
        .collect();
    assert_eq!((heard[0], *heard.last().unwrap()), (30, 100));
    let asked = rig.outputs.iter().filter_map(|output| output.card);
    assert!(asked.clone().all(|percent| (30..=100).contains(&percent)));
    assert!(rig.outputs.last().unwrap().card.is_none());

    let mut warm = with_card();
    while warm.card.is_none() {
        assert!(warm.tick().is_none());
    }
    warm.gpu_c = 65.0;
    warm.tick();
    assert_eq!(warm.card, None, "it gets its fans back at once");
    let record = warm.record();
    let card = |take: &Take| matches!(take.part, Part::Card { .. });
    assert!(!record.takes.iter().any(card));
}

#[test]
fn the_speeds_of_a_mode_are_played_and_measured() {
    let mut rig = Rig::new(&[2, 3], false);
    let playback = Playback {
        mode: lianli_shared::tuning::CoolingMode::Quiet,
        cpu_c: 70,
        fans: vec![40, 60],
        pump: Some(50),
    };
    let plan = WholePlan {
        playbacks: vec![playback.clone()],
        ..plan(&[2, 3])
    };
    rig.run = Run::Whole(Box::new(WholeRun::new(1, 100, plan).unwrap()));
    let record = rig.record();
    assert_eq!(record.played.len(), 1);
    let played = &record.played[0];
    assert_eq!(played.playback, playback);
    let law = |percent: u8| (rpm_at(percent) / 1000.0).powi(5);
    let own =
        2e-7 * (2.0 * law(40) + 3.0 * law(60)) + rig.pump_at_full * (3000.0f32 / 3800.0).powi(5);
    let want = power_to_db(rig.room + own);
    assert!(
        (played.level_db - want).abs() < 0.3,
        "{played:?} for {want}"
    );
}

#[test]
fn two_groups_that_amplify_each_other_are_found_and_kept_apart() {
    use lianli_shared::tuning::{CoolingMode, GroupSetting};
    let mut calm = Rig::new(&[2, 3, 3], false);
    assert!(heard(&mut calm).clashes.is_empty());

    let mut rig = Rig::new(&[2, 3, 3], false);
    rig.clash = Some((0, 2, 700.0, 1100.0));
    let sound = rig.record();
    let found = sound_profile(&sound).clashes;
    let pair: Vec<_> = found.iter().filter(|clash| !clash.pump).collect();
    assert_eq!(pair.len(), 1, "{found:?}");
    assert_eq!(pair[0].device_ids, ["wireless:00", "wireless:02"]);
    assert!(pair[0].low_percent <= 45 && pair[0].high_percent >= 50);
    // It was also played with one of them faster, which keeps them quiet.
    let apart = pair[0].apart_db.expect("they were heard apart");
    assert!(apart < 1.0, "{apart}");

    let mut record = crate::profile::testkit::record();
    for (group, known) in record.groups.iter_mut().zip(&sound.groups) {
        group.device_id.clone_from(&known.device_id);
        group.fan_count = known.fan_count;
    }
    merge_sound(&mut record, &sound);
    let profile = crate::profile::build_profile_with_parts(record, None, Some(&sound));
    let quiet = &profile.modes[0];
    assert_eq!(quiet.mode, CoolingMode::Quiet);
    let speed = |group: usize, celsius: f32| match &quiet.groups[group] {
        GroupSetting::Curve { points, .. } => crate::sweep::interpolate(points, celsius),
        _ => 0.0,
    };
    for celsius in (300..900).map(|tenth| tenth as f32 / 10.0) {
        let (a, b) = (speed(0, celsius), speed(2, celsius));
        let alike = |speed: f32| (38.0..52.0).contains(&speed);
        assert!(
            !(alike(a) && alike(b) && (a - b).abs() < 3.0),
            "{a} and {b} at {celsius}"
        );
    }
}

#[test]
fn groups_that_stay_loud_a_little_apart_are_not_kept_apart_for_nothing() {
    let curves = |within: f32| {
        let mut rig = Rig::new(&[2, 3, 3], false);
        rig.clash = Some((0, 2, 700.0, 1100.0));
        rig.clash_within = within;
        let sound = rig.record();
        let clashes = sound_profile(&sound).clashes;
        let pair = clashes.iter().find(|clash| !clash.pump).unwrap().clone();
        let mut record = crate::profile::testkit::record();
        for (group, known) in record.groups.iter_mut().zip(&sound.groups) {
            group.device_id.clone_from(&known.device_id);
            group.fan_count = known.fan_count;
        }
        merge_sound(&mut record, &sound);
        let mut profile = crate::profile::build_profile_with_parts(record, None, Some(&sound));
        (pair, profile.modes.swap_remove(0).groups)
    };
    let (helped, apart) = curves(100.0);
    let (not_helped, together) = curves(400.0);
    assert!(helped.apart_db.unwrap() < 1.0, "{helped:?}");
    assert!(not_helped.apart_db.unwrap() > 3.0, "{not_helped:?}");
    assert!(!not_helped.kept_apart);
    assert_ne!(apart, together);
}

#[test]
fn a_fan_whose_reports_stay_away_is_tried_again_and_never_called_silent() {
    let alone = |output: &Output| matches!(&output.status.focus, Some(TuningFocus::Fan { device_id, fan: 0 }) if device_id == "wireless:01");
    let run = |silent_for: f64| {
        let mut rig = Rig::new(&[2, 3], false);
        while !rig.outputs.last().is_some_and(alone) {
            assert!(rig.tick().is_none());
        }
        rig.frozen = Some((1, rig.now + 2.0, rig.now + silent_for));
        let record = rig.record();
        let missed = record.takes.iter().filter(|take| take.missed).count();
        (sound_profile(&record), missed)
    };
    // Silent during one try: the next one hears it.
    let (once, missed) = run(35.0);
    let fans = &once.groups[1].fans;
    assert_eq!((fans.len(), missed), (3, 0));
    assert!(fans.iter().all(|fan| !fan.unheard));
    let full = |fan: usize| step(&fans[fan], 100);
    assert!((full(0).added_db - full(1).added_db).abs() < 1.0);

    // Silent through all of them: it says so, and the others still count,
    // whichever fan each slot turns out to drive.
    let mut rewired = Rig::new(&[3, 3], false);
    rewired.wiring = [2, 1, 0, 3];
    while !rewired.outputs.last().is_some_and(alone) {
        assert!(rewired.tick().is_none());
    }
    rewired.frozen = Some((1, rewired.now + 2.0, rewired.now + 200.0));
    let record = rewired.record();
    assert!(record.groups[1].separate);
    let unheard: Vec<bool> = sound_profile(&record).groups[1]
        .fans
        .iter()
        .map(|fan| fan.unheard)
        .collect();
    assert_eq!(
        unheard.iter().filter(|unheard| **unheard).count(),
        1,
        "{unheard:?}"
    );
    // A close look added later still tells the fans apart, and hears it.
    let added = enhanced(&[3, 3], Some(record), 3 * 24 * 3600).record();
    let fans = &sound_profile(&added).groups[1].fans;
    assert!(fans.iter().all(|fan| !fan.unheard), "{fans:?}");

    let (never, _) = run(200.0);
    let fans = &never.groups[1].fans;
    assert_eq!(fans.len(), 3);
    assert!(fans[0].unheard, "{:?}", fans[0]);
    assert!(!fans[1].unheard && !fans[2].unheard);
}

#[test]
fn a_close_look_goes_where_the_noise_jumps() {
    let mut rig = enhanced(&[2, 3], None, 100);
    // Four times the noise from 1450 rpm on: between 70% and 75%.
    rig.rings = Some((1, 1450.0, 3000.0, 4.0));
    let record = rig.record();
    let held: Vec<u8> = record
        .held
        .iter()
        .filter_map(|take| match take.part {
            Part::Group { group: 1, percent } => Some(percent),
            _ => None,
        })
        .collect();
    assert!(held.contains(&75), "{held:?}");
    assert!(held.len() <= HELD_FANS.len() + 4, "{held:?}");
    assert!(held.windows(2).all(|pair| pair[0] < pair[1]), "{held:?}");
}

#[test]
fn a_steady_look_replaces_what_a_glide_was_unsure_of() {
    let mut first = Rig::new(&[2, 3], false);
    let mut plain = first.record();
    let of = |record: &SoundRecord| {
        let mut takes = record.takes.iter();
        let part = Part::Group {
            group: 1,
            percent: 80,
        };
        takes.find(|take| take.part == part).cloned().unwrap()
    };
    let right = of(&plain).added_db();
    for take in &mut plain.takes {
        if matches!(
            take.part,
            Part::Group {
                group: 1,
                percent: 80
            }
        ) {
            take.level_db += 9.0;
            take.unsure = true;
        }
    }
    let record = enhanced(&[2, 3], Some(plain), 3 * 24 * 3600).record();
    let settled = of(&record);
    assert!(!settled.unsure);
    assert!((settled.added_db() - right).abs() < 0.5, "{settled:?}");
}

#[test]
fn one_group_by_itself_gets_a_measured_loudness_and_sensible_modes() {
    let mut rig = Rig::new(&[3], false);
    let sound = rig.record();
    let mut record = fans_record(&rig);
    merge_sound(&mut record, &sound);
    let profile = crate::profile::build_profile(record);
    let group = &profile.groups[0];
    let full = group.steps.last().unwrap();
    assert!(full.measured, "{full:?}");
    let louder = power_to_db(1.0 + full.excess_power / profile.floor_power);
    let want = rig.added(3.0 * 2e-7, 100);
    assert!((louder - want).abs() < 1.0, "{louder} dB for {want}");
}

#[test]
fn single_fans_heard_before_a_stop_still_count_after_it() {
    let mut rig = Rig::new(&[3], false);
    let some_fan = |outputs: &[Output]| {
        let alone = |output: &Output| match &output.fans {
            FanCommand::Each(fans) => fans[0].iter().filter(|p| **p > LEAST).count() == 1,
            _ => false,
        };
        outputs.iter().filter(|output| alone(output)).count()
    };
    while some_fan(&rig.outputs) < 60 {
        assert!(rig.tick().is_none());
    }
    rig.cancel = true;
    let Outcome::Unfinished(before, _) = rig.finish() else {
        panic!("nothing was kept");
    };
    let heard = |record: &SoundRecord| {
        let fan = |take: &&Take| matches!(take.part, Part::Fan { .. });
        record.takes.iter().filter(fan).count()
    };
    assert!(heard(&before) > 0);
    let mut again = Rig::new(&[3], false);
    let plan = WholePlan {
        before: Some(*before),
        ..plan(&[3])
    };
    again.run = Run::Whole(Box::new(WholeRun::new(2, 1_000, plan).unwrap()));
    let record = again.record();
    assert!(record.groups[0].separate);
    assert_eq!(sound_profile(&record).groups[0].fans.len(), 3);
}

#[test]
fn a_long_recording_that_never_comes_ends_the_part() {
    let mut rig = Rig::new(&[2], false);
    rig.loses_long_recordings = true;
    let ended = rig.finish();
    assert_eq!(ended, Outcome::Aborted(AbortReason::MicrophoneLost));
    assert!(rig.now < 600.0, "{}", rig.now);
}

#[test]
fn a_pump_or_a_card_that_did_not_follow_is_not_taken_for_silent() {
    let mut rig = Rig::new(&[2], false);
    let mut plan = plan(&[2]);
    plan.available.card = Some(crate::conductor::CardInfo { min_percent: 30 });
    rig.run = Run::Whole(Box::new(WholeRun::new(1, 100, plan).unwrap()));
    rig.pump_stands = true;
    rig.card_stands = true;
    let record = rig.record();
    let of = |wanted: fn(&Part) -> bool| {
        let takes = record.takes.iter().filter(move |take| wanted(&take.part));
        takes.map(|take| take.missed).collect::<Vec<_>>()
    };
    for missed in [
        of(|part| matches!(part, Part::Pump { .. })),
        of(|part| matches!(part, Part::Card { .. })),
    ] {
        assert!(!missed.is_empty() && missed.iter().all(|missed| *missed));
    }
    assert_eq!(record.pump_unheard_up_to(), None);
}

#[test]
fn a_card_that_keeps_its_fans_ends_the_part_and_keeps_the_pieces() {
    let mut rig = Rig::new(&[2], false);
    while rig.now < 200.0 {
        assert!(rig.tick().is_none());
    }
    rig.card_stuck = true;
    let ended = rig.finish();
    assert!(
        matches!(ended, Outcome::Unfinished(_, AbortReason::CardStuck)),
        "{ended:?}"
    );
}

#[test]
fn a_cards_slowest_speed_is_heard_while_it_runs_at_it() {
    let mut rig = Rig::new(&[2], false);
    let mut plan = plan(&[2]);
    plan.available.card = Some(crate::conductor::CardInfo { min_percent: 30 });
    rig.run = Run::Whole(Box::new(WholeRun::new(1, 100, plan).unwrap()));
    rig.card_at_full = 1e-4;
    let card = heard(&mut rig).card.unwrap();
    let slowest = &card.steps[0];
    assert_eq!(slowest.percent, 30);
    assert!((800..1000).contains(&slowest.rpm), "{slowest:?}");
    assert!(slowest.added_db > 3.0, "{slowest:?}");
}

fn enhanced(counts: &[u8], before: Option<SoundRecord>, created: u64) -> Rig {
    let mut rig = Rig::new(counts, false);
    let plan = WholePlan {
        enhanced: true,
        before,
        ..plan(counts)
    };
    rig.run = Run::Whole(Box::new(WholeRun::new(2, created, plan).unwrap()));
    rig
}

#[test]
fn an_enhanced_part_holds_still_while_it_looks_closely() {
    let mut rig = enhanced(&[2, 3], None, 100);
    let record = rig.record();
    let percents = |wanted: &dyn Fn(&Part) -> Option<u8>| -> Vec<u8> {
        let parts = record.held.iter().map(|take| &take.part);
        parts.filter_map(wanted).collect()
    };
    let group = percents(&|part| match part {
        Part::Group { group: 1, percent } => Some(*percent),
        _ => None,
    });
    let base = [40, 50, 60, 70, 80, 90, 100];
    assert!(
        base.iter().all(|percent| group.contains(percent)),
        "{group:?}"
    );
    let pump = percents(&|part| match part {
        Part::Pump { percent } => Some(*percent),
        _ => None,
    });
    assert_eq!(pump, [25, 50, 75, 100]);
    let fans = percents(&|part| match part {
        Part::Fan { percent, .. } => Some(*percent),
        _ => None,
    });
    assert_eq!(fans, [100; 5]);
    assert_eq!(record.held[0].part, Part::Reference);
    let names: std::collections::BTreeSet<&str> = record
        .held
        .iter()
        .map(|take| take.recording.as_deref().unwrap())
        .collect();
    assert_eq!(names.len(), record.held.len(), "each has its own recording");
    assert!(names.iter().all(|name| name.starts_with("100/")));
    for take in &record.held {
        assert!(take.reached && !take.unsure, "{take:?}");
        assert_eq!(take.close_db.len(), 4);
        if let Part::Group { group, percent } = take.part {
            let rpm = f32::from(take.rpm[group][0]);
            assert!((rpm - rpm_at(percent)).abs() < 10.0, "{take:?}");
        }
    }
    // While it looks closely nothing changes speed.
    let looks = rig.outputs.windows(2).filter(|pair| {
        let close = |output: &Output| {
            let listen = output.status.listen.as_ref();
            listen
                .filter(|listen| listen.close.is_some())
                .map(|listen| listen.step_id)
        };
        close(&pair[0]).is_some() && close(&pair[0]) == close(&pair[1])
    });
    let mut count = 0;
    for pair in looks {
        assert_eq!((&pair[0].fans, pair[0].pump), (&pair[1].fans, pair[1].pump));
        count += 1;
    }
    assert!(count > 100);
    let plain = Rig::new(&[2, 3], false).record();
    assert!(plain.held.is_empty());
    assert_eq!(plain.takes.len(), record.takes.len());
}

#[test]
fn an_old_report_is_not_taken_for_a_steady_new_speed() {
    let mut rig = enhanced(&[2, 3], None, 100);
    let holding = |output: &Output| {
        let FanCommand::Each(speeds) = &output.fans else {
            return false;
        };
        let held = matches!(output.status.focus, Some(TuningFocus::Everything));
        held && output.status.step > 6 && speeds[..] == [[60; 4]; 2]
    };
    while !rig.outputs.last().is_some_and(holding) {
        assert!(rig.tick().is_none());
    }
    let from = rig.now;
    rig.frozen = Some((1, from, from + 30.0));
    while !rig
        .outputs
        .last()
        .unwrap()
        .status
        .listen
        .as_ref()
        .is_some_and(|listen| listen.close.is_some())
    {
        assert!(rig.tick().is_none());
    }
    assert!(
        rig.now >= from + 30.0,
        "it listened after {} s",
        rig.now - from
    );
}

#[test]
fn a_close_look_is_added_to_a_part_that_was_finished_before() {
    let mut first = Rig::new(&[2, 3], false);
    let plain = first.record();
    assert_eq!(plain.ended_unix, Some(100 + first.now as u64 - 1));
    let day = 24 * 3600;
    let mut rig = enhanced(&[2, 3], Some(plain.clone()), 3 * day);
    let record = rig.record();
    let parts =
        |record: &SoundRecord| -> Vec<Part> { record.takes.iter().map(|take| take.part).collect() };
    assert_eq!(parts(&record), parts(&plain));
    assert!(record.held.len() > 20);
    assert!(record.ended_unix > Some(3 * day));
    let mut whole = enhanced(&[2, 3], None, 100);
    whole.record();
    assert!(
        rig.now < whole.now - 0.8 * first.now,
        "{} of {}",
        rig.now,
        whole.now
    );
    // Once it has one, or is old, everything is heard anew.
    for (before, created) in [(record, 3 * day + 9_000), (plain, 9 * day)] {
        let mut again = enhanced(&[2, 3], Some(before), created);
        again.record();
        assert!(again.now > whole.now - 60.0);
    }
}

#[test]
fn the_time_given_up_front_covers_the_close_look() {
    let mut rig = enhanced(&[2, 3, 3], None, 100);
    rig.radio = true;
    rig.record();
    let planned = f64::from(whole_seconds(
        &groups(&[2, 3, 3]),
        true,
        false,
        0,
        true,
        &[],
    ));
    assert!(
        (0.8..=1.25).contains(&(rig.now / planned)),
        "{} of {planned}",
        rig.now
    );
}

#[test]
fn a_fan_is_compared_at_the_speed_it_was_held_at() {
    let mut rig = enhanced(&[3], None, 100);
    rig.fans[0][2] = 8e-7;
    let mut record = rig.record();
    let of_fan = |part: &Part, who: usize| matches!(part, Part::Fan { fan, .. } if *fan == who);
    // On its way through the speeds this one never seemed to get going.
    for take in &mut record.takes {
        if of_fan(&take.part, 0) {
            take.level_db = take.reference_db;
            take.rpm[0][0] = 646;
        }
    }
    let sound = sound_profile(&record);
    let full = |fan: usize| step(&sound.groups[0].fans[fan], 100);
    assert!(full(0).rpm.abs_diff(full(1).rpm) < 10);
    assert!((full(0).added_db - full(1).added_db).abs() < 0.5);
    assert!(full(2).added_db > full(1).added_db + 3.0);
}

#[test]
fn a_close_look_is_drawn_and_knows_how_many_blades_a_fan_has() {
    use lianli_shared::tuning::PictureOf;
    let mut rig = enhanced(&[2, 3], None, 100);
    let drawn = crate::sound_map::pictures(&rig.record());
    assert_eq!(drawn.close_quiet_db.len(), 4);
    let of = |wanted: PictureOf| drawn.close.iter().find(|picture| picture.of == wanted);
    let group = of(PictureOf::Group {
        device_id: "wireless:01".into(),
    })
    .unwrap();
    assert_eq!(group.blades, Some(BLADES as u8));
    assert!(group.rows.len() >= 7);
    assert!(group
        .rows
        .windows(2)
        .all(|pair| pair[0].percent < pair[1].percent));
    let pump = of(PictureOf::Pump).unwrap();
    assert_eq!(pump.blades, None, "none of its pitches follows it");
}

#[test]
fn every_part_can_be_drawn_with_its_speeds_in_order() {
    use lianli_shared::tuning::PictureOf;
    let mut rig = Rig::new(&[2, 3], false);
    let drawn = crate::sound_map::pictures(&rig.record()).pictures;
    let has = |of: PictureOf| drawn.iter().any(|picture| picture.of == of);
    let device_id = || "wireless:01".to_string();
    assert!(has(PictureOf::Everything) && has(PictureOf::Pump));
    assert!(has(PictureOf::Group {
        device_id: device_id()
    }));
    assert!(has(PictureOf::Fan {
        device_id: device_id(),
        fan: 2
    }));
    for picture in &drawn {
        assert!(picture.rows.len() > 10, "{:?}", picture.of);
        let rising = |pair: &[lianli_shared::tuning::PictureRow]| {
            pair[0].percent < pair[1].percent && pair[0].rpm <= pair[1].rpm + 20
        };
        assert!(picture.rows.windows(2).all(rising), "{:?}", picture.of);
        assert!(picture.rows.iter().all(|row| row.spectrum_db.len() == 4));
    }
}
