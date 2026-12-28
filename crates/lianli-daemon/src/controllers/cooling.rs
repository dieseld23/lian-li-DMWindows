use lianli_shared::fan::{CurveLeg, FanCurve, FanSpeed};
use lianli_shared::fan_response::{fitted, CurveResponse, Reaction, ResponseState};
use lianli_shared::installation::{
    CheckState, FindingSeverity, InstallationFinding, InstallationGuide,
};
use lianli_shared::ipc::CurveTemperature;
use lianli_shared::sensors::SensorReading;
use lianli_shared::sensors::SensorSource;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(super) const TEMPERATURE_GRACE: Duration = Duration::from_secs(5);
pub(super) const FIRST_SAMPLE_WAIT: Duration = Duration::from_secs(3);

pub(super) fn usable_reading(reading: &SensorReading, now: Instant) -> bool {
    reading.value.is_finite()
        && reading.value > 0.0
        && reading.value <= 100.0
        && now.saturating_duration_since(reading.observed_at) < TEMPERATURE_GRACE
}

/// Each speed comes with its group's own sensor, which a curve reads in place of its own.
pub(super) fn curve_sources<'a>(
    speeds: impl IntoIterator<Item = (&'a FanSpeed, Option<&'a SensorSource>)>,
    curves: impl Fn(&str) -> Option<&'a FanCurve>,
) -> HashSet<SensorSource> {
    speeds
        .into_iter()
        .filter_map(|(speed, own_sensor)| match speed {
            FanSpeed::Curve(name) => Some((curves(name)?, own_sensor)),
            _ => None,
        })
        .flat_map(|(curve, own_sensor)| {
            let further = curve.also.iter().filter(|leg| leg.required);
            std::iter::once(curve.source_for(own_sensor))
                .chain(further.map(|leg| leg.source.clone()))
        })
        .collect()
}

/// Board and drive sensors are read this often, and trusted for this long.
const SELDOM_EVERY: Duration = Duration::from_secs(5);
const SELDOM_GRACE: Duration = Duration::from_secs(60);

/// Readings a curve can do without. One that is missing or old says nothing,
/// where a reading a curve depends on would mean full speed.
#[derive(Default)]
pub(super) struct SeldomReadings {
    taken: HashMap<SensorSource, (Instant, Option<SensorReading>)>,
}

impl SeldomReadings {
    #[cfg(test)]
    pub fn put(&mut self, source: &SensorSource, now: Instant, value: f32) {
        let reading = SensorReading {
            value,
            observed_at: now,
        };
        self.taken.insert(source.clone(), (now, Some(reading)));
    }

    pub fn celsius(
        &mut self,
        source: &SensorSource,
        now: Instant,
        read: impl FnOnce() -> Option<SensorReading>,
    ) -> Option<f32> {
        let due = self
            .taken
            .get(source)
            .is_none_or(|(at, _)| now.saturating_duration_since(*at) >= SELDOM_EVERY);
        // One read that fails says nothing. The last good one stands until it
        // is too old.
        if due {
            let before = self.taken.remove(source).and_then(|(_, reading)| reading);
            self.taken.insert(source.clone(), (now, read().or(before)));
        }
        let (_, reading) = self.taken.get(source)?;
        reading
            .as_ref()
            .filter(|reading| {
                reading.value.is_finite()
                    && reading.value > 0.0
                    && now.saturating_duration_since(reading.observed_at) < SELDOM_GRACE
            })
            .map(|reading| reading.value)
    }
}

/// A curve answers to this many further temperatures at most.
pub(super) const MOST_LEGS: usize = 8;

/// How a further temperature of a curve reacts: as the curve does, with the
/// guard placed for its own points.
pub(super) fn leg_response(curve: &FanCurve) -> Option<CurveResponse> {
    curve.response.map(|response| CurveResponse {
        guard_celsius: None,
        ..response
    })
}

/// The reading a channel last used, for a channel that was evaluated this tick.
/// `followed` is the temperature its response is following, when it has one.
pub(super) fn channel_reading(
    source: SensorSource,
    temperatures: &HashMap<SensorSource, TemperatureState>,
    followed: Option<f32>,
) -> Option<CurveTemperature> {
    let state = temperatures.get(&source)?;
    Some(CurveTemperature {
        celsius: state.current.map(|current| followed.unwrap_or(current)),
        full_speed_fallback: state.fallback,
        source: Some(source),
    })
}

/// Covers only curves evaluated this tick, so an unused curve differs from a lost one.
pub(super) fn current_curve_temperatures(
    evaluated: &HashSet<String>,
    curves: &HashMap<String, FanCurve>,
    temperatures: &HashMap<SensorSource, TemperatureState>,
    responses: &ResponseChannels,
) -> HashMap<String, CurveTemperature> {
    evaluated
        .iter()
        .filter_map(|name| {
            let curve = curves.get(name)?;
            let source = curve.effective_source();
            let followed = responses.followed_by_curve(name, &source);
            let mut reading = channel_reading(source, temperatures, followed)?;
            let lost = |leg: &CurveLeg| {
                leg.required
                    && temperatures
                        .get(&leg.source)
                        .is_some_and(|state| state.fallback)
            };
            reading.full_speed_fallback |= curve.also.iter().any(lost);
            Some((name.clone(), reading))
        })
        .collect()
}

pub(super) const PUMP_SLOT: u16 = u16::MAX;

/// One fan slot or pump.
#[derive(Clone, Copy)]
pub(super) struct ChannelId<'a> {
    pub device: &'a str,
    pub slot: u16,
}

impl<'a> ChannelId<'a> {
    /// The same slot answering to the curve's further temperature `index`.
    pub fn leg(self, index: usize) -> Self {
        Self {
            slot: self.slot + LEG_SLOTS * (index as u16 + 1),
            ..self
        }
    }
}

/// More than the fan slots there can be.
const LEG_SLOTS: u16 = 4096;

/// What a channel with a response follows this tick.
pub(super) struct Following<'a> {
    pub curve: &'a str,
    pub source: &'a SensorSource,
    pub response: &'a CurveResponse,
    pub points: &'a [(f32, f32)],
}

struct ResponseChannel {
    device: String,
    slot: u16,
    curve: String,
    source: SensorSource,
    response: CurveResponse,
    points: Vec<(f32, f32)>,
    state: ResponseState,
    stepped: Option<(Instant, Reaction)>,
}

impl ResponseChannel {
    fn new(id: ChannelId<'_>, following: &Following<'_>) -> Self {
        Self {
            device: id.device.to_owned(),
            slot: id.slot,
            curve: following.curve.to_owned(),
            source: following.source.clone(),
            response: *following.response,
            points: following.points.to_vec(),
            state: ResponseState::default(),
            stepped: None,
        }
    }

    fn is(&self, id: ChannelId<'_>) -> bool {
        self.slot == id.slot && self.device == id.device
    }

    // The speed aimed for moves only with the temperature, so a channel kept
    // across an edit of its curve would hold the old curve's speed while the
    // temperature stays where it is.
    fn follows(&self, following: &Following<'_>) -> bool {
        self.curve == following.curve
            && self.source == *following.source
            && self.response == *following.response
            && self.points == following.points
    }
}

/// Response state per channel, since one curve can drive channels on different sensors.
#[derive(Default)]
pub(super) struct ResponseChannels {
    channels: Vec<ResponseChannel>,
}

impl ResponseChannels {
    /// The speed for a channel given its raw reading. A channel is stepped once a tick.
    pub fn percent(
        &mut self,
        id: ChannelId<'_>,
        following: Following<'_>,
        raw_celsius: f32,
        now: Instant,
    ) -> f32 {
        let index = match self.channels.iter().position(|channel| channel.is(id)) {
            Some(index) => index,
            None => {
                self.channels.push(ResponseChannel::new(id, &following));
                self.channels.len() - 1
            }
        };
        let channel = &mut self.channels[index];
        if !channel.follows(&following) {
            *channel = ResponseChannel::new(id, &following);
        }
        let since_last = match channel.stepped {
            Some((at, reaction)) if at == now => return reaction.percent,
            Some((at, _)) => now.saturating_duration_since(at).as_secs_f32(),
            None => 0.0,
        };
        let response = fitted(following.response, following.points);
        let mut reaction = channel
            .state
            .step(&response, following.points, raw_celsius, since_last);
        reaction.percent = reaction.percent.clamp(0.0, 100.0);
        channel.stepped = Some((now, reaction));
        reaction.percent
    }

    /// A channel without a reading starts afresh when one returns.
    pub fn forget(&mut self, id: ChannelId<'_>) {
        self.channels.retain(|channel| !channel.is(id));
    }

    pub fn clear(&mut self) {
        self.channels.clear();
    }

    /// Drops channels that were not driven this tick, so none resumes from old state.
    pub fn end_tick(&mut self, now: Instant) {
        self.channels
            .retain(|channel| channel.stepped.is_some_and(|(at, _)| at == now));
    }

    pub fn followed_at(&self, id: ChannelId<'_>) -> Option<f32> {
        self.followed(|channel| channel.is(id))
    }

    pub fn followed_by_fans(&self, device: &str, source: &SensorSource) -> Option<f32> {
        self.followed(|channel| {
            channel.slot != PUMP_SLOT && channel.device == device && channel.source == *source
        })
    }

    pub fn followed_by_curve(&self, curve: &str, source: &SensorSource) -> Option<f32> {
        self.followed(|channel| channel.curve == curve && channel.source == *source)
    }

    fn followed(&self, wanted: impl Fn(&ResponseChannel) -> bool) -> Option<f32> {
        let channel = self.channels.iter().find(|channel| wanted(channel))?;
        Some(channel.stepped?.1.followed_celsius)
    }
}

pub(super) fn mark_evaluated(evaluated: &mut HashSet<String>, name: &str) {
    if !evaluated.contains(name) {
        evaluated.insert(name.to_owned());
    }
}

// Sampled sources have no value until their background poll first completes. Their
// channels are left as they are until a sample arrives or the wait ends, so that gap
// is not read as a lost temperature.
pub(super) struct FirstSamples {
    pending: HashSet<SensorSource>,
    started: Instant,
    deadline: Instant,
}

impl FirstSamples {
    pub fn new(sources: HashSet<SensorSource>, now: Instant) -> Self {
        Self {
            pending: sources,
            started: now,
            deadline: now + FIRST_SAMPLE_WAIT,
        }
    }

    /// Returns whether any source stopped pending.
    pub fn refresh(
        &mut self,
        now: Instant,
        mut read: impl FnMut(&SensorSource) -> Option<SensorReading>,
    ) -> bool {
        let before = self.pending.len();
        if now >= self.deadline {
            self.pending.clear();
        } else {
            let started = self.started;
            // The monotonic clock stops during suspend, so a pre-suspend sample can look recent.
            self.pending.retain(|source| {
                !read(source).is_some_and(|reading| {
                    reading.observed_at >= started && usable_reading(&reading, now)
                })
            });
        }
        self.pending.len() != before
    }

    pub fn is_pending(&self, source: &SensorSource) -> bool {
        self.pending.contains(source)
    }

    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }
}

pub(super) struct TemperatureState {
    last_valid: Option<(Instant, f32)>,
    latest: Option<f32>,
    pub checked_at: Option<Instant>,
    pub current: Option<f32>,
    pub fallback: bool,
    pub recovered: bool,
}

static TRACKED: AtomicUsize = AtomicUsize::new(0);
static FALLBACK: AtomicUsize = AtomicUsize::new(0);

impl Default for TemperatureState {
    fn default() -> Self {
        TRACKED.fetch_add(1, Ordering::Relaxed);
        Self {
            last_valid: None,
            latest: None,
            checked_at: None,
            current: None,
            fallback: false,
            recovered: false,
        }
    }
}

impl Drop for TemperatureState {
    fn drop(&mut self) {
        if self.fallback {
            FALLBACK.fetch_sub(1, Ordering::Relaxed);
        }
        TRACKED.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn finding() -> InstallationFinding {
    finding_for(
        TRACKED.load(Ordering::Relaxed),
        FALLBACK.load(Ordering::Relaxed),
    )
}

pub(super) fn missing_curve(
    states: &mut HashMap<String, TemperatureState>,
    name: &str,
    now: Instant,
) -> f32 {
    let state = states.entry(name.into()).or_default();
    if !state.fallback {
        tracing::warn!(
            curve = name,
            "Cooling curve is missing. Affected channels request 100% speed"
        );
    }
    state.update_reading(None, now, 1.0);
    100.0
}

fn finding_for(tracked: usize, fallback: usize) -> InstallationFinding {
    let (state, severity, title, evidence, remediation) = if fallback > 0 {
        (CheckState::Failed, FindingSeverity::Warning, "Cooling fallback active",
            format!("Unavailable temperature sources: {fallback}. Affected channels request 100% speed."),
            "Check temperature sources in Fans and AIO settings, then Recheck.")
    } else if tracked == 0 {
        (
            CheckState::NotApplicable,
            FindingSeverity::Info,
            "Cooling temperatures",
            "No active software temperature curves.".into(),
            "",
        )
    } else {
        (
            CheckState::Passed,
            FindingSeverity::Info,
            "Cooling temperatures",
            "No cooling fallback is active.".into(),
            "",
        )
    };
    InstallationFinding {
        code: "cooling.temperatures".into(),
        state,
        severity,
        feature: "Fan and pump control".into(),
        context: "Selected daemon".into(),
        title: title.into(),
        evidence,
        remediation: remediation.into(),
        guide: InstallationGuide::Troubleshooting,
        message_key: Some(
            if fallback > 0 {
                "daemon.coolingFallback"
            } else {
                "daemon.coolingTemperatures"
            }
            .into(),
        ),
        message_params: BTreeMap::new(),
    }
}

impl TemperatureState {
    /// The latest reading before smoothing, valid for as long as `current` is.
    pub fn unsmoothed(&self) -> Option<f32> {
        self.current.and(self.latest)
    }

    pub fn needs_poll(&self, now: Instant) -> bool {
        if self.fallback {
            self.checked_at
                .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        } else {
            self.last_valid
                .is_none_or(|(at, _)| now.saturating_duration_since(at) >= TEMPERATURE_GRACE)
        }
    }

    #[cfg(test)]
    pub fn update(&mut self, reading: Option<f32>, now: Instant) {
        self.update_smoothed(reading, now, 0.3);
    }

    #[cfg(test)]
    pub fn update_smoothed(&mut self, reading: Option<f32>, now: Instant, alpha: f32) {
        self.update_reading(
            reading.map(|value| SensorReading {
                value,
                observed_at: now,
            }),
            now,
            alpha,
        );
    }

    pub fn update_reading(&mut self, reading: Option<SensorReading>, now: Instant, alpha: f32) {
        let reading = reading.filter(|reading| usable_reading(reading, now));
        self.recovered = self.fallback && reading.is_some();
        if let Some(reading) = reading.filter(|reading| {
            self.last_valid
                .is_none_or(|(at, _)| reading.observed_at > at)
        }) {
            let temp = reading.value;
            let smoothed = self
                .last_valid
                .filter(|(at, _)| now.saturating_duration_since(*at) < TEMPERATURE_GRACE)
                .map_or(temp, |(_, previous)| {
                    alpha * temp + (1.0 - alpha) * previous
                });
            self.last_valid = Some((reading.observed_at, smoothed));
            self.latest = Some(temp);
        }
        self.current = self
            .last_valid
            .filter(|(at, _)| now.saturating_duration_since(*at) < TEMPERATURE_GRACE)
            .map(|(_, value)| value);
        let fallback = self.current.is_none();
        if fallback != self.fallback {
            if fallback {
                FALLBACK.fetch_add(1, Ordering::Relaxed);
            } else {
                FALLBACK.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.fallback = fallback;
        self.checked_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::fan::interpolate_curve;

    fn command(cmd: &str) -> SensorSource {
        SensorSource::Command { cmd: cmd.into() }
    }

    #[test]
    fn a_reading_a_curve_can_do_without_is_taken_seldom_and_kept_for_a_minute() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let source = command("drive");
        let mut seldom = SeldomReadings::default();
        let reading = |value: f32, seconds: u64| {
            Some(SensorReading {
                value,
                observed_at: at(seconds),
            })
        };
        assert_eq!(
            seldom.celsius(&source, at(0), || reading(51.0, 0)),
            Some(51.0)
        );
        let not_asked = || -> Option<SensorReading> { panic!("asked again too soon") };
        assert_eq!(seldom.celsius(&source, at(3), not_asked), Some(51.0));
        assert_eq!(
            seldom.celsius(&source, at(6), || reading(51.0, 0)),
            Some(51.0)
        );
        assert_eq!(
            seldom.celsius(&source, at(12), || None),
            Some(51.0),
            "one failed read must not drop the fans"
        );
        assert_eq!(seldom.celsius(&source, at(70), || reading(51.0, 0)), None);
        assert_eq!(seldom.celsius(&source, at(80), || None), None);
        assert_eq!(
            seldom.celsius(&source, at(90), || reading(55.0, 90)),
            Some(55.0)
        );
    }

    #[test]
    fn only_curve_slots_with_known_curves_contribute_sources() {
        let curve = FanCurve {
            name: "gpu".into(),
            temp_source: None,
            temp_command: "gpu-temp".into(),
            curve: Vec::new(),
            response: None,
            also: Vec::new(),
            from_mode: false,
        };
        let speeds = [
            FanSpeed::Curve("gpu".into()),
            FanSpeed::Curve("missing".into()),
            FanSpeed::Constant(128),
            FanSpeed::Curve("gpu".into()),
        ];
        let sources = |own_sensor| {
            curve_sources(speeds.iter().map(|speed| (speed, own_sensor)), |name| {
                (name == "gpu").then_some(&curve)
            })
        };
        assert_eq!(sources(None), HashSet::from([command("gpu-temp")]));
        let own = command("case-temp");
        assert_eq!(sources(Some(&own)), HashSet::from([own.clone()]));
    }

    #[test]
    fn each_source_waits_for_its_own_usable_sample_until_the_deadline() {
        let start = Instant::now();
        let (fast, slow) = (command("fast"), command("slow"));
        let mut samples = FirstSamples::new(HashSet::from([fast.clone(), slow.clone()]), start);
        let reading = |value, observed_at| SensorReading { value, observed_at };

        assert!(!samples.refresh(start, |source| {
            (source == &fast).then_some(reading(0.0, start))
        }));
        assert!(samples.is_pending(&fast));

        let now = start + Duration::from_secs(1);
        assert!(samples.refresh(now, |source| {
            (source == &fast).then_some(reading(45.0, now))
        }));
        assert!(!samples.is_pending(&fast));
        assert!(samples.is_pending(&slow));

        let stale = start - TEMPERATURE_GRACE;
        assert!(!samples.refresh(now, |_| Some(reading(45.0, stale))));
        assert!(samples.is_pending(&slow));
        let before_resume = start - Duration::from_millis(1);
        assert!(!samples.refresh(now, |_| Some(reading(45.0, before_resume))));
        assert!(samples.is_pending(&slow));

        assert!(samples.refresh(start + FIRST_SAMPLE_WAIT, |_| None));
        assert!(!samples.waiting());
    }

    #[test]
    fn cooling_findings_distinguish_fallback_recovery_and_unmanaged_channels() {
        assert_eq!(finding_for(0, 0).state, CheckState::NotApplicable);
        let failed = finding_for(3, 1);
        assert_eq!(failed.state, CheckState::Failed);
        assert_eq!(failed.severity, FindingSeverity::Warning);
        assert!(failed.evidence.contains("100%"));
        assert_eq!(finding_for(3, 0).state, CheckState::Passed);
    }

    #[test]
    fn cached_samples_cannot_extend_grace_or_repeat_smoothing() {
        let now = Instant::now();
        let sample = SensorReading {
            value: 40.0,
            observed_at: now,
        };
        let mut state = TemperatureState::default();
        for elapsed in [0, 1000, 2000, 4999] {
            state.update_reading(Some(sample), now + Duration::from_millis(elapsed), 0.3);
            assert_eq!(state.current, Some(40.0));
        }
        state.update_reading(Some(sample), now + TEMPERATURE_GRACE, 0.3);
        assert!(state.fallback);
        assert_eq!(state.current, None);
        let fresh = SensorReading {
            value: 80.0,
            observed_at: now + Duration::from_secs(6),
        };
        state.update_reading(Some(fresh), fresh.observed_at, 0.3);
        assert!(state.recovered);
        assert_eq!(state.current, Some(80.0));
        state.update_reading(Some(sample), fresh.observed_at, 0.3);
        assert_eq!(state.current, Some(80.0));
        state.update_reading(Some(fresh), fresh.observed_at + TEMPERATURE_GRACE, 0.3);
        assert!(state.fallback);
    }

    const POINTS: [(f32, f32); 2] = [(40.0, 20.0), (85.0, 100.0)];
    const REAR: ChannelId<'static> = ChannelId {
        device: "rear",
        slot: 0,
    };

    fn smooth() -> CurveResponse {
        lianli_shared::fan_response::ResponsePreset::Smooth.response()
    }

    fn drive(
        channels: &mut ResponseChannels,
        source: &SensorSource,
        raw: f32,
        now: Instant,
    ) -> f32 {
        let following = Following {
            curve: "calm",
            source,
            response: &smooth(),
            points: &POINTS,
        };
        channels.percent(REAR, following, raw, now)
    }

    #[test]
    fn the_unsmoothed_reading_lasts_as_long_as_the_smoothed_one() {
        let now = Instant::now();
        let mut state = TemperatureState::default();
        state.update_smoothed(Some(40.0), now, 0.3);
        state.update_smoothed(Some(60.0), now + Duration::from_secs(1), 0.3);
        assert_eq!(state.current, Some(46.0));
        assert_eq!(state.unsmoothed(), Some(60.0));
        state.update_smoothed(None, now + Duration::from_secs(7), 0.3);
        assert_eq!(state.unsmoothed(), None);
    }

    #[test]
    fn a_channel_is_stepped_once_a_tick_however_often_it_is_asked() {
        let (source, start) = (command("cpu"), Instant::now());
        let mut channels = ResponseChannels::default();
        let calm = drive(&mut channels, &source, 50.0, start);
        let second = start + Duration::from_secs(1);
        let once = drive(&mut channels, &source, 80.0, second);
        assert_eq!(drive(&mut channels, &source, 80.0, second), once);
        assert_eq!(drive(&mut channels, &source, 20.0, second), once);
        assert!(once > calm && once < calm + 5.0);
    }

    #[test]
    fn a_channel_moved_to_another_sensor_starts_afresh() {
        let start = Instant::now();
        let mut channels = ResponseChannels::default();
        drive(&mut channels, &command("cpu"), 50.0, start);
        let moved = drive(
            &mut channels,
            &command("gpu"),
            80.0,
            start + Duration::from_secs(1),
        );
        assert_eq!(moved, interpolate_curve(&POINTS, 80.0));
    }

    #[test]
    fn a_channel_not_driven_in_a_tick_or_forgotten_starts_afresh() {
        let (source, start) = (command("cpu"), Instant::now());
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut channels = ResponseChannels::default();
        drive(&mut channels, &source, 50.0, start);
        channels.end_tick(start);
        assert!(drive(&mut channels, &source, 80.0, at(1)) < 45.0);

        channels.end_tick(at(2));
        let after_a_gap = drive(&mut channels, &source, 80.0, at(3));
        assert_eq!(after_a_gap, interpolate_curve(&POINTS, 80.0));

        channels.forget(REAR);
        let after_a_loss = drive(&mut channels, &source, 50.0, at(4));
        assert_eq!(after_a_loss, interpolate_curve(&POINTS, 50.0));
    }

    #[test]
    fn a_curve_with_a_response_reports_the_temperature_it_follows() {
        let source = SensorSource::Hwmon {
            name: "lianli-test-unavailable".into(),
            label: "cpu".into(),
            device_path: String::new(),
        };
        let start = Instant::now();
        let curve = FanCurve {
            name: "calm".into(),
            temp_source: Some(source.clone()),
            temp_command: String::new(),
            curve: POINTS.to_vec(),
            response: Some(smooth()),
            also: Vec::new(),
            from_mode: false,
        };
        let curves = HashMap::from([("calm".to_string(), curve)]);
        let evaluated = HashSet::from(["calm".to_string()]);
        let mut temperatures: HashMap<SensorSource, TemperatureState> = HashMap::new();
        let mut channels = ResponseChannels::default();
        for (second, raw) in [(0, 50.0), (1, 70.0)] {
            let now = start + Duration::from_secs(second);
            temperatures
                .entry(source.clone())
                .or_default()
                .update_smoothed(Some(raw), now, 1.0);
            drive(&mut channels, &source, raw, now);
        }

        let published = current_curve_temperatures(&evaluated, &curves, &temperatures, &channels);
        let shown = published["calm"].celsius.unwrap();
        assert!(shown > 50.0 && shown < 51.0, "{shown}");

        let plain = current_curve_temperatures(
            &evaluated,
            &curves,
            &temperatures,
            &ResponseChannels::default(),
        );
        assert_eq!(plain["calm"].celsius, Some(70.0));
    }
}
