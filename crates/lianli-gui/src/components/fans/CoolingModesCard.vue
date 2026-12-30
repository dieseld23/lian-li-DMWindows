<script setup lang="ts">
import { computed, h, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useDialog, useMessage } from "naive-ui";
import { useConfigStore } from "@/stores/config";
import { useDaemonStore } from "@/stores/daemon";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useDevicesStore } from "@/stores/devices";
import { useLanguageStore } from "@/stores/language";
import { useTuningStore } from "@/stores/tuning";
import SegmentedControl from "@/components/common/SegmentedControl.vue";
import DeletedTests from "@/components/fans/DeletedTests.vue";
import SoundDetail from "@/components/fans/SoundDetail.vue";
import FindingsWindow from "@/components/fans/FindingsWindow.vue";
import ImportAnswer from "@/components/fans/ImportAnswer.vue";
import MicrophonePicker from "@/components/fans/MicrophonePicker.vue";
import MicrophoneSetup from "@/components/fans/MicrophoneSetup.vue";
import PcDescriptionForm from "@/components/fans/PcDescriptionForm.vue";
import ScheduleForm from "@/components/fans/ScheduleForm.vue";
import ScheduleStatus from "@/components/fans/ScheduleStatus.vue";
import { MODES, MODE_KEYS, PART_NAME_KEYS } from "@/components/fans/coolingModes";
import { SENSORS, useTuningText } from "@/components/fans/tuningText";
import { invoke } from "@/utils/backendText";
import { useTranslate, type MessageKey } from "@/i18n";
import type {
  CoolingMode,
  TempSensor,
  TuningFocus,
  TuningLeftOut,
  TuningOptions,
  TuningPart,
  TuningPhase,
  TuningPrompt,
} from "@/types";

const CAPABILITY = "cooling_tuning";
const QUICK_CAPABILITY = "quick_calibration";
const MODES_CAPABILITY = "mode_check";

const config = useConfigStore();
const daemon = useDaemonStore();
const names = useDeviceNamesStore();
const { sensorLabel, localized } = useTuningText();
const devices = useDevicesStore();
const language = useLanguageStore();
const tuning = useTuningStore();
const dialog = useDialog();
const message = useMessage();
const t = useTranslate();

const PHASE_KEYS: Record<TuningPhase, MessageKey> = {
  preflight: "tuning.phase.preflight",
  baseline: "tuning.phase.baseline",
  minimum_speed: "tuning.phase.minimumSpeed",
  idle_minimum: "tuning.phase.idleMinimum",
  sweep: "tuning.phase.sweep",
  cpu_heat: "tuning.phase.cpuHeat",
  burst: "tuning.phase.burst",
  settle: "tuning.phase.settle",
  gpu_heat: "tuning.phase.gpuHeat",
  soak: "tuning.phase.soak",
  pump: "tuning.phase.pump",
  sound: "tuning.phase.sound",
  modes: "tuning.phase.modes",
  cooldown: "tuning.phase.cooldown",
};
const LEFT_OUT_KEYS: Record<TuningLeftOut, MessageKey> = {
  airflow_balance: "tuning.leftOut.airflowBalance",
  ladder_middle: "tuning.leftOut.ladderMiddle",
};
const PROMPT_KEYS: Record<TuningPrompt, MessageKey> = {
  idle_busy: "tuning.prompt.idleBusy",
  start_gpu_load: "tuning.prompt.startGpuLoad",
  resume_gpu_load: "tuning.prompt.resumeGpuLoad",
  stop_gpu_load: "tuning.prompt.stopGpuLoad",
};
const MODE_HINT_KEYS: Record<CoolingMode, MessageKey> = {
  quiet: "tuning.mode.quietHint",
  normal: "tuning.mode.normalHint",
  gaming: "tuning.mode.gamingHint",
  performance: "tuning.mode.performanceHint",
  full: "tuning.mode.fullHint",
};
const PART_HINT_KEYS: Record<TuningPart, MessageKey> = {
  quick: "tuning.card.partQuickHint",
  fans_cpu: "tuning.card.partFansCpuHint",
  pump: "tuning.card.partPumpHint",
  sound: "tuning.card.partSoundHint",
  game: "tuning.card.partGameHint",
  modes: "tuning.card.partModesHint",
  sound_check: "tuning.microphone.checkHint",
};
const PART_CONFIRM_KEYS: Record<TuningPart, MessageKey> = {
  quick: "tuning.confirm.contentQuick",
  fans_cpu: "tuning.confirm.content",
  pump: "tuning.confirm.contentPump",
  sound: "tuning.confirm.contentSound",
  game: "tuning.confirm.contentGame",
  modes: "tuning.confirm.contentModes",
  sound_check: "tuning.confirm.contentSound",
};



const part = ref<TuningPart>("fans_cpu");
/** The quick calibration and the trial of the modes listen for themselves. The other parts leave that to the Sound part. */
const listenQuickly = ref(true);
/** Off until asked for: it takes the card's fans over for a minute. */
const includeCard = ref(false);
const enhanced = ref(false);
const roomStart = ref<number | null>(null);
const roomEnd = ref<number | null>(null);
const panel = ref<"test" | "describe" | "import" | "microphone" | "schedule" | null>(null);
const exporting = ref(false);

const supported = computed(() => daemon.connected && (daemon.info?.capabilities ?? []).includes(CAPABILITY));
const offersQuick = computed(() => (daemon.info?.capabilities ?? []).includes(QUICK_CAPABILITY));
const offersModes = computed(() => offered.value.length > 0 && (daemon.info?.capabilities ?? []).includes(MODES_CAPABILITY));
const mayListen = computed(() => part.value === "quick" || part.value === "modes");
const status = computed(() => tuning.status);
const profile = computed(() => tuning.view?.profile ?? null);
const options = computed<TuningOptions>(() => ({
  part: part.value,
  depth: "quick",
  use_microphone: tuning.microphoneAvailable && (part.value === "sound" || (mayListen.value && listenQuickly.value)),
  include_gpu: part.value === "game",
  include_pump: true,
  include_card: part.value === "sound" && includeCard.value && (tuning.view?.card_testable ?? false),
  enhanced: part.value === "sound" && enhanced.value,
}));
const finishedPart = computed(() => (status.value?.state === "finished" ? tuning.lastPart : null));
const minutes = computed(() => {
  const seconds = tuning.estimateSeconds;
  return seconds === null ? null : Math.max(1, Math.round(seconds / 60));
});
// From the press of Cancel, or from the moment the daemon gives a run up:
// the fans run at full speed for a minute before the run reads as ended.
const stopping = computed(() => tuning.running && (tuning.cancelling || Boolean(status.value?.error)));
const cancelled = computed(
  () => tuning.cancelling || status.value?.error_ui?.key === "daemon.tuning.abort.cancelled",
);
const stoppingReason = computed(() => {
  const current = status.value;
  return current?.error && !cancelled.value ? localized(current.error, current.error_ui) : "";
});

const partOptions = computed(() => [
  ...(offersQuick.value ? [{ value: "quick" as const, label: t("tuning.card.partQuick") }] : []),
  ...(tuning.microphoneAvailable ? [{ value: "sound" as const, label: t("tuning.card.partSound") }] : []),
  { value: "fans_cpu" as const, label: t("tuning.card.partFansCpu") },
  ...(tuning.view?.pump_testable ? [{ value: "pump" as const, label: t("tuning.card.partPump") }] : []),
  ...(offersModes.value ? [{ value: "modes" as const, label: t("tuning.card.partModes") }] : []),
  { value: "game" as const, label: t("tuning.card.partGame") },
]);
const imported = computed(() => profile.value?.imported ?? null);
const offered = computed(() => (imported.value?.modes.length ? imported.value.modes : (profile.value?.modes ?? [])));
const modeOptions = computed(() =>
  MODES.filter((mode) => offered.value.some((plan) => plan.mode === mode)).map((mode) => ({
    value: mode,
    label: t(MODE_KEYS[mode]),
  })),
);

const progress = computed(() => {
  const current = status.value;
  if (!current || current.step_count === 0) return 0;
  return Math.round((100 * (current.step - 1)) / current.step_count);
});
const remainingMinutes = computed(() => {
  const seconds = status.value?.eta_seconds;
  return seconds === null || seconds === undefined ? null : Math.max(1, Math.round(seconds / 60));
});
/** Seconds until the fans leave full speed and the saved settings return. */
const coolingSeconds = computed(() => {
  const current = status.value;
  const seconds = current?.phase === "cooldown" ? current.eta_seconds : null;
  return seconds === null || seconds === undefined ? null : Math.ceil(seconds);
});
const coolingText = computed(() => {
  const seconds = coolingSeconds.value;
  if (seconds === null) return null;
  const goal = status.value?.cooling;
  const current = status.value?.readings;
  const value = goal && current ? { cpu: current.cpu_c, liquid: current.liquid_c, gpu: current.gpu_c }[goal.sensor] : null;
  if (!goal || value === null) return t("tuning.running.cooling", { seconds });
  return t("tuning.running.coolingUntil", {
    sensor: sensorLabel(goal.sensor, current?.liquid_estimated ?? false),
    value: Math.ceil(value),
    goal: Math.floor(goal.goal_c),
    seconds,
  });
});
function groupLabel(id: string) {
  const known = profile.value?.groups.find((group) => group.device_id === id);
  return names.label(id, known?.name ?? devices.byId(id)?.name ?? id);
}
function focusText(focus: TuningFocus) {
  switch (focus.kind) {
    case "quiet":
      return t("tuning.doing.quiet");
    case "everything":
      return t("tuning.doing.everything");
    case "group":
      return t("tuning.doing.group", { group: groupLabel(focus.device_id) });
    case "ramp":
      return t("tuning.doing.ramp", { group: groupLabel(focus.device_id) });
    case "fan":
      return t("tuning.doing.fan", { group: groupLabel(focus.device_id), number: focus.fan + 1 });
    case "pair":
      return t("tuning.doing.pair", { first: groupLabel(focus.first), second: groupLabel(focus.second) });
    case "pump":
      return t("tuning.doing.pump");
    case "fans_and_pump":
      return t("tuning.doing.fansAndPump");
    case "card":
      return t("tuning.doing.card");
    case "mode":
      return t("tuning.doing.mode", { mode: t(MODE_KEYS[focus.mode]), celsius: focus.cpu_c });
    case "trial":
      return t(focus.load === "full" ? "tuning.doing.trialFull" : "tuning.doing.trialMedium", { mode: t(MODE_KEYS[focus.mode]) });
  }
}
const doingText = computed(() => {
  const focus = status.value?.focus;
  if (!focus) return null;
  return t(status.value?.again ? "tuning.doing.nowAgain" : "tuning.doing.now", { focus: focusText(focus) });
});
const speedTexts = computed(() => {
  const speeds = status.value?.speeds;
  if (!speeds) return [];
  const fans = Object.entries(speeds.fans).map(([id, percent]) => t("tuning.doing.speed", { name: groupLabel(id), percent }));
  const pump = speeds.pump ?? null;
  if (pump !== null) fans.push(pump === 0 ? t("tuning.doing.pumpSlowest") : t("tuning.doing.pumpAt", { percent: pump }));
  if (typeof speeds.card === "number") fans.push(t("tuning.doing.cardAt", { percent: speeds.card }));
  return fans;
});
const runningTitle = computed(() =>
  tuning.startedPart ? t("tuning.running.named", { part: t(PART_NAME_KEYS[tuning.startedPart]) }) : t("tuning.running.title"),
);
const readings = computed(() => {
  const current = status.value?.readings;
  if (!current) return [];
  const values: Record<TempSensor, number | null> = { cpu: current.cpu_c, liquid: current.liquid_c, gpu: current.gpu_c };
  const busy: Partial<Record<TempSensor, number | null>> = { cpu: current.cpu_percent, gpu: current.gpu_percent };
  const estimated = current.liquid_estimated ?? false;
  return SENSORS.flatMap((sensor) => {
    const value = values[sensor];
    if (value === null) return [];
    const reading = { sensor: sensorLabel(sensor, estimated), value: value.toFixed(1) };
    const percent = busy[sensor];
    return [typeof percent === "number" ? t("tuning.running.readingBusy", { ...reading, percent: percent.toFixed(0) }) : t("tuning.running.reading", reading)];
  });
});
const calibrated = computed(() => {
  const saved = profile.value;
  if (!saved) return "";
  const date = new Date(saved.created_unix * 1000).toLocaleDateString(language.locale);
  const quickly = saved.findings.some((finding) => finding.code === "quickOnly");
  return t(quickly ? "tuning.results.calibratedQuick" : "tuning.results.calibratedFull", { date });
});


const findingsShown = ref(false);
/** The run whose findings were looked at. */
const readRun = ref<number | null>(null);
const unread = computed(() => {
  const current = status.value;
  const measured = tuning.startedPart !== null && tuning.startedPart !== "sound_check";
  return current?.state === "finished" && measured && readRun.value !== current.run_id;
});
function showFindings() {
  readRun.value = status.value?.run_id ?? null;
  findingsShown.value = true;
}

const abortText = computed(() => {
  const current = status.value;
  const text = current?.state === "aborted" && current.error ? localized(current.error, current.error_ui) : "";
  return text && tuning.startedPart === "sound" && tuning.view?.sound_unfinished ? t("tuning.card.soundStopped", { reason: text }) : text;
});

function report(error: unknown) {
  message.error(String(error));
}

function confirmText() {
  if (minutes.value === null) return t("tuning.confirm.contentUnknownLength");
  return t(PART_CONFIRM_KEYS[part.value], { minutes: minutes.value });
}

function saveRoomEnd() {
  const finished = finishedPart.value;
  if (!finished) return;
  tuning
    .noteRoom(finished, "end", roomEnd.value)
    .then(() => {
      tuning.lastPart = null;
      roomEnd.value = null;
    })
    .catch(report);
}

function confirmRun() {
  dialog.warning({
    title: t("tuning.confirm.title", { part: t(PART_NAME_KEYS[part.value]) }),
    content: () => [
      h("p", confirmText()),
      options.value.enhanced ? h("p", t("tuning.confirm.enhanced")) : null,
      options.value.include_card ? h("p", t("tuning.confirm.withCard")) : null,
    ],
    positiveText: t("tuning.confirm.start"),
    negativeText: t("common.cancel"),
    onPositiveClick: () => {
      panel.value = null;
      tuning.start(options.value, roomStart.value).catch(report);
    },
  });
}

async function exportForAi() {
  exporting.value = true;
  try {
    const stamp = new Date().toLocaleDateString("sv-SE");
    const folder = await invoke<string | null>("tuning_export", { title: t("tuning.steps.exportTitle"), stamp });
    if (folder) {
      dialog.success({
        title: t("tuning.steps.exported"),
        content: t("tuning.steps.exportedText", { folder }),
        positiveText: t("tuning.steps.exportedOk"),
      });
    }
  } catch (error) {
    report(error);
  } finally {
    exporting.value = false;
  }
}

function chooseMode(mode: CoolingMode) {
  if (mode === tuning.view?.active_mode) return;
  if (config.dirty) {
    message.warning(t("tuning.mode.unsaved"));
    return;
  }
  tuning.applyMode(mode).catch(report);
}

watch(
  supported,
  (available) => {
    if (available) tuning.refresh().catch(report);
  },
  { immediate: true },
);
watch(
  [supported, options, () => tuning.running],
  ([available, chosen, busy]) => {
    if (available && !busy) void tuning.refreshEstimate(chosen);
  },
  { immediate: true },
);
/** Its screens differ much in height, so a new one could start above what is in view. */
const card = ref<HTMLElement | null>(null);
watch([panel, () => tuning.running], () => {
  void nextTick(() => {
    const top = card.value?.getBoundingClientRect().top;
    if (top !== undefined && top < 0) card.value?.scrollIntoView({ block: "start" });
  });
});
onMounted(() => tuning.watch());
onUnmounted(() => tuning.unwatch());
</script>

<template>
  <section v-if="supported" ref="card" class="card section cooling-modes">
    <div class="section-head">
      <h2 class="section-title">
        {{ t("tuning.card.title") }}
        <n-tag size="small" round :bordered="false">{{ t("tuning.card.experimental") }}</n-tag>
      </h2>
    </div>

    <n-alert v-if="status?.card_stuck" type="error" :show-icon="false">{{ t("tuning.card.cardStuck") }}</n-alert>

    <ScheduleStatus v-if="panel === null || tuning.running" />

    <template v-if="stopping">
      <p class="phase">
        <strong>{{ t(cancelled ? "tuning.running.cancelling" : "tuning.running.stopping") }}</strong>
        <span v-if="status?.phase === 'cooldown'">{{ t("tuning.phase.cooldown") }}</span>
      </p>
      <p v-if="stoppingReason" class="muted">{{ stoppingReason }}</p>
      <p v-if="coolingText" class="countdown" role="timer">{{ coolingText }}</p>
      <p v-else class="muted">{{ t("tuning.running.stoppingHint") }}</p>
    </template>

    <template v-else-if="tuning.running && status">
      <p class="phase">
        <strong>{{ runningTitle }}</strong>
        <span v-if="status.phase">{{ t(PHASE_KEYS[status.phase]) }}</span>
      </p>
      <p v-if="coolingText" class="countdown" role="timer">{{ coolingText }}</p>
      <p v-if="doingText" class="doing">{{ doingText }}</p>
      <p v-if="speedTexts.length" class="muted run-line">
        <span v-for="speed in speedTexts" :key="speed">{{ speed }}</span>
      </p>
      <n-progress type="line" :percentage="progress" :show-indicator="false" />
      <p class="muted run-line">
        <span>{{ t("tuning.running.step", { step: status.step, count: status.step_count }) }}</span>
        <span v-if="remainingMinutes !== null && coolingSeconds === null">{{ t("tuning.running.remaining", { minutes: remainingMinutes }) }}</span>
        <span v-for="reading in readings" :key="reading">{{ reading }}</span>
        <span v-if="status.wants_cpu_load">{{ t("tuning.running.loadRunning") }}</span>
        <span v-if="status.listen">{{ t("tuning.running.listening") }}</span>
      </p>
      <p v-for="missing in status.left_out ?? []" :key="missing" class="hint">{{ t(LEFT_OUT_KEYS[missing]) }}</p>
      <n-alert v-if="status.prompt" type="info" :show-icon="false">
        <p class="prompt-text">{{ t(PROMPT_KEYS[status.prompt]) }}</p>
        <n-button v-if="status.prompt === 'idle_busy'" size="small" @click="tuning.act('continue').catch(report)">
          {{ t("tuning.prompt.continue") }}
        </n-button>
        <n-button
          v-if="status.prompt === 'start_gpu_load' || status.prompt === 'resume_gpu_load'"
          size="small"
          @click="tuning.act('skip_phase').catch(report)"
        >
          {{ t("tuning.prompt.skip") }}
        </n-button>
      </n-alert>
      <div>
        <n-button round size="small" type="error" ghost @click="tuning.cancel().catch(report)">
          {{ t("tuning.running.cancel") }}
        </n-button>
      </div>
    </template>

    <template v-else>
      <n-alert v-if="abortText" type="error" :show-icon="false">{{ abortText }}</n-alert>
      <div v-if="finishedPart" class="setup">
        <label class="muted" for="tuning-room-end">{{ t("tuning.card.roomEnd") }}</label>
        <n-input-number
          v-model:value="roomEnd"
          :input-props="{ id: 'tuning-room-end' }"
          size="small"
          class="room"
          :min="-20"
          :max="60"
          :placeholder="t('tuning.card.roomPlaceholder')"
        />
        <n-button size="small" :disabled="roomEnd === null" @click="saveRoomEnd">{{ t("tuning.card.roomSave") }}</n-button>
      </div>

      <PcDescriptionForm v-if="panel === 'describe'" @close="panel = null" />
      <ImportAnswer v-else-if="panel === 'import'" @close="panel = null" />
      <MicrophoneSetup v-else-if="panel === 'microphone'" @close="panel = 'test'" />
      <ScheduleForm v-else-if="panel === 'schedule'" @close="panel = null" />

      <template v-else-if="panel === null">
        <template v-if="profile">
        <div class="mode-row">
          <SegmentedControl
            :model-value="tuning.view?.active_mode ?? null"
            :options="modeOptions"
            :label="t('tuning.mode.label')"
            :disabled="tuning.busy"
            @update:model-value="chooseMode"
          />
        </div>
        <p v-if="!tuning.view?.active_mode" class="hint">{{ t("tuning.mode.custom") }}</p>
        <div v-if="imported" class="setup">
          <span class="hint">{{ imported.title ? t("tuning.import.from", { title: imported.title }) : t("tuning.import.fromUntitled") }}</span>
          <n-button size="tiny" round :disabled="tuning.busy" @click="tuning.dropImported().catch(report)">
            {{ t("tuning.import.drop") }}
          </n-button>
        </div>
        <p v-if="tuning.view?.active_mode" class="hint">{{ t(MODE_HINT_KEYS[tuning.view.active_mode]) }}</p>
        <n-alert v-if="tuning.view?.stale" type="warning" :show-icon="false">{{ t("tuning.results.stale") }}</n-alert>

        <div class="setup">
          <n-button round size="small" :type="unread ? 'primary' : 'default'" @click="showFindings">{{ t("tuning.results.findings") }}</n-button>
          <span class="hint">{{ unread ? t("tuning.findings.ready") : calibrated }}</span>
        </div>
        </template>
        <template v-else>
          <p class="muted">
            {{ t(status?.state === "finished" && tuning.startedPart === "sound" ? "tuning.card.soundAlone" : "tuning.card.intro") }}
          </p>
          <DeletedTests />
        </template>

        <ol class="steps">
          <li>
            <n-button round size="small" :type="profile ? 'default' : 'primary'" @click="panel = 'test'">{{ t("tuning.steps.test") }}</n-button>
            <span class="hint">{{ t("tuning.steps.testHint") }}</span>
          </li>
          <li>
            <n-button round size="small" @click="panel = 'describe'">{{ t("tuning.steps.describe") }}</n-button>
            <span class="hint">{{ t("tuning.steps.describeHint") }}</span>
          </li>
          <li>
            <n-button round size="small" :disabled="!profile" :loading="exporting" @click="exportForAi">{{ t("tuning.steps.export") }}</n-button>
            <span class="hint">{{ t("tuning.steps.exportHint") }}</span>
          </li>
          <li>
            <n-button round size="small" :disabled="!profile" @click="panel = 'import'">{{ t("tuning.steps.import") }}</n-button>
            <span class="hint">{{ t("tuning.steps.importHint") }}</span>
          </li>
        </ol>
      </template>

      <template v-else>
        <div class="setup">
          <SegmentedControl v-model="part" :options="partOptions" :label="t('tuning.card.partLabel')" size="small" />
          <span v-if="minutes !== null" class="hint">{{ t("tuning.card.duration", { minutes }) }}</span>
        </div>
        <p class="hint">{{ t(PART_HINT_KEYS[part]) }}</p>
        <div v-if="part !== 'sound' && !mayListen" class="setup">
          <label class="muted" for="tuning-room-start">{{ t("tuning.card.roomStart") }}</label>
          <n-input-number
            v-model:value="roomStart"
            :input-props="{ id: 'tuning-room-start' }"
            size="small"
            class="room"
            :min="-20"
            :max="60"
            :placeholder="t('tuning.card.roomPlaceholder')"
          />
        </div>
        <template v-if="tuning.microphoneAvailable && (mayListen || part === 'sound')">
          <template v-if="mayListen">
            <n-checkbox v-model:checked="listenQuickly">{{ t("tuning.card.useMicrophone") }}</n-checkbox>
            <p class="hint option-hint">{{ t(part === "quick" ? "tuning.card.useMicrophoneQuickHint" : "tuning.card.useMicrophoneModesHint") }}</p>
          </template>
          <MicrophonePicker v-if="part === 'sound' || listenQuickly" :class="{ 'option-indent': mayListen }">
            <n-button size="small" @click="panel = 'microphone'">{{ t("tuning.card.microphoneSetup") }}</n-button>
          </MicrophonePicker>
        </template>
        <SoundDetail v-if="part === 'sound'" v-model="enhanced" />
        <template v-if="part === 'sound' && tuning.view?.card_testable">
          <n-checkbox v-model:checked="includeCard">{{ t("tuning.card.includeCard") }}</n-checkbox>
          <p class="hint option-hint">{{ t("tuning.card.includeCardHint") }}</p>
        </template>
        <p v-if="part === 'sound' && tuning.view?.sound_unfinished" class="hint">{{ t("tuning.card.soundGoesOn") }}</p>
        <div class="setup">
          <n-button round type="primary" :disabled="tuning.busy || !daemon.canWrite" @click="confirmRun">
            {{ t("tuning.card.run", { part: t(PART_NAME_KEYS[part]) }) }}
          </n-button>
          <n-button v-if="tuning.scheduleAvailable" round :disabled="tuning.busy || !daemon.canWrite" @click="panel = 'schedule'">{{ t("tuning.schedule.open") }}</n-button>
          <n-button round quaternary @click="panel = null">{{ t("common.cancel") }}</n-button>
        </div>
      </template>
    </template>
    <FindingsWindow v-if="profile" v-model:show="findingsShown" :profile="profile" />
  </section>
</template>

<style scoped>
.doing {
  margin: 0;
}
.countdown {
  margin: 0;
  font-variant-numeric: tabular-nums;
}
.cooling-modes {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.cooling-modes {
  scroll-margin-top: var(--space-4);
}
.section-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--space-2);
}
.section-head .section-title {
  margin: 0;
}
.phase,
.run-line,
.calibrated,
.setup,
.mode-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-3);
  margin: 0;
}
.room {
  width: 150px;
}
.option-indent {
  margin-left: var(--space-6);
}
.steps {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  margin: 0;
  padding: 0;
  list-style: none;
}
.steps li {
  display: grid;
  grid-template-columns: minmax(170px, max-content) 1fr;
  align-items: center;
  gap: var(--space-3);
}
.prompt-text {
  margin: 0 0 var(--space-2);
}
.option-hint {
  margin: calc(-1 * var(--space-2)) 0 0 var(--space-6);
}
</style>
