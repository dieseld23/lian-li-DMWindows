use lianli_shared::fan_response::ResponsePreset;
use lianli_shared::tuning::{CoolingMode, TempSensor};

pub const EXPONENT: f32 = 0.8;
pub const GPU_FAN_DEGREES_PER_PERCENT: f32 = 0.25;
pub const CEILING_MARGIN: f32 = 3.0;

pub const SWEEP_PERCENTS: [u8; 8] = [25, 35, 45, 55, 65, 75, 85, 100];
pub const HEAT_LOW_PERCENT: u8 = 30;
pub const HEAT_MID_PERCENT: u8 = 60;

pub const POINT_MIN_SECONDS: f64 = 90.0;
pub const POINT_MAX_SECONDS: f64 = 300.0;
/// A point that waits on something small: what a slowed pump changes.
pub const LONG_POINT_MIN_SECONDS: f64 = 180.0;
pub const LONG_POINT_MAX_SECONDS: f64 = 480.0;
/// A CPU point with no liquid reading to watch. The loop under the CPU
/// takes minutes to answer, and a CPU at its limit hides that it is still
/// moving: the temperature stands still while the watts creep. On real
/// hardware a point ended after three minutes still carried the heat of
/// the ten minutes of slow fans before it.
pub const PER_WATT_POINT_MIN_SECONDS: f64 = 300.0;
/// The stretch at the end of a point that its temperature and watts are
/// averaged over. Other programs move the watts by one or two a second.
pub const POWER_WINDOW_SECONDS: f32 = 120.0;
pub const GPU_POINT_MAX_SECONDS: f64 = 180.0;
pub const SETTLE_TOLERANCE: f32 = 0.3;
pub const SETTLE_WINDOW_SECONDS: f32 = 60.0;

pub const APP_SILENCE_SECONDS: f64 = 10.0;
pub const SENSOR_LOSS_SECONDS: f64 = 5.0;
/// The graphics card is read by starting a program every second, which a
/// busy PC can hold up for several seconds. While the card is not the thing
/// under load its temperature barely moves, so a longer gap costs nothing.
pub const IDLE_GPU_LOSS_SECONDS: f64 = 30.0;
pub const DEVICE_LOSS_SECONDS: f64 = 5.0;
pub const RUN_TIMEOUT_SECONDS: f64 = 180.0 * 60.0;
/// What a Fans and CPU part may be expected to take, leaving room for points
/// that settle slowly before the run's own limit.
pub const FANS_PART_BUDGET_SECONDS: u32 = 170 * 60;
pub const SETTLE_SECONDS: f64 = 300.0;
pub const SOAK_SECONDS: f64 = 900.0;
/// How long the cool-down recording waits for the user to stop the game.
pub const GAME_STOP_SECONDS: f64 = 120.0;
/// What a cooldown is expected to take. It ends once the PC is cool.
pub const COOLDOWN_SECONDS: f64 = 60.0;
pub const BASELINE_MIN_SECONDS: f64 = 120.0;
pub const BASELINE_MAX_SECONDS: f64 = 300.0;
pub const IDLE_BUSY_CPU_PERCENT: f32 = 25.0;
pub const IDLE_BUSY_GPU_PERCENT: f32 = 20.0;
pub const FLOOR_STEP_PERCENT: u8 = 3;
pub const FLOOR_MARGIN_PERCENT: u8 = 2;
pub const FLOOR_SEARCH_MAX_PERCENT: u8 = 50;
pub const SWEEP_STEP_MIN_SECONDS: f64 = 4.0;
/// Longer than a wireless group can go without reporting its speed.
pub const SWEEP_STEP_MAX_SECONDS: f64 = 20.0;
/// How long a sweep step waits for the speed reading to follow the command
/// before the step is left out.
pub const SWEEP_STEP_STALE_SECONDS: f64 = 30.0;
pub const LISTEN_TIMEOUT_SECONDS: f64 = 10.0;
pub const MIC_CHECK_LOW_PERCENT: u8 = 40;
pub const LOAD_START_SECONDS: f64 = 20.0;
pub const GPU_WAIT_SECONDS: f64 = 600.0;
pub const GPU_BUSY_PERCENT: f32 = 70.0;
pub const GPU_BUSY_HOLD_SECONDS: f64 = 30.0;
pub const GPU_IDLE_PERCENT: f32 = 50.0;
pub const GPU_IDLE_HOLD_SECONDS: f64 = 20.0;
pub const GPU_RESUME_HOLD_SECONDS: f64 = 10.0;
pub const GPU_POWER_DRIFT: f32 = 0.10;
pub const CPU_PROBE_MARGIN: f32 = 3.0;
pub const RECOVERY_MARGIN: f32 = 5.0;
pub const GPU_RECOVERY_SECONDS: f64 = 120.0;

pub const MIC_USABLE_DB: f32 = 6.0;
pub const NOISY_SPREAD_DB: f32 = 3.0;
pub const LISTEN_RETRIES: u8 = 2;
pub const HUM_DB: f32 = 3.0;
/// How often the app is asked to listen while a point is held.
pub const LISTEN_POINT_SECONDS: f64 = 30.0;
/// And while the bursts, the soak or the cool-down recording run.
pub const LISTEN_RUNNING_SECONDS: f64 = 10.0;
pub const MAX_SOUNDS: usize = 1_200;
/// Long enough for fans to reach a new speed and for a listen begun after
/// that to end.
pub const SOUND_SETTLE_SECONDS: f64 = 15.0;

/// The quick calibration: with every fan at full before anything is
/// measured, at each speed on the way down, and at each speed under load.
pub const QUICK_REST_SECONDS: f64 = 60.0;
pub const QUICK_SPEED_SECONDS: f64 = 22.0;
pub const QUICK_POINT_SECONDS: f64 = 90.0;
pub const QUICK_TIMEOUT_SECONDS: f64 = 25.0 * 60.0;
/// How much more the CPU warms per watt than in the full test before the
/// PC counts as cooling worse, in percent. An idle CPU moves by a few
/// degrees on its own, which is several percent of its rise.
pub const COOLS_WORSE_PERCENT: f32 = 15.0;

/// How long the Sound part listens at each speed.
pub const SOUND_LISTEN_SECONDS: u8 = 8;
/// Measurements between two looks at the PC with everything at its slowest.
pub const SOUND_BLOCK: usize = 4;
/// The two looks around a block may differ by this much. A bigger change is
/// the room's, and the block is measured again.
pub const SOUND_SHIFT_DB: f32 = 1.5;
pub const SOUND_BLOCK_REPEATS: u8 = 2;
/// What one measurement takes with the change of speed before it. A
/// wireless group can take fifteen seconds to report the new speed.
pub const SOUND_TAKE_SECONDS: u32 = 23;
pub const SOUND_SETTLE_MIN_SECONDS: f64 = 5.0;
/// Past this a measurement goes ahead with speeds that never settled.
pub const SOUND_SETTLE_MAX_SECONDS: f64 = 45.0;
/// A group is sent from the first of these speeds to the second to hear how
/// it gets there.
pub const RAMP_FROM_PERCENT: u8 = 30;
pub const RAMP_TO_PERCENT: u8 = 70;
/// How long the way takes: at once first, and slower while that is loud.
pub const RAMP_SECONDS: [u8; 4] = [0, 4, 8, 20];
/// Quiet before the ramp begins, and long enough after it to settle.
pub const RAMP_LEAD_SECONDS: u8 = 3;
pub const RAMP_TAIL_SECONDS: u8 = 9;
/// How far apart two groups are kept where they amplify each other.
pub const APART_PERCENT: u8 = 7;
/// Getting this much louder on the way than in the end is worth avoiding.
pub const RAMP_LOUD_DB: f32 = 1.5;
/// How long the Sound part takes to bring something from its slowest to full
/// speed, and again to bring it back. Slow enough for the fans to keep up.
pub const GLIDE_WAY_S: f32 = 30.0;
pub const GLIDE_FAN_WAY_S: f32 = 15.0;
pub const GLIDE_TOP_S: f32 = 2.0;
pub const PIECE_REPEATS: u8 = 2;
pub const REFERENCE_LISTEN_SECONDS: u8 = 5;
pub const PLAYED_LISTEN_SECONDS: u8 = 8;
/// The enhanced Sound part holds each of these speeds and listens for longer.
pub const HELD_LISTEN_SECONDS: u8 = 20;
pub const HELD_FANS: [u8; 7] = [40, 50, 60, 70, 80, 90, 100];
pub const HELD_PUMP: [u8; 4] = [25, 50, 75, 100];
pub const HELD_CARD: [u8; 5] = [40, 55, 70, 85, 100];
/// Its close look may be added to a finished Sound part for so long.
pub const SOUND_ADD_SECONDS: u64 = 7 * 24 * 60 * 60;
/// A Sound part that was stopped is gone on with for so long.
pub const SOUND_RESUME_SECONDS: u64 = 24 * 60 * 60;
/// The graphics card keeps its own control of its fans from here on.
pub const CARD_WARM_C: f32 = 60.0;
pub const CARD_BUSY_PERCENT: f32 = 20.0;
/// Two things that are this much louder together than they add up to
/// amplify each other.
pub const AMPLIFIED_DB: f32 = 2.0;

/// How many degrees one decibel is worth to a mode. Full runs every fan at
/// full speed and weighs nothing.
pub fn weight(mode: CoolingMode) -> Option<f32> {
    match mode {
        CoolingMode::Quiet => Some(1.0),
        CoolingMode::Normal | CoolingMode::Gaming => Some(0.4),
        CoolingMode::Performance => Some(0.2),
        CoolingMode::Full => None,
    }
}

/// The most CPU power, in percent, a mode gives up against every fan at full
/// speed. A mode may be warm but not slow, so it is held to what two runs of one
/// setting differ by.
pub fn most_lost_power(mode: CoolingMode) -> Option<f32> {
    match mode {
        CoolingMode::Full => None,
        _ => Some(1.5),
    }
}

/// How much sooner than its temperature asks for a mode speeds its fans up,
/// so that a load that is only beginning finds the PC cool already.
pub fn lead_degrees(mode: CoolingMode) -> f32 {
    match mode {
        CoolingMode::Performance => 8.0,
        CoolingMode::Normal | CoolingMode::Gaming => 2.0,
        CoolingMode::Quiet | CoolingMode::Full => 0.0,
    }
}

/// The temperature at which every generated curve reaches full speed.
pub fn ceiling(sensor: TempSensor) -> f32 {
    match sensor {
        TempSensor::Cpu => 85.0,
        TempSensor::Liquid => 45.0,
        TempSensor::Gpu => 80.0,
    }
}

/// CPU load points this close to the hottest one count as held at one temperature.
pub const CPU_LIMIT_BAND: f32 = 1.0;
/// A CPU that is not holding itself back warms as its cooling worsens, so
/// points at one CPU temperature whose cooling differs by this many degrees
/// show a limit.
pub const CPU_LIMIT_COOLING_SPREAD: f32 = 1.5;
/// Degrees of temperature rise that one percent of CPU power lost at the
/// limit weighs the same as.
pub const LOST_POWER_DEGREES_PER_PERCENT: f32 = 1.0;
/// A curve following a self-limiting CPU reaches its full-load speed this
/// far below the limit, holds it to just above, and only then heads for
/// full speed: at the limit itself more fan buys power, not temperature.
pub const LIMIT_CURVE_TOP_BELOW: f32 = 3.0;
pub const LIMIT_PLATEAU_ABOVE: f32 = 1.0;
pub const LIMIT_GUARD_ABOVE: f32 = 5.0;

/// What a mode may give up at full load to run the pump slower, in degrees
/// of CPU temperature plus one per percent of power lost at the CPU's limit.
pub fn pump_allowance(mode: CoolingMode) -> Option<f32> {
    match mode {
        CoolingMode::Quiet => Some(4.0),
        CoolingMode::Normal | CoolingMode::Gaming => Some(2.0),
        CoolingMode::Performance => Some(1.0),
        CoolingMode::Full => None,
    }
}

/// One measured point cannot tell a smaller cost than this from none.
/// What two idle readings of the CPU differ by on their own.
pub const PUMP_COST_NOISE: f32 = 1.5;
pub const PUMP_NOTHING_MEASURABLE: f32 = 1.0;
pub const PUMP_GRID_PERCENT: usize = 5;
/// How far past its expected full-load temperature the CPU may drift before
/// the pump starts towards full. A prediction is never exact, and a pump
/// that sped up at the first tenth of a degree would never hold its speed.
pub const PUMP_HOLD_DEGREES: f32 = 3.0;

/// The pump speeds, in percent of its range, tried under full load. Full is
/// already known from the first CPU point.
pub const PUMP_LOAD_PERCENTS: [u8; 2] = [50, 0];
/// How long the loop sheds the load's heat before the idle pump point.
pub const PUMP_IDLE_REST_SECONDS: f64 = 90.0;
/// The pump speeds listened to with nothing loaded, fastest first.
pub const PUMP_SWEEP_PERCENTS: [u8; 8] = [100, 86, 71, 57, 43, 29, 14, 0];
/// Long enough to change speed and be heard twice.
pub const PUMP_SWEEP_HOLD_SECONDS: f64 = 45.0;
/// How far a pump speed's strongest tone, or its level, stands above the
/// speeds on either side before it counts as a whine.
pub const WHINE_TONE_DB: f32 = 6.0;
pub const WHINE_LEVEL_DB: f32 = 3.0;
/// How long a pump has to reach the speed it is held at.
pub const PUMP_FOLLOW_SECONDS: f64 = 20.0;
/// The share of its top speed that counts as having reached full.
pub const PUMP_FOLLOW_FRACTION: f32 = 0.9;
/// How far, as a share of its range, a pump may turn from the speed it is
/// held at before a point measured there is marked unsure.
pub const PUMP_ASTRAY_SHARE: f32 = 0.25;

pub const DRIVE_CEILING: f32 = 70.0;

/// Where a mode's response starts from, and how soon after a sustained load
/// begins its fans must have answered it. Full runs constant speeds.
pub fn response_start(mode: CoolingMode) -> Option<(ResponsePreset, f32)> {
    match mode {
        CoolingMode::Quiet => Some((ResponsePreset::Smooth, 90.0)),
        CoolingMode::Normal | CoolingMode::Gaming => Some((ResponsePreset::Balanced, 60.0)),
        CoolingMode::Performance => Some((ResponsePreset::Fast, 25.0)),
        CoolingMode::Full => None,
    }
}

/// How soon after a sudden load any response must have a curve near its
/// protection floor: the calmest mode's own deadline.
pub const PROTECT_WITHIN_SECONDS: f32 = 90.0;

/// The slowest any mode runs its fans at a temperature, as percent, from
/// where the floor leaves a group's own minimum. The CPU's figures are the
/// user's rule and not a danger limit; the card's stay 5 °C under NVIDIA's
/// 88 °C and the liquid's well under the 60 °C cooler makers allow.
pub fn protection_floor(sensor: TempSensor) -> (f32, [(f32, f32); 2]) {
    match sensor {
        TempSensor::Cpu => (60.0, [(70.0, 40.0), (80.0, 60.0)]),
        TempSensor::Gpu => (60.0, [(75.0, 50.0), (83.0, 100.0)]),
        TempSensor::Liquid => (32.0, [(40.0, 60.0), (45.0, 100.0)]),
    }
}

/// A mode's guard sits this far above the temperature the CPU holds itself
/// at, clear of the few tenths its reading wobbles there.
pub const RESPONSE_GUARD_ABOVE_LIMIT: f32 = 2.0;

/// The ceiling for a motherboard temperature, by the name its board gives
/// it. An input with no such name has none: what it measures is not known.
pub fn board_ceiling(name: &str) -> Option<f32> {
    let name = name.to_ascii_lowercase();
    if name == "mos" || name.contains("vrm") {
        Some(100.0)
    } else if name.starts_with("chipset") || name.starts_with("pch") {
        Some(80.0)
    } else if name == "system" {
        Some(55.0)
    } else {
        None
    }
}

pub fn soft_limit(sensor: TempSensor) -> f32 {
    match sensor {
        TempSensor::Cpu => 90.0,
        TempSensor::Liquid => 48.0,
        TempSensor::Gpu => 83.0,
    }
}

pub fn hard_limit(sensor: TempSensor) -> f32 {
    match sensor {
        TempSensor::Cpu => 94.0,
        TempSensor::Liquid => 52.0,
        TempSensor::Gpu => 86.0,
    }
}

pub fn percent_to_pwm(percent: u8) -> u8 {
    (f32::from(percent.min(100)) * 2.55).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::tuning::TempSensor;

    #[test]
    fn board_temperatures_have_ceilings_only_where_the_name_says_what_they_measure() {
        assert_eq!(board_ceiling("MOS"), Some(100.0));
        assert_eq!(board_ceiling("Chipset A"), Some(80.0));
        assert_eq!(board_ceiling("Chipset B"), Some(80.0));
        assert_eq!(board_ceiling("System"), Some(55.0));
        assert_eq!(board_ceiling("CPU"), None);
        assert_eq!(board_ceiling("Thermistor 15"), None);
    }

    #[test]
    fn percent_to_pwm_endpoints() {
        assert_eq!(percent_to_pwm(0), 0);
        assert_eq!(percent_to_pwm(100), 255);
        assert_eq!(percent_to_pwm(50), 128);
    }

    #[test]
    fn limits_are_ordered_ceiling_soft_hard() {
        for sensor in [TempSensor::Cpu, TempSensor::Liquid, TempSensor::Gpu] {
            assert!(ceiling(sensor) < soft_limit(sensor));
            assert!(soft_limit(sensor) < hard_limit(sensor));
        }
        assert_eq!(ceiling(TempSensor::Liquid), 45.0);
        assert_eq!(soft_limit(TempSensor::Cpu), 90.0);
        assert_eq!(hard_limit(TempSensor::Gpu), 86.0);
    }
}
