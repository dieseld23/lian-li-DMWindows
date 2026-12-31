import { defineStore } from "pinia";
import { computed, ref, watch as watchRef } from "vue";
import { invoke } from "@/utils/backendText";
import { readStoredJson, writeStoredJson } from "@/utils/storedPreference";
import { useIpc } from "@/composables/useIpc";
import { useConfigStore } from "@/stores/config";
import type {
  CoolingMode,
  CoolingProfileView,
  ImportedSet,
  PcDescription,
  PcDescriptionView,
  SoundPictures,
  TuningAction,
  TuningOptions,
  TuningPart,
  TuningSchedule,
  TuningSchedulePlan,
  TuningStatus,
} from "@/types";

const POLL_MS = 1000;
const MICROPHONE_KEY = "lianli-linux.tuning.microphone";
const SOUND_METER_KEY = "lianli-linux.tuning.soundMeter";

/** How far a sound meter reads above the microphone. It holds for one microphone at one level. */
interface SoundMeter {
  microphone: string;
  level: number | null;
  offset: number;
}

function storedSoundMeter(): SoundMeter | null {
  const stored = readStoredJson(SOUND_METER_KEY) as Partial<SoundMeter> | null;
  return stored && typeof stored.offset === "number" && typeof stored.microphone === "string"
    ? { microphone: stored.microphone, level: stored.level ?? null, offset: stored.offset }
    : null;
}

function storedMicrophone(): string | null {
  const stored = readStoredJson(MICROPHONE_KEY);
  return typeof stored === "string" ? stored : null;
}

export const useTuningStore = defineStore("tuning", () => {
  const ipc = useIpc();
  const config = useConfigStore();

  const status = ref<TuningStatus | null>(null);
  const view = ref<CoolingProfileView | null>(null);
  const microphoneAvailable = ref(false);
  const scheduleAvailable = ref(false);
  const microphones = ref<string[]>([]);
  /** The input the user chose, or null for the one Windows uses by default. */
  const microphone = ref<string | null>(storedMicrophone());
  watchRef(microphone, (chosen) => writeStoredJson(MICROPHONE_KEY, chosen));
  /** The input the last fan check was made with; empty for the default one, null before any. */
  const checkedMicrophone = ref<string | null>(null);
  /** The microphone's level when the last fan check began. */
  const checkedLevel = ref<number | null>(null);
  const soundMeter = ref<SoundMeter | null>(storedSoundMeter());
  watchRef(soundMeter, (meter) => writeStoredJson(SOUND_METER_KEY, meter));
  /** Adds to a level in dBFS to give about dBA; null while no sound meter was held beside this microphone. */
  const dbaOffset = computed(() => {
    const meter = soundMeter.value;
    return meter && meter.microphone === (microphone.value ?? "") ? meter.offset : null;
  });
  const busy = ref(false);
  /** What the daemon says a run with the chosen options would take; null until it has answered. */
  const estimateSeconds = ref<number | null>(null);
  const cancelling = ref(false);
  /** The part this app started last, whose room temperature is still to be read at its end. */
  const lastPart = ref<TuningPart | null>(null);
  /** The part this app started last, whatever it was. */
  const startedPart = ref<TuningPart | null>(null);
  const schedule = ref<TuningSchedule | null>(null);
  let timer: ReturnType<typeof setInterval> | null = null;
  let estimateAsked = 0;

  const running = computed(() => status.value?.state === "running");

  async function estimate(options: TuningOptions) {
    return ipc
      .request<{ seconds: number }>("EstimateTuning", { options })
      .then((reply) => reply.seconds)
      .catch(() => null);
  }

  async function refreshEstimate(options: TuningOptions) {
    const asked = ++estimateAsked;
    const seconds = await estimate(options);
    if (asked === estimateAsked) estimateSeconds.value = seconds;
  }

  async function refreshProfile() {
    view.value = await ipc.request<CoolingProfileView>("GetCoolingProfile");
  }

  async function refreshStatus() {
    const wasRunning = running.value;
    status.value = await ipc.request<TuningStatus>("GetTuningStatus");
    if (!running.value) cancelling.value = false;
    if (wasRunning && !running.value) await refreshProfile();
  }

  async function refreshSchedule() {
    schedule.value = await invoke<TuningSchedule | null>("tuning_schedule_view");
    const now = schedule.value?.entries.find((entry) => entry.state === "running");
    if (!now || running.value) return;
    startedPart.value = now.part;
    lastPart.value = null;
    await refreshStatus();
  }

  async function setSchedule(plan: TuningSchedulePlan) {
    await invoke<void>("tuning_schedule_set", { plan });
    await refreshSchedule();
  }

  async function clearSchedule() {
    await invoke<void>("tuning_schedule_clear");
    await refreshSchedule();
  }

  async function scanMicrophones() {
    microphoneAvailable.value = await invoke<boolean>("tuning_microphone_available");
    scheduleAvailable.value = await invoke<boolean>("tuning_schedule_available");
    microphones.value = await invoke<string[]>("tuning_microphones");
    if (microphone.value && !microphones.value.includes(microphone.value)) microphone.value = null;
  }

  async function refresh() {
    await scanMicrophones();
    await Promise.all([refreshStatus(), refreshProfile(), refreshSchedule()]);
  }

  function watch() {
    if (timer !== null) return;
    timer = setInterval(() => {
      if (running.value) void refreshStatus().catch(() => undefined);
      if (schedule.value && !schedule.value.over) void refreshSchedule().catch(() => undefined);
    }, POLL_MS);
  }

  function unwatch() {
    if (timer !== null) clearInterval(timer);
    timer = null;
  }

  async function noteRoom(part: TuningPart, moment: "start" | "end", celsius: number | null) {
    await ipc.request("NoteRoomTemperature", { part, moment, celsius });
  }

  async function start(options: TuningOptions, roomCelsius: number | null) {
    busy.value = true;
    try {
      const asksForRoom = options.part === "fans_cpu" || options.part === "pump" || options.part === "game";
      if (asksForRoom) await noteRoom(options.part, "start", roomCelsius);
      startedPart.value = options.part;
      lastPart.value = asksForRoom ? options.part : null;
      if (options.part === "sound_check") checkedMicrophone.value = microphone.value ?? "";
      await invoke<number>("tuning_start", { options, microphone: microphone.value });
      await refreshStatus();
    } finally {
      busy.value = false;
    }
  }

  async function cancel() {
    cancelling.value = true;
    try {
      await invoke<void>("tuning_cancel");
    } catch (error) {
      cancelling.value = false;
      throw error;
    }
    await refreshStatus();
  }

  async function act(action: TuningAction) {
    await invoke<void>("tuning_action", { action });
  }

  async function applyMode(mode: CoolingMode) {
    busy.value = true;
    try {
      await ipc.request("ApplyCoolingMode", { mode });
      await config.load();
      await refreshProfile();
    } finally {
      busy.value = false;
    }
  }

  async function loadDescription() {
    return ipc.request<PcDescriptionView>("GetPcDescription");
  }

  async function loadPictures() {
    return ipc.request<SoundPictures>("GetSoundPictures");
  }

  async function saveDescription(description: PcDescription) {
    await ipc.request("SetPcDescription", { description });
    await refreshProfile().catch(() => undefined);
  }

  async function checkAnswer(text: string) {
    return ipc.request<ImportedSet>("CheckCoolingAnswer", { text });
  }

  async function importAnswer(text: string) {
    await ipc.request("ImportCoolingAnswer", { text });
    await refreshProfile();
  }

  /** Deletes the results of one test, or of all of them, with the recordings that belong to them. */
  async function forget(part: TuningPart | null) {
    busy.value = true;
    try {
      await ipc.request("ForgetTuning", { part });
      if (part === null || part === "sound") await invoke("tuning_recordings_delete");
    } finally {
      busy.value = false;
      await refreshProfile();
    }
  }

  async function bringBack() {
    busy.value = true;
    try {
      await ipc.request("BringBackTuning");
    } finally {
      busy.value = false;
      await refreshProfile();
    }
  }

  async function dropImported() {
    await ipc.request("DropImportedModes");
    await refreshProfile();
  }

  return {
    loadPictures,
    loadDescription,
    saveDescription,
    checkAnswer,
    importAnswer,
    dropImported,
    forget,
    bringBack,
    status,
    view,
    microphoneAvailable,
    scheduleAvailable,
    microphones,
    microphone,
    checkedMicrophone,
    soundMeter,
    dbaOffset,
    busy,
    running,
    estimateSeconds,
    cancelling,
    lastPart,
    startedPart,
    checkedLevel,
    noteRoom,
    schedule,
    setSchedule,
    clearSchedule,
    estimate,
    refresh,
    scanMicrophones,
    refreshStatus,
    refreshProfile,
    refreshEstimate,
    watch,
    unwatch,
    start,
    cancel,
    act,
    applyMode,
  };
});
