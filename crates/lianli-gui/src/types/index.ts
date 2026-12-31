// TypeScript mirrors of the Rust shared types in crates/lianli-shared/src/.
// Serialization formats (serde rename rules) are preserved exactly so JSON
// round-trips against the daemon.

import type { UiMessage } from "@/utils/backendText";

// ─── Device families ────────────────────────────────────────────────────────
export type DeviceFamily =
  | "Ene6k77"
  | "TlFan"
  | "TlLcd"
  | "Galahad2Trinity"
  | "HydroShiftLcd"
  | "Galahad2Lcd"
  | "WirelessTx"
  | "WirelessRx"
  | "Slv3Lcd"
  | "Slv3Led"
  | "Tlv2Lcd"
  | "Tlv2Led"
  | "SlInf"
  | "Clv1"
  | "HydroShift2Lcd"
  | "Lancool207"
  | "UniversalScreen"
  | "HydroShift2LcdDesktop"
  | "Lancool207Desktop"
  | "UniversalScreenDesktop"
  | "WirelessAio"
  | "WirelessStrimer"
  | "WirelessLc217"
  | "WirelessLed88"
  | "WirelessV150"
  | "StrimerPlus"
  | "UniversalScreenLighting"
  | "Vision9p2"
  | "Vision9p2Desktop"
  | "TlFlexLcd"
  | "SlInfFlexLcd"
  | "WiredReceiver"
  | "HydroShift2OledCurveLcd"
  | "HydroShift2OledCurveLed"
  | "EdgeHub";

export type RGB = [number, number, number];
export type RGBA = [number, number, number, number];

export interface DeviceInfo {
  startup_image?: { width: number; height: number; max_jpeg_bytes: number; jpeg_target_bytes?: number | null };
  telemetry?: {
    serial: string | null;
    firmware: string | null;
    product_type: number | null;
    product_subtype: number | null;
    age_ms: number | null;
    temperatures: { name: string; name_ui?: UiMessage; celsius: number | null; abnormal: boolean }[];
    error: string | null;
    error_ui?: UiMessage;
  };
  device_id: string;
  family: DeviceFamily;
  name: string;
  serial: string | null;
  vid: number;
  pid: number;
  has_lcd: boolean;
  has_fan: boolean;
  has_pump: boolean;
  has_rgb: boolean;
  has_pump_control?: boolean;
  fan_count: number | null;
  per_fan_control: boolean | null;
  mb_sync_support: boolean;
  pump_mb_sync_support?: boolean;
  rgb_zone_count: number | null;
  screen_width: number | null;
  screen_height: number | null;
  is_unbound_wireless: boolean;
  wireless_bind_status?: string | null;
  foreign_master_online?: boolean;
  pump_rpm_range?: [number, number] | null;
  fan_quantity?: number | null;
  max_fan_quantity?: number | null;
  firmware_version?: string | null;
  supports_c_command?: boolean;
  port_index?: [number, number] | null;
  wireless_group_mac?: string | null;
  h264?: H264Setting | null;
}

export interface H264Setting {
  key: string;
  jpeg_available: boolean;
}

export interface OpenRgbServerStatus {
  enabled: boolean;
  running: boolean;
  port: number | null;
  error: string | null;
  error_ui?: UiMessage | null;
}

export interface PixelCleanStatus {
  active: boolean;
  session_id?: number | null;
  device_id?: string | null;
  duration_minutes: number;
  remaining_seconds: number;
}

export interface TelemetrySnapshot {
  lcd_brightness?: Record<string, {
    request_id?: string | null;
    brightness: number;
    pending: boolean;
    error: string | null;
    error_ui?: UiMessage | null;
  }>;
  desktop_streams?: DesktopStreamStatus[];
  media_preparation?: Record<string, {
    startup_recovery_required?: boolean;
    generation: number;
    device_id: string;
    state: "waiting_for_device" | "preparing" | "ready" | "failed";
    error: string | null;
    error_ui?: UiMessage | null;
    last_playback_error?: string | null;
    last_playback_error_ui?: UiMessage | null;
    runtime?: {
      stage: "failed" | "starting_source" | "autonomous_source_configured" | "frame_submitted";
      fps_limit: number;
      hardware_video_allowed: boolean;
      fallback_reason: string | null;
      fallback_reason_ui?: UiMessage | null;
      encoder?: { name: string; software_fallback: boolean } | null;
      h264_transfer_started?: boolean | null;
    } | null;
  }>;
  fan_rpms: Record<string, number[]>;
  coolant_temps: Record<string, number>;
  /** Missing on daemons older than the live curve marker. */
  curve_temperatures?: Record<string, CurveTemperature>;
  /** Readings of pumps on their own curve and of fan groups with their own sensor. Missing on older daemons. */
  channel_temperatures?: Record<string, CurveTemperature>;
  streaming_active: boolean;
  openrgb_status: OpenRgbServerStatus;
  /** Active pixel cleaner sessions keyed by target ID, card index, or "all" for multi-LCD concurrency. */
  pixel_clean_statuses?: Record<string, PixelCleanStatus>;
  unresponsive_dongle?: WirelessDongle | null;
  config_revision?: number;
}

export type WirelessDongle = "transmitter" | "receiver";

export interface CurveTemperature {
  celsius: number | null;
  full_speed_fallback: boolean;
  source?: SensorSource | null;
}

export interface DesktopStreamStatus {
  bus: number;
  address: number;
  product_id: number;
  state: "waiting_for_session" | "starting" | "streaming" | "paused" | "failed";
  backend: string | null;
  fallback_reason: string | null;
  error: string | null;
  error_ui?: UiMessage | null;
  applied_generation: number | null;
  applied_policy: { hardware_video: boolean; fps_limit: number } | null;
  encoding?: {
    encoder: "turbojpeg" | "libx264" | "h264_vaapi" | "h264_nvenc" | "h264_amf" | "unknown";
    gpu_input: boolean;
    cpu_readback_reason: "no_dma_buf" | "gpu_failure" | null;
    software_reason: "hardware_unavailable" | "hardware_failed" | null;
  } | null;
}

export interface DaemonInfo {
  version: string;
  protocol_version: number;
  instance_id: string;
  pid: number;
  mode: "user" | "system" | "unknown";
  config_path: string;
  capabilities: string[];
  ownership_lock?: { device: string; inode: string } | null;
  service_invocation?: string | null;
  service_operation_lock?: { device: string; inode: string } | null;
}

export interface AssetAccessReport {
  uid: number;
  checked: number;
  failed: number;
  issues: {
    owner: string;
    owner_ui?: UiMessage | null;
    path: string | null;
    error: string;
    error_ui?: UiMessage | null;
  }[];
}

export interface PollResult {
  connected: boolean;
  socket_path: string;
  daemon_info?: DaemonInfo | null;
  write_error?: string | null;
  write_error_ui?: UiMessage | null;
  devices: DeviceInfo[];
  telemetry: TelemetrySnapshot;
}

// ─── Media / sensors ────────────────────────────────────────────────────────
export type MediaType =
  | "image"
  | "video"
  | "color"
  | "gif"
  | "sensor"
  | "doublegauge"
  | "cooler"
  | "custom";

export type SensorCategory =
  | "cpu_temp"
  | "gpu_temp"
  | "cpu_usage"
  | "gpu_usage"
  | "gpu_mem_usage"
  | "gpu_mem_free"
  | "gpu_mem_total"
  | "gpu_clock_core"
  | "gpu_clock_memory"
  | "mem_usage"
  | "mem_used"
  | "mem_free"
  | "network_rx"
  | "network_tx"
  | "disk_read"
  | "disk_write";

/** A sensor per category for a catalog install; `null` leaves the category unbound. */
export type SensorBindings = Partial<Record<SensorCategory, SensorSourceConfig | null>>;

export type SensorSourceConfig =
  | { type: "constant"; value: number }
  | { type: "command"; cmd: string }
  | { type: "hwmon"; name: string; label: string; device_path?: string }
  | { type: "nvidia_gpu"; gpu_index?: number; metric?: "temp" | "usage" | "mem_usage" | "mem_free" | "mem_total" | "clock_core" | "clock_memory" }
  | { type: "amd_gpu_usage"; card_index?: number }
  | { type: "wireless_coolant"; device_id: string }
  | { type: "aio_pump"; device_id: string }
  | { type: "cpu_usage" }
  | { type: "mem_usage" }
  | { type: "mem_used" }
  | { type: "mem_free" }
  | { type: "network_rx"; iface: string }
  | { type: "network_tx"; iface: string }
  | { type: "disk_read"; device: string }
  | { type: "disk_write"; device: string };

export interface SensorRange {
  max: number | null;
  color: RGB;
  alpha?: number;
}

export interface SensorDescriptor {
  label: string;
  unit: string;
  source: SensorSourceConfig;
  text_color: RGB;
  background_color: RGB;
  gauge_background_color: RGB;
  gauge_ranges: SensorRange[];
  update_interval_ms?: number;
  gauge_start_angle: number;
  gauge_sweep_angle: number;
  gauge_outer_radius: number;
  gauge_thickness: number;
  bar_corner_radius: number;
  value_font_size: number;
  unit_font_size: number;
  label_font_size: number;
  font_path: string | null;
  decimal_places: number;
  value_offset: number;
  unit_offset: number;
  label_offset: number;
}

export interface DoublegaugeDescriptor {
  header?: string;
  gauge_1_min?: number;
  gauge_1_max?: number;
  value_1_min?: number;
  value_1_max?: number;
  display_value_1_min?: number;
  display_value_1_max?: number;
  clamp_1?: boolean;
  unit_1?: string;
  label_1?: string;
  decimals_1?: number;
  gauge_2_min?: number;
  gauge_2_max?: number;
  value_2_min?: number;
  value_2_max?: number;
  display_value_2_min?: number;
  display_value_2_max?: number;
  clamp_2?: boolean;
  unit_2?: string;
  label_2?: string;
  decimals_2?: number;
}

export interface LcdConfig {
  index?: number | null;
  serial: string | null;
  type: MediaType;
  path: string | null;
  fps: number | null;
  update_interval_ms?: number | null;
  rgb: RGB | null;
  orientation: number;
  sensor?: SensorDescriptor | null;
  sensor_source_1?: SensorSourceConfig;
  sensor_source_2?: SensorSourceConfig;
  doublegauge?: DoublegaugeDescriptor | null;
  template_id?: string | null;
  smooth_edges?: boolean | null;
  custom_h264?: boolean | null;
  aio_512_frame?: boolean | null;
  brightness?: number | null;
  framing?: MediaFraming;
  theme3d?: Theme3dSettings | null;
}

export interface Theme3dSlotConfig {
  metric: string | null;
  source: SensorSourceConfig | null;
  bar_max: number | null;
}

export interface Theme3dSettings {
  theme: string;
  slots: Theme3dSlotConfig[];
}

export interface Theme3dSlotSummary {
  metric: string;
  has_bar: boolean;
}

export interface Theme3dSummary {
  theme_json: string;
  id: string;
  name: string;
  labels: string[];
  slots: Theme3dSlotSummary[];
  video_mp4: string;
  preview_jpeg_base64: string;
}

export interface Theme3dLibrary {
  folder: string;
  can_import: boolean;
  themes: Theme3dSummary[];
}

export interface Theme3dImportStatus {
  operation_id: string;
  finished: boolean;
  imported: number;
  skipped: number;
  failed: number;
  error: string | null;
  error_ui?: UiMessage;
}

export type MediaFit = "stretch" | "contain" | "cover";

export interface MediaFraming {
  fit: MediaFit;
  zoom: number;
  offset_x: number;
  offset_y: number;
}

// ─── Fans ────────────────────────────────────────────────────────────────────
export type SensorSource =
  | { type: "hwmon"; name: string; label: string; device_path?: string }
  | { type: "nvidia_gpu"; gpu_index?: number; metric?: "temp" | "usage" | "mem_usage" | "mem_free" | "mem_total" | "clock_core" | "clock_memory" }
  | { type: "amd_gpu_usage"; card_index?: number }
  | { type: "command"; cmd: string }
  | { type: "wireless_coolant"; device_id: string }
  | { type: "aio_pump"; device_id: string }
  | { type: "cpu_usage" }
  | { type: "mem_usage" }
  | { type: "mem_used" }
  | { type: "mem_free" }
  | { type: "network_rate"; iface: string; direction: "rx" | "tx" }
  | { type: "disk_rate"; device: string; direction: "read" | "write" };

export type FanSpeed = number | string;

/** How a curve reacts to its reading. Without one it follows the reading directly. */
export interface CurveResponse {
  rise_seconds: number;
  fall_seconds: number;
  band_degrees: number;
  up_percent_per_second: number;
  down_percent_per_second: number;
  hold_seconds: number;
  /** Set by a cooling mode. Without it the daemon places the guard from the curve. */
  guard_celsius?: number | null;
}

export interface FanCurve {
  name: string;
  temp_source?: SensorSource | null;
  temp_command?: string;
  curve: [number, number][];
  response?: CurveResponse | null;
  /** Further temperatures. The curve runs at the highest speed any of them asks for. */
  also?: CurveLeg[];
  /** A cooling mode wrote this curve and may replace or remove it. */
  from_mode?: boolean;
}

export interface CurveLeg {
  source: SensorSource;
  curve: [number, number][];
  /** Losing this reading means full speed. */
  required?: boolean;
}

export interface FanGroup {
  device_id?: string | null;
  /** Read by this group's curves in place of each curve's own sensor. */
  temp_source?: SensorSource | null;
  speeds: FanSpeed[];
}

export interface FanConfig {
  speeds: FanGroup[];
  update_interval_ms: number;
  hysteresis_temp: number;
  hysteresis_pwm: number;
}

// ─── RGB ────────────────────────────────────────────────────────────────────
export type RgbMode = string;
export type RgbDirection = "Clockwise" | "CounterClockwise" | "Up" | "Down" | "Spread" | "Gather";
export type RgbScope = "All" | "Fan" | "Top" | "Bottom" | "Inner" | "Outer" | "Center" | "Pump" | "Front" | "Rear"
  | "Segment1" | "Segment2" | "Segment3" | "Segment4" | "Segment5" | "Segment6";

export interface RgbEffect {
  mode: RgbMode;
  colors: RGB[];
  speed: number;
  brightness: number;
  direction: RgbDirection;
  scope: RgbScope;
  disabled: boolean;
}

export interface RgbZoneConfig {
  zone_index: number;
  effect: RgbEffect;
  swap_lr: boolean;
  swap_tb: boolean;
}

export interface RgbRegionConfig {
  effect: RgbEffect;
  flip: boolean;
}

export interface RgbEffectMemory {
  zone?: number | null;
  effect: RgbEffect;
  flip: boolean;
}

export interface RgbDeviceConfig {
  fan_led_count?: number | null;
  device_id: string;
  mb_rgb_sync: boolean;
  active_preset?: string | null;
  zones: RgbZoneConfig[];
  regions?: RgbRegionConfig[] | null;
  effect_memory?: RgbEffectMemory[];
  port_merge?: RgbPortMerge | null;
  reverse_port?: boolean;
}

export interface RgbPortMerge {
  enabled: boolean;
  effect: RgbEffect;
  split_sides: boolean;
  sync_sides: boolean;
  top: RgbEffect;
  bottom: RgbEffect;
  port_order?: number[];
}

export type RgbPreviewShape = "fan" | "pump" | "screen" | "strip";

export interface RgbPreview {
  elements: { shape: RgbPreviewShape; aspect: number }[];
  leds: { element: number; x: number; y: number }[];
  frames: string;
  frame_count: number;
  interval_ms: number;
  fidelity: "exact" | "approximate";
}

export type RgbSyncKind = "Continuous" | "Matched";

export interface MergeLightingConfig {
  enabled: boolean;
  kind: RgbSyncKind;
  effect_memory?: RgbEffect[];
  device_order: string[];
  directions: RgbDirection[];
  effect: RgbEffect;
  disabled_devices: string[];
}

export interface RgbAppConfig {
  enabled: boolean;
  openrgb_server: boolean;
  openrgb_port: number;
  openrgb_regions?: boolean;
  openrgb_per_fan_zones?: boolean;
  devices: RgbDeviceConfig[];
  merge_lighting?: MergeLightingConfig | null;
}

export interface RgbZoneInfo {
  name: string;
  name_ui?: UiMessage;
  led_count: number;
}

export interface RgbEffectParameters {
  mode: RgbMode;
  min_colors: number;
  max_colors: number;
  per_fan_colors: boolean;
  directions: RgbDirection[];
  supports_speed: boolean;
}

export interface RgbDeviceCapabilities {
  fan_led_count_control?: { zone: number; min: number; max: number; default: number } | null;
  deferred_reason?: string;
  deferred_reason_ui?: UiMessage;
  hardware_group_effects?: boolean;
  group_effect_modes?: string[];
  zone_effect_modes?: string[];
  device_id: string;
  device_name: string;
  supported_modes: RgbMode[];
  software_modes?: RgbMode[];
  sync_led_count?: number | null;
  sync_effect_parameters?: RgbEffectParameters[];
  effect_regions?: RgbScope[];
  region_parameters?: { scope: RgbScope; effects: RgbEffectParameters[] }[];
  effect_parameters?: RgbEffectParameters[];
  render_profile?: {
    family: "Tl" | "Sl" | "SlInf" | "SlInfV3" | "SlV4" | "Cl" | "P28" | "Strimer" | "HydroShiftII" | "HydroShiftIIOled" | "UniversalScreen" | "Lancool217" | "LancoolV150";
    right_attach?: boolean;
    fan_count: number;
    led_count: number;
  } | null;
  zones: RgbZoneInfo[];
  supports_direct: boolean;
  supports_mb_rgb_sync: boolean;
  total_led_count: number;
  supported_scopes: RgbScope[][];
  supports_direction?: boolean;
  supports_merge_lighting?: boolean;
  merged_effect_modes?: RgbMode[];
  merged_side_effect_modes?: RgbMode[];
  supports_port_reverse?: boolean;
  /** LEDs are driven over RF by a bound wireless device; hidden from the list. */
  rf_owned?: boolean;
}

export interface RgbPresetZone {
  zone: number;
  colors?: RGB[];
  effect?: RgbEffect | null;
}

export interface RgbPreset {
  name: string;
  device_id: string;
  zones: RgbPresetZone[];
  regions?: RgbRegionConfig[] | null;
}

// ─── AIO ──────────────────────────────────────────────────────────────────────
/** A pump's own curve. Its percent spans the pump's speed range, unlike a fan curve's duty. */
export interface PumpCurve {
  temp_source?: SensorSource | null;
  curve: [number, number][];
  response?: CurveResponse | null;
}

export interface AioConfig {
  pump_speed: FanSpeed;
  /** Followed while pump_speed is PUMP_CURVE_KEY. */
  pump_curve?: PumpCurve | null;
  fan_speeds: FanSpeed[];
  /** Read by this AIO's fan curves in place of each curve's own sensor. */
  fan_temp_source?: SensorSource | null;
  theme_index: number;
  brightness: number;
  rotation: number;
  loop_interval: number;
  cpu_temp_source: SensorSourceConfig | null;
  cpu_load_source: SensorSourceConfig | null;
  gpu_temp_source: SensorSourceConfig | null;
  gpu_load_source: SensorSourceConfig | null;
  str_color: RGBA;
  val_color: RGBA;
  unit_color: RGBA;
}

// ─── Thermal alert ──────────────────────────────────────────────────────────
export interface ThermalAlertSourceSettings {
  enabled: boolean;
  threshold: number;
  alert_color: RGB;
}

export interface ThermalAlertSettings {
  cpu: ThermalAlertSourceSettings;
  gpu: ThermalAlertSourceSettings;
}

// ─── ENE 6K77 ───────────────────────────────────────────────────────────────
export interface Ene6k77DeviceConfig {
  fan_quantities: Record<string, number>;
}

// ─── AppConfig ───────────────────────────────────────────────────────────────
export interface AppConfig {
  turn_off_lcds_on_shutdown: boolean;
  default_fps: number;
  hardware_video: boolean;
  unconfirmed_board_sensors?: boolean;
  hid_backend: "hidraw" | "rusb";
  lcds: LcdConfig[];
  fan_curves: FanCurve[];
  fans: FanConfig | null;
  rgb: RgbAppConfig | null;
  aio: Record<string, AioConfig>;
  ene6k77: Record<string, Ene6k77DeviceConfig>;
  thermal_alert: ThermalAlertSettings;
  rgb_drift_detection_enabled: boolean;
  rgb_drift_detection_interval_ms: number;
  wireless_bind_locked: boolean;
  h264_disabled: string[];
}

// ─── Templates ───────────────────────────────────────────────────────────────
export type TextAlign = "left" | "center" | "right";
export type BarOrientation = "horizontal" | "vertical";
export type ImageFit = "stretch" | "contain" | "cover";

export interface FontRef {
  path?: string | null;
}

export interface GradientStop {
  position: number;
  color: RGB;
  alpha?: number;
}

export interface Widget {
  id: string;
  kind: any;
  x: number;
  y: number;
  width: number;
  height: number;
  rotation?: number;
  visible?: boolean;
  update_interval_ms?: number | null;
  fps?: number | null;
  sensor_category?: SensorCategory | null;
}

export type TemplateBackground =
  | { type: "color"; rgb: RGBA }
  | { type: "image"; path: string }
  | { type: "video"; path: string; fps?: number | null };

export interface LcdTemplate {
  id: string;
  name: string;
  base_width: number;
  base_height: number;
  background: TemplateBackground;
  widgets: Widget[];
  rotated: boolean;
  target_device?: string | null;
}

// ─── Sensors ─────────────────────────────────────────────────────────────────
export type Unit = "C" | "RPM" | "V" | "FREQ" | "PERCENT" | "SIZE" | "MiB" | "MBps" | "WO";

export interface SensorInfo {
  source: SensorSource;
  sensor_name: { device_name: string; sensor_name: string } | null;
  display_name: string | null;
  divider: number;
  unit: Unit;
  current_value: number | null;
}

// ─── Catalog (template browser) ──────────────────────────────────────────────
export interface CatalogFile {
  path: string;
  sha256: string;
}

export interface CatalogTemplate {
  id: string;
  name: string;
  description?: string;
  author?: string;
  min_daemon_version: string;
  folder: string;
  template_file: string;
  template_sha256: string;
  preview: string;
  preview_sha256: string;
  base_width?: number;
  base_height?: number;
  rotated?: boolean;
  files?: CatalogFile[];
  group?: string;
  variant?: string;
}

export interface CatalogManifest {
  schema_version: number;
  templates: CatalogTemplate[];
}

// ─── IPC helpers ─────────────────────────────────────────────────────────────
export type PendingActionKind = "bind" | "unbind" | "switch" | "fan-quantity";

export const MB_SYNC_KEY = "__mb_sync__";
export const MB_SYNC_PREFIX = "__mb_sync__:";
export const PUMP_CURVE_KEY = "__pump_curve__";

export interface PwmHeader {
  id: string;
  label: string;
}

export type CoolingMode = "quiet" | "normal" | "gaming" | "performance" | "full";
export type TuningDepth = "quick" | "thorough";
export type TuningState = "idle" | "running" | "finished" | "aborted";
export type TuningPhase = "preflight" | "baseline" | "minimum_speed" | "idle_minimum" | "sweep" | "cpu_heat" | "burst" | "settle" | "gpu_heat" | "soak" | "pump" | "sound" | "modes" | "cooldown";
export type TuningPrompt = "idle_busy" | "start_gpu_load" | "resume_gpu_load" | "stop_gpu_load";
export type TuningAction = "continue" | "skip_phase";
export type TempSensor = "cpu" | "liquid" | "gpu";
export type CoolingScenario = "idle" | "light" | "cpu_heavy" | "gaming" | "gaming_busy_cpu";

/** The full test runs in parts. Only the game part needs the user there. A sound check only tries the microphone. The quick one stands in for the full test. The modes part tries the finished modes. */
export type TuningPart = "quick" | "fans_cpu" | "pump" | "sound" | "game" | "modes" | "sound_check";
export type TuningLeftOut = "airflow_balance" | "ladder_middle";

export interface TuningOptions {
  part: TuningPart;
  depth: TuningDepth;
  use_microphone: boolean;
  include_gpu: boolean;
  /** Hold the pump at set speeds, so it does not pass for an effect of the fans. */
  include_pump: boolean;
  /** Also listen to the graphics card's own fans. */
  include_card?: boolean;
  /** The Sound part also holds steady speeds for a close look. */
  enhanced?: boolean;
}

export type ScheduleWaitsFor = "time" | "user" | "programs" | "pause" | "daemon";
export interface ScheduledTest {
  part: TuningPart;
  state: "waiting" | "running" | "finished" | "failed" | "busy" | "stopped" | "missed" | "cut_off";
  /** How often it was begun. */
  tries?: number;
  error?: string;
  ui?: { key: string; params?: Record<string, string> } | null;
}
/** Tests the app runs by itself while nobody uses the PC. */
export interface TuningSchedule {
  begins_unix: number | null;
  entries: ScheduledTest[];
  waits_for: ScheduleWaitsFor | null;
  over: boolean;
}
export interface TuningSchedulePlan {
  parts: TuningPart[];
  begins_unix: number | null;
  microphone: string | null;
  use_microphone: boolean;
  include_card: boolean;
  enhanced: boolean;
}

/** Which part of the PC a test is on. */
export type TuningFocus =
  | { kind: "quiet" | "everything" | "pump" | "fans_and_pump" | "card" }
  | { kind: "group" | "ramp"; device_id: string }
  | { kind: "fan"; device_id: string; fan: number }
  | { kind: "pair"; first: string; second: string }
  | { kind: "mode"; mode: CoolingMode; cpu_c: number }
  | { kind: "trial"; mode: CoolingMode; load: CheckedLoad };

export type CheckedLoad = "full" | "medium";
/** What a mode did when it was tried, beside what was worked out for it. */
export interface ModeCheck {
  mode: CoolingMode;
  load: CheckedLoad;
  /** One per group, in the profile's order. */
  speeds: number[];
  pump_percent?: number | null;
  cpu_c: number;
  lost_power_percent?: number | null;
  expected_lost_percent?: number | null;
  loudness_db?: number | null;
  expected_loudness_db?: number | null;
  /** A temperature passed its limit and the mode was stopped there. */
  limit_reached?: boolean;
  unsure?: boolean;
}

export interface TuningStatus {
  state: TuningState;
  run_id: number | null;
  phase: TuningPhase | null;
  step: number;
  step_count: number;
  eta_seconds: number | null;
  readings: {
    cpu_c: number | null;
    liquid_c: number | null;
    gpu_c: number | null;
    liquid_estimated?: boolean;
    /** How busy they are. */
    cpu_percent?: number | null;
    gpu_percent?: number | null;
    rpm: Record<string, number[]>;
  };
  wants_cpu_load: boolean;
  listen: { step_id: number } | null;
  prompt: TuningPrompt | null;
  left_out?: TuningLeftOut[];
  sound_check?: SoundCheck | null;
  /** The graphics card did not take control of its fans back. */
  card_stuck?: boolean;
  /** What still keeps the fans at full after a test, and what it has to come down to. */
  cooling?: { sensor: TempSensor; goal_c: number } | null;
  focus?: TuningFocus | null;
  /** The focus is heard once more, because of a noise the last time. */
  again?: boolean;
  /** Percent per group, of the pump's own range, and of the graphics card's fans. */
  speeds?: { fans: Record<string, number>; pump?: number | null; card?: number | null } | null;
  error: string | null;
  error_ui?: { key: string; params?: Record<string, string> } | null;
}

/** What the microphone heard of the fans, in decibels below the loudest it can record. */
export interface SoundCheck {
  slowest_db: number;
  low_db: number;
  full_db: number;
  hears_fans: boolean;
  hears_slow_fans: boolean;
  unsteady: boolean;
}

export interface MicrophoneSettings {
  name: string;
  /** Null where Windows does not say. */
  allowed: boolean | null;
  muted: boolean;
  level_percent: number;
  /** A program that pretends to be a microphone, and may filter what it passes on. */
  software_only: boolean;
}

export type HearingVerdict = "nothing" | "almost_nothing" | "waiting_for_clap" | "distorted" | "unsteady" | "good";

export interface MicrophoneMeter {
  hearing: { level_db: number; background_db: number; clap_heard: boolean; verdict: HearingVerdict };
  /** Windows passes the sound on without noise reduction and automatic levels. */
  unfiltered: boolean;
}

/** One part of the PC by itself. `added_db` is over the PC at its slowest. */
export interface PartSound {
  steps: { percent: number; rpm: number; added_db: number; unsure?: boolean }[];
  tones?: { hz: number; per_turn: number; prominence_db: number }[];
  /** It never told that it got to its speed, so what it sounds like is not known. */
  unheard?: boolean;
}

export interface SoundProfile {
  created_unix: number;
  groups: { device_id: string; whole: PartSound; fans?: PartSound[] }[];
  pump?: PartSound | null;
  card?: PartSound | null;
  /** The modes' own speeds, played and measured. */
  played?: { mode: CoolingMode; cpu_c: number; added_db: number; expected_db: number; unsure?: boolean }[];
  slowest_dbfs?: number | null;
}

/** What each part of the PC sounded like on its way through its speeds. */
export interface PictureRow {
  percent: number;
  rpm: number;
  level_db: number;
  spectrum_db: number[];
}
export interface SoundPicture {
  of:
    | { kind: "everything" | "pump" | "fans_and_pump" | "card" }
    | { kind: "group"; device_id: string }
    | { kind: "fan"; device_id: string; fan: number };
  rows: PictureRow[];
}
/** A part held at steady speeds. Levels are in tenths of a decibel. */
export interface ClosePicture {
  of: SoundPicture["of"];
  /** How often per turn its loudest pitch comes: the blades of a fan. */
  blades?: number | null;
  rows: { percent: number; rpm: number; level_db: number; close_db: number[]; recording?: string | null }[];
}
export interface SoundPictures {
  from_hz: number;
  to_hz: number;
  pictures: SoundPicture[];
  close?: ClosePicture[];
  close_quiet_db?: number[];
  quiet_recording?: string | null;
}

export interface CoolingFinding {
  code: string;
  message: string;
  ui: { key: string; params?: Record<string, string> };
  device_id?: string | null;
  /** The part of the test it came from. */
  part?: TuningPart | null;
}

/** What a mode's response does under a CPU load switched on and off, against a curve with none. */
export interface ResponseFigures {
  minutes: number;
  changes: number;
  low_percent: number;
  high_percent: number;
  before_changes: number;
  before_low_percent: number;
  before_high_percent: number;
  tuned: boolean;
}

/** A curve in percent of the pump's own speed range. Any other setting a mode gives the pump is full speed. */
export type CoolingPumpSetting =
  | { kind: "curve"; sensor: TempSensor; points: [number, number][] }
  | { kind: "constant"; percent: number }
  | { kind: "untouched" };

export interface CoolingModePlan {
  mode: CoolingMode;
  /** Missing when the mode leaves the pump alone. */
  pump?: CoolingPumpSetting | null;
  predictions: {
    scenario: CoolingScenario;
    loudness_db: number;
    temps: Partial<Record<TempSensor, number>>;
    lost_power_percent?: number | null;
  }[];
  response?: CurveResponse | null;
  response_figures?: ResponseFigures | null;
  /** One per group where a group has a response of its own. It wins over the mode's. */
  group_responses?: (CurveResponse | null)[];
}

export interface CoolingProfile {
  created_unix: number;
  depth: TuningDepth;
  loop_from_pauses?: boolean;
  cpu_limit?: number | null;
  groups: { device_id: string; name: string; loudness: "estimated" | "measured" }[];
  modes: CoolingModePlan[];
  findings: CoolingFinding[];
  pump?: { device_id: string; min_rpm: number; max_rpm: number } | null;
  /** Missing until the Sound part has run. */
  sound?: SoundProfile | null;
  /** The modes on offer as they were tried on this PC. */
  checks?: ModeCheck[];
  /** Modes from an answer. While it holds any, they stand in for the app's own. */
  /** When each part that this is built from was run, in seconds since 1970. */
  part_dates?: Partial<Record<TuningPart | "whole", number>>;
  imported?: ImportedSet | null;
}

/** Something the check of an answer changed, left out or refused. */
export interface ImportNote {
  mode?: CoolingMode | null;
  refused: boolean;
  message: string;
  ui: { key: string; params?: Record<string, string> };
}

export interface ImportedSet {
  title: string;
  imported_unix: number;
  modes: CoolingModePlan[];
  explanations: Partial<Record<CoolingMode, string>>;
  advice: string[];
  measure_next: string[];
  notes: ImportNote[];
}

export type FanRole = "intake" | "exhaust";
export type FanPosition = "front" | "top" | "rear" | "bottom" | "side" | "other";
export type RadiatorOf = "cpu_cooler" | "graphics_card";
export type Bother = "steady_noise" | "changing_noise";

export interface GroupDescription {
  device_id: string;
  label: string;
  fan_model: string;
  size_mm: number | null;
  role: FanRole | null;
  position: FanPosition | null;
  radiator: RadiatorOf | null;
  slowest_percent: number | null;
  notes: string;
}

/** What the user knows about their PC and no sensor can tell. */
export interface PcDescription {
  groups: GroupDescription[];
  cpu: string;
  case: string;
  cooler: string;
  graphics_card: string;
  obstructions: string;
  microphone_place: string;
  comments: string;
  wants: {
    cpu_max_c: number | null;
    gpu_max_c: number | null;
    bothered_by: Bother | null;
    per_mode: Partial<Record<CoolingMode, string>>;
  };
}

export interface PcDescriptionView {
  description: PcDescription;
  known_cpu: string | null;
  known_groups: { device_id: string; device_type: string; fan_count: number }[];
}

export interface CoolingProfileView {
  profile: CoolingProfile | null;
  active_mode: CoolingMode | null;
  stale: boolean;
  run_active: boolean;
  /** The PC has one pump the test can set and read back. */
  pump_testable?: boolean;
  /** The graphics card's fans can be set for the Sound part. */
  card_testable?: boolean;
  /** A Sound part was stopped that can be gone on with. */
  sound_unfinished?: boolean;
  /** A finished Sound part may still be given its close look. */
  sound_addable?: boolean;
  /** Deleted parts that can still be brought back. */
  deleted?: TuningPart[];
}
