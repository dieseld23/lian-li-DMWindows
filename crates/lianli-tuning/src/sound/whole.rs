//! The Sound part. It is made of pieces of about a minute that each stand by
//! themselves, so that a room has to be quiet only for so long: something
//! speeds up evenly and slows down again while the app listens, between two
//! looks at the PC with everything at its slowest.

use super::gather::{gather, Try};
use super::*;
use crate::glide::{cut, turning, Cut, Glide};
use crate::limits::{
    APART_PERCENT, CARD_BUSY_PERCENT, CARD_WARM_C, GLIDE_FAN_WAY_S, GLIDE_TOP_S, GLIDE_WAY_S,
    HELD_CARD, HELD_FANS, HELD_LISTEN_SECONDS, HELD_PUMP, PIECE_REPEATS, PLAYED_LISTEN_SECONDS,
    RAMP_FROM_PERCENT, RAMP_LEAD_SECONDS, RAMP_LOUD_DB, RAMP_SECONDS, RAMP_TAIL_SECONDS,
    RAMP_TO_PERCENT, REFERENCE_LISTEN_SECONDS, SENSOR_LOSS_SECONDS, SOUND_ADD_SECONDS,
    SOUND_RESUME_SECONDS,
};
use crate::sound_map::amplified_pairs;
use crate::sweep::all_spin;
use lianli_shared::tuning::CoolingMode;

/// The recording starts this long before the glide, since the app takes a
/// moment to begin, and goes on after it, since fans and sound come late.
const LEAD_S: f64 = 3.0;
const TAIL_S: f64 = 5.0;
/// Where an app that does not say when it began is taken to have done so.
const APP_BEGINS_AFTER_S: f32 = 1.3;
/// Speeds tried in turn for a group whose fans stand still at its slowest.
const RAISE_TO: [u8; 3] = [18, 25, 35];
/// A fan that gained less than this over its slowest did not take part.
const TOOK_PART: f32 = 1.3;
/// And a pump, whose range is narrower, or a card's fans less than this.
const LINE_MOVED: f32 = 1.15;
/// A fan that reported less than this share of what it turned at in its group
/// did not get to its speed, or did not say so.
const REACHED: f32 = 0.7;
/// Neighbouring speeds this far apart in loudness are worth holding.
const JUMP_DB: f32 = 3.0;
const MOST_JUMPS_HELD: usize = 4;
/// No more pairs than this are listened to again.
const MOST_APART: usize = 3;
/// A report from before this may still be of what ran last.
const REPORTS_COUNT_FROM_S: f32 = 2.0;

/// What an enhanced part holds at steady speeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    /// The PC at its slowest, which the others are set against.
    Quiet,
    Everything,
    Group {
        group: usize,
    },
    Pump,
    Card,
    Fan {
        group: usize,
        fan: usize,
    },
}

/// One stretch of the part, complete by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Piece {
    Everything,
    Group {
        group: usize,
    },
    Pump,
    FansAndPump,
    Pair {
        first: usize,
        second: usize,
    },
    /// The nth pair that was found to amplify each other, one a little faster.
    Apart {
        index: usize,
    },
    Card,
    Fan {
        group: usize,
        fan: usize,
    },
    Ramp {
        group: usize,
    },
    /// The speeds of a mode, by their place in the list of them.
    Played {
        index: usize,
    },
    Held {
        what: Held,
    },
}

/// What a mode runs everything at, at one CPU temperature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playback {
    pub mode: CoolingMode,
    pub cpu_c: u8,
    pub fans: Vec<u8>,
    /// Percent of the pump's range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<u8>,
}

/// How loud a mode's speeds were.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayedTake {
    pub playback: Playback,
    pub level_db: f32,
    pub reference_db: f32,
    #[serde(default)]
    pub unsure: bool,
}

/// What the part starts from.
pub struct WholePlan {
    pub groups: Vec<GroupInfo>,
    pub available: Available,
    pub microphone: Option<MicrophoneSetup>,
    /// The slowest usable speeds a Fans and CPU part found.
    pub minimums: Option<Vec<u8>>,
    pub playbacks: Vec<Playback>,
    /// A part that was stopped, to go on from, or a finished one that has no
    /// close look yet.
    pub before: Option<SoundRecord>,
    /// Also hold steady speeds for a close look.
    pub enhanced: bool,
}

/// One part of the PC held at one speed after another.
#[derive(Debug, Clone)]
struct Holding {
    what: Held,
    percents: Vec<u8>,
    at: usize,
    since: f64,
    /// What was reported before the speed changed.
    before: Vec<Vec<u16>>,
    trace: RpmTrace,
    listening: Option<Listening>,
    takes: Vec<HeldTake>,
}

#[derive(Debug, Clone)]
struct Listening {
    request: ListenRequest,
    asked_at: f64,
    retries_left: u8,
}

/// The speeds that were reported during a glide, from its beginning.
#[derive(Debug, Clone, Default)]
struct Reports {
    fans: Vec<Vec<(f32, Vec<u16>)>>,
    pump: Vec<(f32, u16)>,
    card: Vec<(f32, u16)>,
}

#[derive(Debug, Clone)]
enum Step {
    /// Everything goes to its slowest.
    Resting {
        since: f64,
        traces: Vec<RpmTrace>,
    },
    Reference(Listening),
    Gliding {
        listening: Listening,
        begins_at: f64,
        glide: Glide,
        reports: Reports,
    },
    Playing {
        since: f64,
        traces: Vec<RpmTrace>,
        listening: Option<Listening>,
    },
    Ramping(Ramp),
    Holding(Holding),
}

#[derive(Debug, Clone)]
enum WholeStage {
    Asking,
    Working(Step),
    Cooldown(Cooldown),
    Done,
}

/// A piece that is over but for the look at the PC after it.
#[derive(Debug, Clone, Default)]
struct Pending {
    takes: Vec<Take>,
    /// Per take, its level on each way.
    heard: Vec<Vec<f32>>,
    played: Vec<PlayedTake>,
    /// The fan never told that it got to its speed.
    unheard: bool,
}

#[derive(Debug, Clone)]
pub struct WholeRun {
    run_id: u64,
    groups: Vec<GroupInfo>,
    available: Available,
    minimums: Vec<u8>,
    /// Minimums that no test has found are looked at first.
    unproven: bool,
    playbacks: Vec<Playback>,
    pieces: Vec<Piece>,
    piece: usize,
    repeats: u8,
    /// Glides of this piece that the app never answered.
    lost_glides: u8,
    pending: Option<Pending>,
    /// What this piece sounded like so far.
    tries: Vec<Try>,
    opening: Option<Take>,
    record: SoundRecord,
    rest_rpm: Vec<Vec<u16>>,
    rest_pump: Option<u16>,
    /// Which fan answered to each slot tried, per group.
    answered: Vec<Vec<usize>>,
    /// The pairs that amplify each other: the slower one, the faster one.
    apart: Vec<(usize, usize)>,
    stage: Option<WholeStage>,
    commanded: Speeds,
    card: Option<u8>,
    /// How warm the graphics card was, and when that was last read.
    card_read: Option<(f64, f32)>,
    vigil: Vigil,
    latest_rpm: Vec<Vec<u16>>,
    latest_pump_rpm: Option<u16>,
    latest_card_rpm: Option<u16>,
    begun_unix: u64,
    next_listen_id: u32,
    silent_listens: u8,
    aborted: Option<AbortReason>,
    final_status: Option<TuningStatus>,
}

fn mean(rpm: &[u16]) -> f32 {
    rpm.iter().map(|rpm| f32::from(*rpm)).sum::<f32>() / rpm.len().max(1) as f32
}

/// The most telling first, so that a part that is stopped early has them.
fn pieces(
    groups: &[GroupInfo],
    pump: bool,
    card: bool,
    playbacks: usize,
    enhanced: bool,
) -> Vec<Piece> {
    let count = groups.len();
    let mut pieces = vec![Piece::Everything];
    pieces.extend((0..count).map(|group| Piece::Group { group }));
    if pump {
        pieces.extend([Piece::Pump, Piece::FansAndPump]);
    }
    for first in 0..count {
        // Two groups together are everything there is.
        let seconds = (first + 1..count).filter(|_| count > 2);
        pieces.extend(seconds.map(|second| Piece::Pair { first, second }));
    }
    if count > 1 {
        let pairs = (count * (count - 1) / 2).min(MOST_APART);
        pieces.extend((0..pairs).map(|index| Piece::Apart { index }));
    }
    pieces.extend(card.then_some(Piece::Card));
    pieces.extend((0..playbacks).map(|index| Piece::Played { index }));
    pieces.extend((0..count).map(|group| Piece::Ramp { group }));
    for (group, info) in groups.iter().enumerate() {
        let fans = usize::from(info.fan_count).min(SLOTS);
        pieces.extend(
            (0..fans)
                .filter(|_| fans > 1)
                .map(|fan| Piece::Fan { group, fan }),
        );
    }
    if enhanced {
        let close: Vec<Held> = pieces
            .iter()
            .filter_map(|piece| match *piece {
                Piece::Everything => Some(Held::Everything),
                Piece::Group { group } => Some(Held::Group { group }),
                Piece::Pump => Some(Held::Pump),
                Piece::Card => Some(Held::Card),
                Piece::Fan { group, fan } => Some(Held::Fan { group, fan }),
                _ => None,
            })
            .collect();
        let all = std::iter::once(Held::Quiet).chain(close);
        pieces.extend(all.map(|what| Piece::Held { what }));
    }
    pieces
}

/// Whether each fan of the group followed a command of its own, or kept
/// silent about it.
fn tells_apart(group: &SoundGroup, answered: &[usize]) -> bool {
    let known = answered.len() + group.silent.len();
    !answered.is_empty() && known == usize::from(group.fan_count).min(SLOTS)
}

fn piece_seconds(piece: Piece) -> u32 {
    let around = LEAD_S as u32 + TAIL_S as u32 + u32::from(REFERENCE_LISTEN_SECONDS) + 3;
    let glide = |way: f32| (2.0 * way + GLIDE_TOP_S) as u32;
    match piece {
        Piece::Fan { .. } => around + glide(GLIDE_FAN_WAY_S),
        Piece::Ramp { .. } => 60,
        Piece::Played { .. } => 35,
        // Most groups do not amplify each other, and then it is left out.
        Piece::Apart { .. } => 0,
        Piece::Held { what } => {
            let (speeds, settling) = match what {
                Held::Quiet => (1, 0),
                Held::Everything | Held::Group { .. } => (HELD_FANS.len(), 12),
                Held::Pump => (HELD_PUMP.len(), 10),
                Held::Card => (HELD_CARD.len(), 10),
                Held::Fan { .. } => (1, 12),
            };
            let back = 15 + u32::from(REFERENCE_LISTEN_SECONDS);
            back + speeds as u32 * (settling + u32::from(HELD_LISTEN_SECONDS) + 1)
        }
        _ => around + glide(GLIDE_WAY_S),
    }
}

/// How long the part takes, less what a stopped one has done already.
pub fn whole_seconds(
    groups: &[GroupInfo],
    pump: bool,
    card: bool,
    playbacks: usize,
    enhanced: bool,
    done: &[Piece],
) -> u32 {
    let left = pieces(groups, pump, card, playbacks, enhanced)
        .into_iter()
        .filter(|piece| matches!(piece, Piece::Played { .. }) || !done.contains(piece));
    30 + left.map(piece_seconds).sum::<u32>()
}

impl SoundRecord {
    /// Whether a part that was stopped may still be gone on with.
    pub fn may_go_on(&self, now_unix: u64) -> bool {
        let from = self.added_unix.unwrap_or(self.created_unix);
        !self.done.is_empty() && now_unix.saturating_sub(from) < SOUND_RESUME_SECONDS
    }

    /// Whether a finished part still lacks a close look and may be given one.
    pub fn may_be_added_to(&self, now_unix: u64) -> bool {
        let recent = now_unix.saturating_sub(self.ended()) < SOUND_ADD_SECONDS;
        recent && self.held.is_empty() && !self.done.is_empty()
    }

    /// When the last of it was heard, as far as that is known.
    pub fn ended(&self) -> u64 {
        self.ended_unix.unwrap_or(self.created_unix)
    }
}

impl WholeRun {
    pub fn new(run_id: u64, created_unix: u64, plan: WholePlan) -> Result<Self, PreflightError> {
        let WholePlan {
            groups,
            available,
            microphone,
            minimums,
            playbacks,
            before,
            enhanced,
        } = plan;
        if groups.is_empty() {
            return Err(PreflightError::NoGroups);
        }
        if available.sources.is_empty() {
            return Err(PreflightError::NoTemperature);
        }
        if !available.sources.contains_key(&TempSensor::Cpu) {
            return Err(PreflightError::CpuTemperatureMissing);
        }
        let found = minimums.filter(|found| found.len() == groups.len());
        let unproven = found.is_none();
        let minimums: Vec<u8> = groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let least = group.firmware_min_percent.clamp(1, 100);
                found
                    .as_ref()
                    .map_or(least, |found| found[index].clamp(least, 100))
            })
            .collect();
        let playbacks: Vec<Playback> = playbacks
            .into_iter()
            .filter(|playback| playback.fans.len() == groups.len())
            .collect();
        let mut record = SoundRecord {
            created_unix,
            groups: groups
                .iter()
                .zip(&minimums)
                .map(|(group, least)| SoundGroup {
                    device_id: group.device_id.clone(),
                    fan_count: group.fan_count,
                    min_percent: *least,
                    separate: false,
                    silent: Vec::new(),
                })
                .collect(),
            microphone,
            ..SoundRecord::default()
        };
        let mut pieces = pieces(
            &groups,
            available.pump.is_some(),
            available.card.is_some(),
            playbacks.len(),
            enhanced,
        );
        let adding = |before: &SoundRecord| {
            enhanced && before.ended_unix.is_some() && before.may_be_added_to(created_unix)
        };
        let recent = |before: &SoundRecord| {
            let stopped = before.ended_unix.is_none() && before.may_go_on(created_unix);
            (stopped || adding(before)) && before.microphone == microphone
        };
        let same_fans = |before: &SoundRecord| {
            let fans = |record: &SoundRecord| -> Vec<(String, u8)> {
                let groups = record.groups.iter();
                groups
                    .map(|group| (group.device_id.clone(), group.fan_count))
                    .collect()
            };
            fans(before) == fans(&record)
                && (unproven
                    || before
                        .groups
                        .iter()
                        .zip(&minimums)
                        .all(|(group, least)| group.min_percent == *least))
        };
        let mut minimums = minimums.clone();
        if let Some(before) = before.filter(|before| recent(before) && same_fans(before)) {
            minimums = before
                .groups
                .iter()
                .map(|group| group.min_percent)
                .collect();
            // What a mode runs at may have changed since.
            let again = |piece: &Piece| matches!(piece, Piece::Played { .. });
            pieces.retain(|piece| again(piece) || !before.done.contains(piece));
            // It keeps its date, so that one part cannot be drawn out for days.
            let added_unix = if adding(&before) {
                Some(created_unix)
            } else {
                before.added_unix
            };
            record = SoundRecord {
                played: Vec::new(),
                card_skipped: false,
                added_unix,
                ended_unix: None,
                ..before
            };
            record.done.retain(|piece| !again(piece));
        }
        let mut answered: Vec<Vec<usize>> = vec![Vec::new(); groups.len()];
        for take in &record.takes {
            if let Part::Fan { group, fan, .. } = take.part {
                if let Some(known) = answered.get_mut(group).filter(|fans| !fans.contains(&fan)) {
                    known.push(fan);
                }
            }
        }
        let commanded = Speeds {
            fans: minimums.iter().map(|least| [*least; SLOTS]).collect(),
            pump: 0,
        };
        Ok(Self {
            run_id,
            minimums,
            unproven,
            playbacks,
            pieces,
            piece: 0,
            repeats: 0,
            lost_glides: 0,
            pending: None,
            tries: Vec::new(),
            opening: None,
            record,
            rest_rpm: Vec::new(),
            rest_pump: None,
            answered,
            apart: Vec::new(),
            stage: None,
            commanded,
            card: None,
            card_read: None,
            vigil: Vigil::default(),
            latest_rpm: vec![Vec::new(); groups.len()],
            latest_pump_rpm: None,
            latest_card_rpm: None,
            begun_unix: created_unix,
            next_listen_id: 1,
            silent_listens: 0,
            aborted: None,
            final_status: None,
            groups,
            available,
        })
    }

    pub fn tick(&mut self, obs: &Observation, client: &ClientInput) -> Output {
        if let Some(status) = &self.final_status {
            return Output {
                fans: FanCommand::Release,
                pump: PumpCommand::Leave,
                card: None,
                status: status.clone(),
                outcome: None,
            };
        }
        let now = obs.now_s;
        if self.stage.is_none() {
            self.begin(obs);
        }
        self.vigil.see(obs);
        for (latest, rpm) in self.latest_rpm.iter_mut().zip(&obs.rpm) {
            if let Some(rpm) = rpm {
                latest.clone_from(rpm);
            }
        }
        self.latest_pump_rpm = obs.pump_rpm.or(self.latest_pump_rpm);
        self.latest_card_rpm = obs.card_rpm.or(self.latest_card_rpm);
        if let Some(celsius) = reading(obs, TempSensor::Gpu) {
            self.card_read = Some((obs.now_s, celsius));
        }
        let mut outcome = None;
        if !matches!(self.stage, Some(WholeStage::Cooldown(_))) {
            if let Some(reason) = self.abort_reason(obs, client) {
                outcome = self.abort(reason, now);
            }
        }
        if outcome.is_none() {
            outcome = self.advance(obs, client);
        }
        let (fans, pump) = self.command();
        let card = self
            .card
            .filter(|_| matches!(self.stage, Some(WholeStage::Working(_))));
        let status = self.status(obs);
        if outcome.is_some() {
            self.final_status = Some(status.clone());
        }
        Output {
            fans,
            pump,
            card,
            status,
            outcome,
        }
    }

    fn begin(&mut self, obs: &Observation) {
        let sensors = self.available.sources.keys().copied();
        self.vigil = Vigil::new(sensors, self.groups.len(), obs.now_s);
        let over = |usage: Option<f32>, most: f32| usage.is_some_and(|usage| usage > most);
        let busy = over(obs.cpu_usage, IDLE_BUSY_CPU_PERCENT)
            || over(obs.gpu_usage, IDLE_BUSY_GPU_PERCENT);
        self.stage = Some(if busy {
            WholeStage::Asking
        } else {
            self.rest(obs.now_s)
        });
    }

    fn abort_reason(&self, obs: &Observation, client: &ClientInput) -> Option<AbortReason> {
        let watched = self
            .vigil
            .reason(obs, client, RUN_TIMEOUT_SECONDS, soft_limit);
        if watched.is_some() {
            return watched;
        }
        if obs.card_stuck {
            return Some(AbortReason::CardStuck);
        }
        if obs.extras.iter().any(|extra| extra.celsius > extra.ceiling) {
            return Some(AbortReason::BoardLimit);
        }
        (self.silent_listens >= SILENT_LISTENS).then_some(AbortReason::MicrophoneLost)
    }

    fn abort(&mut self, reason: AbortReason, now: f64) -> Option<Outcome> {
        self.aborted = Some(reason);
        self.card = None;
        // Only a PC that got too warm needs its fans held at full.
        let warm = matches!(
            reason,
            AbortReason::HardLimit(_) | AbortReason::BoardLimit | AbortReason::SensorLost(_)
        );
        if warm {
            self.stage = Some(WholeStage::Cooldown(Cooldown::new(now)));
            return None;
        }
        self.stage = Some(WholeStage::Done);
        Some(self.given_up(reason))
    }

    /// The pieces that were finished are worth keeping.
    fn given_up(&self, reason: AbortReason) -> Outcome {
        if self.record.done.is_empty() || reason == AbortReason::NotHeard {
            Outcome::Aborted(reason)
        } else {
            Outcome::Unfinished(Box::new(self.record.clone()), reason)
        }
    }

    fn slowest(&self) -> Speeds {
        Speeds {
            fans: self.minimums.iter().map(|least| [*least; SLOTS]).collect(),
            pump: 0,
        }
    }

    fn rest(&mut self, now: f64) -> WholeStage {
        self.commanded = self.slowest();
        self.card = None;
        WholeStage::Working(Step::Resting {
            since: now,
            traces: vec![RpmTrace::default(); self.groups.len()],
        })
    }

    fn listen(&mut self, seconds: u8, moments: bool, now: f64) -> Listening {
        let step_id = self.next_listen_id;
        self.next_listen_id += 1;
        Listening {
            request: ListenRequest {
                step_id,
                device_id: String::new(),
                pwm_percent: 0,
                seconds: Some(seconds),
                series: false,
                moments,
                close: None,
            },
            asked_at: now,
            retries_left: LISTEN_RETRIES,
        }
    }

    fn look(&mut self, now: f64) -> WholeStage {
        self.commanded = self.slowest();
        self.card = None;
        let listening = self.listen(REFERENCE_LISTEN_SECONDS, false, now);
        WholeStage::Working(Step::Reference(listening))
    }

    fn current(&self) -> Option<Piece> {
        self.pieces.get(self.piece).copied()
    }

    /// The groups a piece speeds up.
    fn moving(&self, piece: Piece) -> Vec<usize> {
        match piece {
            Piece::Everything | Piece::FansAndPump => (0..self.groups.len()).collect(),
            Piece::Group { group } | Piece::Fan { group, .. } | Piece::Ramp { group } => {
                vec![group]
            }
            Piece::Pair { first, second } => vec![first, second],
            Piece::Apart { index } => self
                .apart
                .get(index)
                .map_or_else(Vec::new, |(slower, faster)| vec![*slower, *faster]),
            Piece::Pump | Piece::Card | Piece::Played { .. } | Piece::Held { .. } => Vec::new(),
        }
    }

    fn glide(&self, piece: Piece) -> Glide {
        let slowest = self
            .moving(piece)
            .into_iter()
            .map(|group| self.minimums[group])
            .min();
        let card = self.available.card.as_ref().map(|card| card.min_percent);
        Glide {
            low: match piece {
                Piece::Card => card.unwrap_or(100),
                _ => slowest.unwrap_or(0),
            },
            high: 100,
            way_s: if matches!(piece, Piece::Fan { .. }) {
                GLIDE_FAN_WAY_S
            } else {
                GLIDE_WAY_S
            },
            top_s: GLIDE_TOP_S,
        }
    }

    /// Sets everything to where the piece has it at `percent` of its glide.
    fn command_glide(&mut self, piece: Piece, glide: &Glide, percent: f32) {
        let mut speeds = self.slowest();
        let whole = percent.round() as u8;
        for group in self.moving(piece) {
            let speed = whole.max(self.minimums[group]);
            match piece {
                Piece::Fan { fan, .. } => speeds.fans[group][fan] = speed,
                Piece::Apart { index }
                    if self.apart.get(index).is_some_and(|pair| pair.1 == group) =>
                {
                    speeds.fans[group] = [(speed + APART_PERCENT).min(100); SLOTS];
                }
                _ => speeds.fans[group] = [speed; SLOTS],
            }
        }
        let along = (percent - f32::from(glide.low)) / f32::from(glide.high - glide.low).max(1.0);
        if matches!(piece, Piece::Pump | Piece::FansAndPump) {
            speeds.pump = (100.0 * along).round() as u8;
        }
        self.card = (piece == Piece::Card).then_some(whole);
        self.commanded = speeds;
    }

    fn start_glide(&mut self, piece: Piece, now: f64) -> WholeStage {
        let glide = self.glide(piece);
        let seconds = (LEAD_S + f64::from(glide.seconds()) + TAIL_S).ceil() as u8;
        let listening = self.listen(seconds, true, now);
        WholeStage::Working(Step::Gliding {
            listening,
            begins_at: now + LEAD_S,
            glide,
            reports: Reports {
                fans: vec![Vec::new(); self.groups.len()],
                ..Reports::default()
            },
        })
    }

    /// Begins on the piece that is next, or ends the part.
    fn start_piece(&mut self, now: f64) -> Option<Outcome> {
        let Some(piece) = self.current() else {
            for (group, answered) in self.record.groups.iter_mut().zip(&self.answered) {
                group.separate |= tells_apart(group, answered);
            }
            self.record.ended_unix = Some(self.begun_unix + self.since_start(now) as u64);
            self.stage = Some(WholeStage::Done);
            return Some(Outcome::Sounded(Box::new(self.record.clone())));
        };
        if let Piece::Apart { index } = piece {
            self.apart = amplified_pairs(&self.record);
            if index >= self.apart.len() {
                self.finish_piece(piece);
                return self.start_piece(now);
            }
        }
        self.stage = Some(match piece {
            Piece::Ramp { group }
                if self.ramp_from(group) + RAMP_FROM_PERCENT > RAMP_TO_PERCENT =>
            {
                self.finish_piece(piece);
                return self.start_piece(now);
            }
            Piece::Ramp { group } => self.rest_before_ramp(group, 0, None, now),
            Piece::Played { index } => {
                let playback = &self.playbacks[index];
                self.commanded = Speeds {
                    fans: playback
                        .fans
                        .iter()
                        .zip(&self.minimums)
                        .map(|(percent, least)| [(*percent).clamp(*least, 100); SLOTS])
                        .collect(),
                    pump: playback.pump.unwrap_or(0).min(100),
                };
                WholeStage::Working(Step::Playing {
                    since: now,
                    traces: vec![RpmTrace::default(); self.groups.len()],
                    listening: None,
                })
            }
            Piece::Held { what } => {
                let percents = self.held_percents(what);
                if percents.is_empty() {
                    self.finish_piece(piece);
                    return self.start_piece(now);
                }
                self.hold(what, percents, 0, Vec::new(), now)
            }
            _ => self.start_glide(piece, now),
        });
        None
    }

    fn held_percents(&self, what: Held) -> Vec<u8> {
        let above = |least: u8, speeds: &[u8]| -> Vec<u8> {
            let faster = speeds.iter().copied();
            faster.filter(|percent| *percent > least).collect()
        };
        match what {
            Held::Quiet => vec![0],
            Held::Everything => above(self.minimums.iter().copied().min().unwrap_or(0), &HELD_FANS),
            Held::Group { group } => {
                let mut speeds = above(self.minimums[group], &HELD_FANS);
                speeds.extend(self.jumps(group));
                speeds.sort_unstable();
                speeds.dedup();
                speeds
            }
            Held::Pump => HELD_PUMP.to_vec(),
            Held::Card => {
                let card = self.available.card.as_ref();
                let least = card.map_or(100, |card| card.min_percent);
                above(least.saturating_sub(1), &HELD_CARD)
            }
            // Only fans that were found to follow their own command.
            Held::Fan { group, .. } => {
                let separate = tells_apart(&self.record.groups[group], &self.answered[group]);
                above(self.minimums[group], if separate { &[100] } else { &[] })
            }
        }
    }

    /// The speeds of a group on either side of a jump in loudness, and those
    /// the glide left unsure: where a steady listen says most.
    fn jumps(&self, group: usize) -> Vec<u8> {
        let mut heard: Vec<(u8, f32, bool)> = self
            .record
            .takes
            .iter()
            .filter_map(|take| match take.part {
                Part::Group { group: of, percent } if of == group => {
                    Some((percent, take.added_db(), take.unsure || take.missed))
                }
                _ => None,
            })
            .collect();
        heard.sort_by_key(|(percent, ..)| *percent);
        let mut worth: Vec<(f32, u8)> = Vec::new();
        for pair in heard.windows(2) {
            let jump = (pair[1].1 - pair[0].1).abs();
            if jump >= JUMP_DB {
                worth.extend(pair.iter().map(|(percent, ..)| (jump, *percent)));
            }
        }
        let unsure = heard.iter().filter(|(_, _, unsure)| *unsure);
        worth.extend(unsure.map(|(percent, ..)| (0.0, *percent)));
        worth.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut speeds = Vec::new();
        for (_, percent) in worth {
            if !HELD_FANS.contains(&percent) && !speeds.contains(&percent) {
                speeds.push(percent);
            }
        }
        speeds.truncate(MOST_JUMPS_HELD);
        speeds
    }

    /// Twenty steady seconds say more than a moment on the way past. A noise
    /// from outside only ever adds, so of two sure levels the lower one stays.
    fn settle_by_close_look(&mut self, held: &[HeldTake]) {
        for look in held.iter().filter(|look| look.reached && !look.unsure) {
            let Part::Group { group, .. } = look.part else {
                continue;
            };
            let mut takes = self.record.takes.iter_mut();
            let Some(take) = takes.find(|take| take.part == look.part) else {
                continue;
            };
            let added = look.level_db - look.reference_db;
            let doubtful = take.unsure || take.missed;
            if doubtful || added < take.level_db - take.reference_db {
                take.level_db = take.reference_db + added.max(0.0);
                take.unsure = false;
                take.missed = false;
                take.rpm[group].clone_from(&look.rpm[group]);
            }
        }
    }

    fn hold(
        &mut self,
        what: Held,
        percents: Vec<u8>,
        at: usize,
        takes: Vec<HeldTake>,
        now: f64,
    ) -> WholeStage {
        let percent = percents[at];
        let mut speeds = self.slowest();
        let every = |least: u8| [percent.max(least); SLOTS];
        match what {
            Held::Quiet => {}
            Held::Everything => {
                speeds.fans = self.minimums.iter().map(|least| every(*least)).collect();
            }
            Held::Group { group } => speeds.fans[group] = every(self.minimums[group]),
            Held::Fan { group, fan } => {
                speeds.fans[group][fan] = percent.max(self.minimums[group]);
            }
            Held::Pump => speeds.pump = percent,
            Held::Card => {}
        }
        self.card = (what == Held::Card).then_some(percent);
        self.commanded = speeds;
        WholeStage::Working(Step::Holding(Holding {
            before: self.reported(what),
            what,
            percents,
            at,
            since: now,
            trace: RpmTrace::default(),
            listening: None,
            takes,
        }))
    }

    /// The speeds that tell whether what is held has got there, by what
    /// reports them.
    fn reported(&self, what: Held) -> Vec<Vec<u16>> {
        match what {
            Held::Quiet => Vec::new(),
            Held::Everything => self.latest_rpm.clone(),
            Held::Group { group } | Held::Fan { group, .. } => vec![self.latest_rpm[group].clone()],
            Held::Pump => vec![self.latest_pump_rpm.into_iter().collect()],
            Held::Card => vec![self.latest_card_rpm.into_iter().collect()],
        }
    }

    fn advance_holding(&mut self, mut holding: Holding, obs: &Observation, client: &ClientInput) {
        let now = obs.now_s;
        if holding.what == Held::Card && !self.card_is_calm(obs) {
            self.record.card_skipped = true;
            self.leave_piece();
            self.stage = Some(self.rest(now));
            return;
        }
        let reported = self.reported(holding.what);
        // A radio falls silent for a while now and then, and an old report
        // that stays the same is no steady speed.
        let mut both = reported.iter().zip(&holding.before);
        let fresh = both.all(|(now, before)| now != before);
        let percent = holding.percents[holding.at];
        let Some(mut listening) = holding.listening.take() else {
            let waited = now - holding.since;
            if fresh {
                holding.trace.push(reported.concat(), now);
            }
            let there = holding.what == Held::Quiet
                || (waited >= SOUND_SETTLE_MIN_SECONDS && holding.trace.steady(now));
            if there || waited >= SOUND_SETTLE_MAX_SECONDS {
                let mut listening = self.listen(HELD_LISTEN_SECONDS, false, now);
                let (test, place) = (self.begun_unix, self.piece);
                let what = self.label(holding.what);
                listening.request.close = Some(format!("{test}/{place:02}-{what}-{percent}"));
                holding.listening = Some(listening);
            }
            self.stage = Some(WholeStage::Working(Step::Holding(holding)));
            return;
        };
        let Some(report) = self.answer(&mut listening, client, now) else {
            holding.listening = Some(listening);
            self.stage = Some(WholeStage::Working(Step::Holding(holding)));
            return;
        };
        let unsure = report.spread_db > NOISY_SPREAD_DB;
        if unsure && listening.retries_left > 0 {
            listening.retries_left -= 1;
            self.ask_again(&mut listening, now);
            holding.listening = Some(listening);
            self.stage = Some(WholeStage::Working(Step::Holding(holding)));
            return;
        }
        if let Some((part, turning)) = self.held_part(holding.what, percent) {
            let opening = self.opening.as_ref();
            holding.takes.push(HeldTake {
                part,
                rpm: self.latest_rpm.clone(),
                pump_rpm: if holding.what == Held::Card {
                    self.latest_card_rpm
                } else {
                    self.latest_pump_rpm
                },
                level_db: report.level_db,
                reference_db: opening.map_or(report.level_db, |look| look.level_db),
                close_db: report.close_db.clone(),
                tones: report.tones.clone(),
                unsure,
                reached: fresh && turning,
                recording: listening.request.close.clone(),
            });
        }
        let next = holding.at + 1;
        if next < holding.percents.len() {
            self.stage = Some(self.hold(holding.what, holding.percents, next, holding.takes, now));
            return;
        }
        self.settle_by_close_look(&holding.takes);
        self.record.held.extend(holding.takes);
        self.finish_piece(Piece::Held { what: holding.what });
        self.stage = Some(self.rest(now));
    }

    /// What was held, and whether everything that should have sped up did.
    /// `None` for a fan that cannot be told from the others.
    fn held_part(&self, what: Held, percent: u8) -> Option<(Part, bool)> {
        let gained = |group: usize, fan: usize| {
            let rest = self.rest_rpm.get(group).and_then(|rest| rest.get(fan));
            let rest = f32::from(rest.copied().unwrap_or(0)).max(1.0);
            f32::from(self.latest_rpm[group][fan]) >= TOOK_PART * rest
        };
        // A speed close to the slowest says little about who took part.
        let all = |group: usize| {
            u16::from(percent) < 2 * u16::from(self.minimums[group])
                || (0..self.latest_rpm[group].len()).all(|fan| gained(group, fan))
        };
        Some(match what {
            Held::Quiet => (Part::Reference, true),
            Held::Everything => (
                Part::Everything { percent },
                (0..self.groups.len()).all(all),
            ),
            Held::Group { group } => (Part::Group { group, percent }, all(group)),
            Held::Pump => (Part::Pump { percent }, true),
            Held::Card => (Part::Card { percent }, true),
            Held::Fan { group, .. } => {
                let fans = 0..self.latest_rpm[group].len();
                let faster: Vec<usize> = fans.filter(|fan| gained(group, *fan)).collect();
                let [fan] = faster[..] else { return None };
                (
                    Part::Fan {
                        group,
                        fan,
                        percent,
                    },
                    true,
                )
            }
        })
    }

    /// Names a recording. Groups of one kind are called the same, so they go
    /// by their place.
    fn label(&self, what: Held) -> String {
        let of = |group: usize| format!("group-{}", group + 1);
        match what {
            Held::Quiet => "quiet".into(),
            Held::Everything => "everything".into(),
            Held::Group { group } => of(group),
            Held::Pump => "pump".into(),
            Held::Card => "graphics-card".into(),
            Held::Fan { group, fan } => format!("{}-slot-{}", of(group), fan + 1),
        }
    }

    fn finish_piece(&mut self, piece: Piece) {
        self.record.done.push(piece);
        self.leave_piece();
    }

    fn leave_piece(&mut self) {
        self.piece += 1;
        self.repeats = 0;
        self.lost_glides = 0;
        self.tries.clear();
    }

    fn advance(&mut self, obs: &Observation, client: &ClientInput) -> Option<Outcome> {
        let now = obs.now_s;
        match self.stage.take()? {
            WholeStage::Asking => {
                self.stage = Some(if client.action.is_some() {
                    self.rest(now)
                } else {
                    WholeStage::Asking
                });
                None
            }
            WholeStage::Cooldown(mut cooldown) => {
                if cooldown.is_over(&self.vigil.temperatures, obs) {
                    self.stage = Some(WholeStage::Done);
                    return self.aborted.map(|reason| self.given_up(reason));
                }
                self.stage = Some(WholeStage::Cooldown(cooldown));
                None
            }
            WholeStage::Done => {
                self.stage = Some(WholeStage::Done);
                self.aborted.map(|reason| self.given_up(reason))
            }
            WholeStage::Working(Step::Resting { since, traces }) => {
                self.advance_rest(since, traces, now);
                None
            }
            WholeStage::Working(Step::Reference(listening)) => {
                self.advance_reference(listening, client, now)
            }
            WholeStage::Working(Step::Gliding {
                listening,
                begins_at,
                glide,
                reports,
            }) => {
                self.advance_glide(listening, begins_at, glide, reports, obs, client);
                None
            }
            WholeStage::Working(Step::Playing {
                since,
                traces,
                listening,
            }) => {
                self.advance_playing(since, traces, listening, client, now);
                None
            }
            WholeStage::Working(Step::Ramping(ramp)) => {
                self.advance_ramp(ramp, client, now);
                None
            }
            WholeStage::Working(Step::Holding(holding)) => {
                self.advance_holding(holding, obs, client);
                None
            }
        }
    }

    fn follow(&self, traces: &mut [RpmTrace], now: f64) -> bool {
        for (trace, rpm) in traces.iter_mut().zip(&self.latest_rpm) {
            trace.push(rpm.clone(), now);
        }
        traces.iter().all(|trace| trace.steady(now))
    }

    fn at_rest(&self) -> bool {
        !self.rest_rpm.is_empty()
            && self
                .latest_rpm
                .iter()
                .zip(&self.rest_rpm)
                .all(|(rpm, rest)| {
                    rpm.len() == rest.len()
                        && rpm
                            .iter()
                            .zip(rest)
                            .all(|(rpm, rest)| f32::from(*rpm) <= f32::from(*rest) * AT_REST)
                })
    }

    fn advance_rest(&mut self, since: f64, mut traces: Vec<RpmTrace>, now: f64) {
        let waited = now - since;
        let steady = self.follow(&mut traces, now) || self.at_rest();
        let ready = waited >= SOUND_SETTLE_MIN_SECONDS && steady;
        if !ready && waited < SOUND_SETTLE_MAX_SECONDS {
            self.stage = Some(WholeStage::Working(Step::Resting { since, traces }));
            return;
        }
        if self.unproven && self.raise_stalled() {
            self.stage = Some(self.rest(now));
            return;
        }
        self.unproven = false;
        self.stage = Some(self.look(now));
    }

    /// Whether a group whose fans stand still at its slowest was given a
    /// faster one to try.
    fn raise_stalled(&mut self) -> bool {
        let mut raised = false;
        for (group, rpm) in self.latest_rpm.iter().enumerate() {
            let least = self.minimums[group];
            let next = RAISE_TO.into_iter().find(|percent| *percent > least);
            if let Some(next) = next.filter(|_| !all_spin(rpm)) {
                self.minimums[group] = next;
                self.record.groups[group].min_percent = next;
                raised = true;
            }
        }
        raised
    }

    /// The answer to a listen, or whether it has to be asked for again.
    fn answer<'a>(
        &mut self,
        listening: &mut Listening,
        client: &'a ClientInput,
        now: f64,
    ) -> Option<&'a LoudnessReport> {
        let report = client
            .loudness
            .as_ref()
            .filter(|report| report.step_id == listening.request.step_id);
        if report.is_some() {
            self.silent_listens = 0;
            return report;
        }
        let length = f64::from(listening.request.seconds.unwrap_or(0));
        if now - listening.asked_at > length + LISTEN_TIMEOUT_SECONDS {
            self.silent_listens += 1;
            self.ask_again(listening, now);
        }
        None
    }

    fn ask_again(&mut self, listening: &mut Listening, now: f64) {
        listening.request.step_id = self.next_listen_id;
        self.next_listen_id += 1;
        listening.asked_at = now;
    }

    fn since_start(&self, now: f64) -> f32 {
        (now - self.vigil.started) as f32
    }

    fn advance_reference(
        &mut self,
        mut listening: Listening,
        client: &ClientInput,
        now: f64,
    ) -> Option<Outcome> {
        let Some(report) = self.answer(&mut listening, client, now) else {
            self.stage = Some(WholeStage::Working(Step::Reference(listening)));
            return None;
        };
        let unsure = report.spread_db > NOISY_SPREAD_DB;
        if unsure && listening.retries_left > 0 {
            listening.retries_left -= 1;
            self.ask_again(&mut listening, now);
            self.stage = Some(WholeStage::Working(Step::Reference(listening)));
            return None;
        }
        let look = Take {
            part: Part::Reference,
            at_s: self.since_start(now),
            rpm: self.latest_rpm.clone(),
            pump_rpm: self
                .latest_pump_rpm
                .filter(|_| self.available.pump.is_some()),
            level_db: report.level_db,
            reference_db: report.level_db,
            bands_db: report.bands_db.clone(),
            tones: report.tones.clone(),
            spectrum_db: Vec::new(),
            unsure,
            missed: false,
        };
        if self.rest_rpm.is_empty() {
            self.rest_rpm.clone_from(&look.rpm);
            self.rest_pump = look.pump_rpm;
        }
        if self.pending.as_ref().is_some_and(|pending| pending.unheard)
            && self.repeats < PIECE_REPEATS
        {
            self.pending = None;
            self.opening = Some(look.clone());
            self.record.references.push(look);
            self.repeats += 1;
            return self.start_piece(now);
        }
        self.record.references.push(look.clone());
        let opening = self.opening.replace(look.clone());
        let (Some(pending), Some(opening), Some(piece)) =
            (self.pending.take(), opening, self.current())
        else {
            return self.start_piece(now);
        };
        let steady = |look: &Take| (!look.unsure).then_some(look.level_db);
        self.tries.push(Try {
            takes: pending.takes,
            heard: pending.heard,
            played: pending.played,
            quiet_db: [steady(&opening), steady(&look)],
        });
        let gathered = gather(&self.tries);
        if !gathered.settled && self.repeats < PIECE_REPEATS {
            self.repeats += 1;
            return self.start_piece(now);
        }
        self.record.takes.extend(gathered.takes);
        self.record.played.extend(gathered.played);
        self.finish_piece(piece);
        if piece == Piece::Everything && !self.hears_fans() {
            self.aborted = Some(AbortReason::NotHeard);
            self.stage = Some(WholeStage::Done);
            return Some(Outcome::Aborted(AbortReason::NotHeard));
        }
        self.start_piece(now)
    }

    fn hears_fans(&self) -> bool {
        let mut full = self
            .record
            .takes
            .iter()
            .filter(|take| matches!(take.part, Part::Everything { percent } if percent == 100));
        full.any(|take| mic_usable(take.level_db, take.reference_db))
    }

    fn card_is_calm(&self, obs: &Observation) -> bool {
        self.card_read.is_some_and(|(at, celsius)| {
            obs.now_s - at < SENSOR_LOSS_SECONDS && celsius < CARD_WARM_C
        }) && obs.gpu_usage.is_some_and(|usage| usage < CARD_BUSY_PERCENT)
    }

    fn advance_glide(
        &mut self,
        mut listening: Listening,
        begins_at: f64,
        glide: Glide,
        mut reports: Reports,
        obs: &Observation,
        client: &ClientInput,
    ) {
        let now = obs.now_s;
        let Some(piece) = self.current() else {
            self.stage = Some(self.rest(now));
            return;
        };
        if piece == Piece::Card && !self.card_is_calm(obs) {
            // Its fans are wanted for cooling, so it gets them back at once.
            // The piece is left for another time.
            self.record.card_skipped = true;
            self.leave_piece();
            self.stage = Some(self.rest(now));
            return;
        }
        let at_s = (now - begins_at) as f32;
        for (reports, rpm) in reports.fans.iter_mut().zip(&obs.rpm) {
            if let Some(rpm) = rpm {
                if reports.last().is_none_or(|(_, last)| last != rpm) {
                    reports.push((at_s, rpm.clone()));
                }
            }
        }
        let different =
            |reports: &[(f32, u16)], rpm: u16| reports.last().is_none_or(|(_, last)| *last != rpm);
        if let Some(rpm) = obs.pump_rpm.filter(|rpm| different(&reports.pump, *rpm)) {
            reports.pump.push((at_s, rpm));
        }
        if let Some(rpm) = obs.card_rpm.filter(|rpm| different(&reports.card, *rpm)) {
            reports.card.push((at_s, rpm));
        }
        let asked = listening.request.step_id;
        let report = self.answer(&mut listening, client, now).cloned();
        if let Some(report) = report {
            let ago = report
                .began_ago_s
                .map_or(listening.asked_at as f32 + APP_BEGINS_AFTER_S, |ago| {
                    now as f32 - ago
                });
            let cut = cut(&glide, begins_at as f32 - ago, &report.moments);
            let pending = self.pending_glide(piece, &glide, cut, &reports, begins_at);
            self.pending = Some(pending);
            self.stage = Some(self.look(now));
            return;
        }
        if listening.request.step_id != asked {
            // No answer came: the glide is over, and has to be heard again.
            // Short listens may still be answered, so they do not count.
            self.lost_glides += 1;
            if self.lost_glides > PIECE_REPEATS {
                self.silent_listens = SILENT_LISTENS;
            }
            self.stage = Some(self.rest(now));
            return;
        }
        self.command_glide(piece, &glide, glide.percent_at(at_s));
        self.stage = Some(WholeStage::Working(Step::Gliding {
            listening,
            begins_at,
            glide,
            reports,
        }));
    }

    fn pending_glide(
        &mut self,
        piece: Piece,
        glide: &Glide,
        cut: Cut,
        reports: &Reports,
        begins_at: f64,
    ) -> Pending {
        let moving = self.moving(piece);
        // One line per fan: what it turned at, at each step.
        let turned: Vec<Vec<Vec<f32>>> = (0..self.groups.len())
            .map(|group| {
                let rest = self.rest_rpm.get(group).cloned().unwrap_or_default();
                rest.iter()
                    .enumerate()
                    .map(|(fan, rest)| {
                        let theirs: Vec<(f32, f32)> = reports.fans[group]
                            .iter()
                            .filter(|(at, _)| *at >= REPORTS_COUNT_FROM_S)
                            .filter_map(|(at, rpm)| Some((*at, f32::from(*rpm.get(fan)?))))
                            .collect();
                        turning(glide, &theirs, f32::from(*rest))
                    })
                    .collect()
            })
            .collect();
        let gained = |group: usize, fan: usize| {
            let top = turned[group][fan].last().copied().unwrap_or(0.0);
            let rest = f32::from(self.rest_rpm[group][fan]);
            top >= TOOK_PART * rest.max(1.0)
        };
        let line_moved = |reports: &[(f32, u16)]| {
            let speeds = reports.iter().map(|(_, rpm)| f32::from(*rpm));
            let slowest = speeds.clone().fold(f32::INFINITY, f32::min);
            speeds.fold(0.0, f32::max) >= LINE_MOVED * slowest.max(1.0)
        };
        let line_still = match piece {
            Piece::Card => !line_moved(&reports.card),
            Piece::Pump | Piece::FansAndPump => !line_moved(&reports.pump),
            _ => false,
        };
        let still = line_still
            || moving.iter().any(|group| {
                let fans = turned[*group].len();
                self.minimums[*group] < 70 && !(0..fans).any(|fan| gained(*group, fan))
            });
        let mut answering = None;
        let mut unheard = false;
        if let Piece::Fan { group, fan: slot } = piece {
            let faster: Vec<usize> = (0..turned[group].len())
                .filter(|fan| gained(group, *fan))
                .collect();
            // Its group told of no change at all while it should have sped
            // up: the radio was silent, not the fan.
            let top_s = glide.way_s;
            let told = |(at, _): &&(f32, Vec<u16>)| (top_s * 0.5..).contains(at);
            let silent = faster.is_empty() && !reports.fans[group].iter().any(|r| told(&r));
            if silent {
                let silent = &mut self.record.groups[group].silent;
                if self.repeats == PIECE_REPEATS && !silent.contains(&slot) {
                    silent.push(slot);
                }
                return Pending {
                    unheard: true,
                    ..Pending::default()
                };
            }
            if let [only] = faster[..] {
                let top = turned[group][only].last().copied().unwrap_or(0.0);
                unheard = self
                    .rpm_in_its_group(group, only)
                    .is_some_and(|usual| top < REACHED * usual);
            }
            match faster[..] {
                [only] if !self.answered[group].contains(&only) => {
                    self.answered[group].push(only);
                    answering = Some(only);
                }
                // Heard again after a noise.
                [only] if self.answered[group].last() == Some(&only) => answering = Some(only),
                _ => {
                    self.runs_together(group);
                    return Pending::default();
                }
            }
        }
        let line = |reports: &[(f32, u16)], rest: Option<u16>| -> Vec<f32> {
            let theirs: Vec<(f32, f32)> = reports
                .iter()
                .map(|(at, rpm)| (*at, f32::from(*rpm)))
                .collect();
            turning(glide, &theirs, rest.map_or(0.0, f32::from))
        };
        let pump_line = line(&reports.pump, self.rest_pump);
        // It runs at its slowest before the glide begins.
        let mut early = reports.card.iter().rev();
        let card_rest = early
            .find(|(at, rpm)| *at <= 1.0 && *rpm > 0)
            .map(|(_, rpm)| *rpm);
        let card_line = line(&reports.card, card_rest);
        let all_steps = glide.steps();
        let along_pump = |percent: u8| {
            let share = f32::from(percent - glide.low) / f32::from(glide.high - glide.low).max(1.0);
            (100.0 * share).round() as u8
        };
        let (mut takes, mut heard) = (Vec::new(), Vec::new());
        for step in cut.steps {
            let Some(index) = all_steps
                .iter()
                .position(|percent| *percent == step.percent)
            else {
                continue;
            };
            let percent = step.percent;
            let part = match piece {
                Piece::Everything => Part::Everything { percent },
                Piece::Group { group } => Part::Group { group, percent },
                Piece::Pump => Part::Pump {
                    percent: along_pump(percent),
                },
                Piece::FansAndPump => Part::FansAndPump { percent },
                Piece::Pair { first, second } => Part::Pair {
                    first,
                    second,
                    percent,
                },
                Piece::Apart { index } => {
                    let (slower, faster) = self.apart[index];
                    Part::Apart {
                        slower,
                        faster,
                        percent,
                    }
                }
                Piece::Card => Part::Card { percent },
                Piece::Fan { group, fan } => Part::Fan {
                    group,
                    fan: answering.unwrap_or(fan),
                    percent,
                },
                Piece::Ramp { .. } | Piece::Played { .. } | Piece::Held { .. } => continue,
            };
            // At its slowest it is what everything else is set against.
            if percent == glide.low && piece != Piece::Card {
                continue;
            }
            let up_s = glide.way_s * f32::from(percent - glide.low)
                / f32::from(glide.high - glide.low).max(1.0);
            heard.push(step.ways_db);
            takes.push(Take {
                part,
                at_s: self.since_start(begins_at) + up_s,
                rpm: turned
                    .iter()
                    .enumerate()
                    .map(|(group, fans)| {
                        fans.iter()
                            .enumerate()
                            .map(|(fan, line)| {
                                if moving.contains(&group) {
                                    line[index].round() as u16
                                } else {
                                    self.rest_rpm[group][fan]
                                }
                            })
                            .collect()
                    })
                    .collect(),
                pump_rpm: match piece {
                    Piece::Card => Some(card_line[index].round() as u16),
                    Piece::Pump | Piece::FansAndPump => Some(pump_line[index].round() as u16),
                    _ => self.rest_pump,
                },
                level_db: step.level_db,
                reference_db: step.level_db,
                bands_db: Vec::new(),
                tones: step.tones,
                spectrum_db: step.spectrum_db,
                unsure: false,
                missed: still || unheard,
            });
        }
        Pending {
            takes,
            heard,
            played: Vec::new(),
            unheard,
        }
    }

    /// What a fan turned at with its whole group at full speed.
    fn rpm_in_its_group(&self, group: usize, fan: usize) -> Option<f32> {
        let full = Part::Group {
            group,
            percent: 100,
        };
        let mut takes = self.record.takes.iter();
        let take = takes.find(|take| take.part == full && !take.missed)?;
        take.rpm.get(group)?.get(fan).map(|rpm| f32::from(*rpm))
    }

    /// The fans of a group follow one command, so none is tried by itself.
    fn runs_together(&mut self, group: usize) {
        let of_it = |part: &Part| matches!(part, Part::Fan { group: other, .. } if *other == group);
        self.record.takes.retain(|take| !of_it(&take.part));
        self.answered[group].clear();
        self.record.groups[group].silent.clear();
        let here = self.piece;
        let mut index = 0;
        self.pieces.retain(|piece| {
            let later = index > here;
            index += 1;
            !(later && matches!(piece, Piece::Fan { group: other, .. } if *other == group))
        });
    }

    fn advance_playing(
        &mut self,
        since: f64,
        mut traces: Vec<RpmTrace>,
        listening: Option<Listening>,
        client: &ClientInput,
        now: f64,
    ) {
        let Some(mut listening) = listening else {
            let waited = now - since;
            let steady = self.follow(&mut traces, now) && waited >= SOUND_SETTLE_MIN_SECONDS;
            let listening = (steady || waited >= SOUND_SETTLE_MAX_SECONDS)
                .then(|| self.listen(PLAYED_LISTEN_SECONDS, false, now));
            self.stage = Some(WholeStage::Working(Step::Playing {
                since,
                traces,
                listening,
            }));
            return;
        };
        let Some(report) = self.answer(&mut listening, client, now) else {
            self.stage = Some(WholeStage::Working(Step::Playing {
                since,
                traces,
                listening: Some(listening),
            }));
            return;
        };
        let (level_db, unsure) = (report.level_db, report.spread_db > NOISY_SPREAD_DB);
        if let Some(Piece::Played { index }) = self.current() {
            self.pending = Some(Pending {
                played: vec![PlayedTake {
                    playback: self.playbacks[index].clone(),
                    level_db,
                    reference_db: level_db,
                    unsure,
                }],
                ..Pending::default()
            });
        }
        self.stage = Some(self.rest(now));
    }

    fn ramp_from(&self, group: usize) -> u8 {
        self.minimums[group].max(RAMP_FROM_PERCENT)
    }

    fn command_group(&mut self, group: usize, percent: u8) {
        let mut speeds = self.slowest();
        speeds.fans[group] = [percent; SLOTS];
        self.commanded = speeds;
    }

    fn rest_before_ramp(
        &mut self,
        group: usize,
        step: usize,
        before: Option<RampTake>,
        now: f64,
    ) -> WholeStage {
        self.command_group(group, self.ramp_from(group));
        WholeStage::Working(Step::Ramping(Ramp {
            group,
            step,
            before,
            state: RampState::Resting {
                since: now,
                trace: RpmTrace::default(),
            },
        }))
    }

    fn advance_ramp(&mut self, mut ramp: Ramp, client: &ClientInput, now: f64) {
        let seconds = RAMP_SECONDS[ramp.step];
        match &mut ramp.state {
            RampState::Resting { since, trace } => {
                trace.push(self.latest_rpm[ramp.group].clone(), now);
                let waited = now - *since;
                let rested = waited >= SOUND_SETTLE_MIN_SECONDS && trace.steady(now);
                if rested || waited >= SOUND_SETTLE_MAX_SECONDS {
                    let length = RAMP_LEAD_SECONDS + seconds + RAMP_TAIL_SECONDS;
                    let mut request = self.listen(length, false, now).request;
                    request.series = true;
                    ramp.state = RampState::Running {
                        request,
                        asked_at: now,
                        rpm: Vec::new(),
                    };
                }
            }
            RampState::Running {
                request,
                asked_at,
                rpm,
            } => {
                rpm.push(mean(&self.latest_rpm[ramp.group]));
                let length = f64::from(request.seconds.unwrap_or(0));
                let report = client
                    .loudness
                    .as_ref()
                    .filter(|report| report.step_id == request.step_id);
                if let Some(report) = report {
                    self.silent_listens = 0;
                    let take = RampTake {
                        group: ramp.group,
                        seconds,
                        louder_db: overshoot_db(&report.series_db).unwrap_or(0.0),
                        rpm_over: rpm_over(rpm),
                    };
                    self.ramped(ramp, take, now);
                    return;
                }
                if now - *asked_at > length + LISTEN_TIMEOUT_SECONDS {
                    self.silent_listens += 1;
                    let again = self.rest_before_ramp(ramp.group, ramp.step, ramp.before, now);
                    self.stage = Some(again);
                    return;
                }
                let along = now - *asked_at - f64::from(RAMP_LEAD_SECONDS);
                let from = self.ramp_from(ramp.group);
                let percent = if along < 0.0 {
                    from
                } else if along >= f64::from(seconds) {
                    RAMP_TO_PERCENT
                } else {
                    let share = (along + 1.0) / (f64::from(seconds) + 1.0);
                    from + (f64::from(RAMP_TO_PERCENT - from) * share) as u8
                };
                self.command_group(ramp.group, percent);
            }
        }
        self.stage = Some(WholeStage::Working(Step::Ramping(ramp)));
    }

    /// Runs a loud ramp once more, since a passing noise sounds the same, and
    /// then a slower one. A quiet one ends the group.
    fn ramped(&mut self, ramp: Ramp, take: RampTake, now: f64) {
        let loud = take.louder_db >= RAMP_LOUD_DB;
        let (group, step) = (ramp.group, ramp.step);
        let sure = match ramp.before {
            None if loud => {
                self.stage = Some(self.rest_before_ramp(group, step, Some(take), now));
                return;
            }
            Some(before) if before.louder_db < take.louder_db => before,
            _ => take,
        };
        let loud = sure.louder_db >= RAMP_LOUD_DB;
        self.record.ramps.push(sure);
        if loud && step + 1 < RAMP_SECONDS.len() {
            self.stage = Some(self.rest_before_ramp(group, step + 1, None, now));
            return;
        }
        self.finish_piece(Piece::Ramp { group });
        self.stage = Some(self.rest(now));
    }

    fn command(&self) -> (FanCommand, PumpCommand) {
        match &self.stage {
            Some(WholeStage::Cooldown(_)) => (FanCommand::Full, PumpCommand::Full),
            Some(WholeStage::Asking) => (FanCommand::Full, PumpCommand::Leave),
            Some(WholeStage::Working(_)) => (
                FanCommand::Each(self.commanded.fans.clone()),
                if self.available.pump.is_some() {
                    PumpCommand::Percent(self.commanded.pump)
                } else {
                    PumpCommand::Leave
                },
            ),
            Some(WholeStage::Done) | None => (FanCommand::Release, PumpCommand::Leave),
        }
    }

    fn focus(&self) -> Option<TuningFocus> {
        let Some(WholeStage::Working(step)) = &self.stage else {
            return None;
        };
        if matches!(step, Step::Resting { .. } | Step::Reference(_)) {
            return Some(TuningFocus::Quiet);
        }
        let id = |group: usize| self.groups[group].device_id.clone();
        Some(match self.current()? {
            Piece::Held { what } => match what {
                Held::Quiet => TuningFocus::Quiet,
                Held::Everything => TuningFocus::Everything,
                Held::Group { group } => TuningFocus::Group {
                    device_id: id(group),
                },
                Held::Pump => TuningFocus::Pump,
                Held::Card => TuningFocus::Card,
                Held::Fan { group, fan } => TuningFocus::Fan {
                    device_id: id(group),
                    fan: fan as u8,
                },
            },
            Piece::Everything => TuningFocus::Everything,
            Piece::Group { group } => TuningFocus::Group {
                device_id: id(group),
            },
            Piece::Pump => TuningFocus::Pump,
            Piece::FansAndPump => TuningFocus::FansAndPump,
            Piece::Pair { first, second } => TuningFocus::Pair {
                first: id(first),
                second: id(second),
            },
            Piece::Apart { index } => {
                let (first, second) = *self.apart.get(index)?;
                TuningFocus::Pair {
                    first: id(first),
                    second: id(second),
                }
            }
            Piece::Card => TuningFocus::Card,
            Piece::Fan { group, fan } => TuningFocus::Fan {
                device_id: id(group),
                fan: fan as u8,
            },
            Piece::Ramp { group } => TuningFocus::Ramp {
                device_id: id(group),
            },
            Piece::Played { index } => {
                let played = self.playbacks.get(index)?;
                TuningFocus::Mode {
                    mode: played.mode,
                    cpu_c: played.cpu_c,
                }
            }
        })
    }

    fn status(&self, obs: &Observation) -> TuningStatus {
        let state = match (&self.stage, self.aborted) {
            (Some(WholeStage::Done), Some(_)) => TuningState::Aborted,
            (Some(WholeStage::Done), None) => TuningState::Finished,
            _ => TuningState::Running,
        };
        let left: u32 = self.pieces[self.piece.min(self.pieces.len())..]
            .iter()
            .map(|piece| piece_seconds(*piece))
            .sum();
        let done = self.record.done.len() as u32;
        let step_count = done + (self.pieces.len() - self.piece.min(self.pieces.len())) as u32;
        TuningStatus {
            state,
            run_id: Some(self.run_id),
            phase: Some(match self.stage {
                Some(WholeStage::Cooldown(_)) => TuningPhase::Cooldown,
                _ => TuningPhase::Sound,
            }),
            step: (done + 1).min(step_count),
            step_count,
            eta_seconds: (state == TuningState::Running).then(|| match &self.stage {
                Some(WholeStage::Cooldown(cooldown)) => cooldown.left(obs.now_s) as u32,
                _ => left,
            }),
            readings: TuningReadings {
                cpu_c: reading(obs, TempSensor::Cpu),
                liquid_c: reading(obs, TempSensor::Liquid),
                gpu_c: reading(obs, TempSensor::Gpu),
                liquid_estimated: false,
                cpu_percent: obs.cpu_usage,
                gpu_percent: obs.gpu_usage,
                rpm: self
                    .groups
                    .iter()
                    .zip(&self.latest_rpm)
                    .map(|(group, rpm)| (group.device_id.clone(), rpm.clone()))
                    .collect(),
            },
            listen: match &self.stage {
                Some(WholeStage::Working(
                    Step::Reference(listening)
                    | Step::Gliding { listening, .. }
                    | Step::Playing {
                        listening: Some(listening),
                        ..
                    }
                    | Step::Holding(Holding {
                        listening: Some(listening),
                        ..
                    }),
                )) => Some(listening.request.clone()),
                Some(WholeStage::Working(Step::Ramping(Ramp {
                    state: RampState::Running { request, .. },
                    ..
                }))) => Some(request.clone()),
                _ => None,
            },
            cooling: matches!(self.stage, Some(WholeStage::Cooldown(_)))
                .then(|| self.vigil.temperatures.warmest(obs.now_s))
                .flatten(),
            focus: self.focus(),
            again: self.repeats > 0 && matches!(self.stage, Some(WholeStage::Working(_))),
            prompt: matches!(self.stage, Some(WholeStage::Asking))
                .then_some(TuningPrompt::IdleBusy),
            error: self.aborted.map(AbortReason::english),
            error_ui: self.aborted.map(AbortReason::ui),
            ..TuningStatus::default()
        }
    }
}
