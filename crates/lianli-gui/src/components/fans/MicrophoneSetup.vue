<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useMessage } from "naive-ui";
import { Check, CircleAlert } from "lucide-vue-next";
import { useDaemonStore } from "@/stores/daemon";
import { useTuningStore } from "@/stores/tuning";
import MicrophonePicker from "@/components/fans/MicrophonePicker.vue";
import { invoke } from "@/utils/backendText";
import { useTranslate, type MessageKey } from "@/i18n";
import type { HearingVerdict, MicrophoneMeter, MicrophoneSettings } from "@/types";

const emit = defineEmits<{ close: [] }>();

const METER_MS = 200;
const LEVEL_PAUSE_MS = 300;
/** The bar runs from this level, close to silence, to the loudest the input can take. */
const BAR_FROM_DB = -90;

const VERDICT_KEYS: Record<HearingVerdict, MessageKey> = {
  nothing: "tuning.microphone.hearsNothing",
  almost_nothing: "tuning.microphone.hearsAlmostNothing",
  waiting_for_clap: "tuning.microphone.clap",
  distorted: "tuning.microphone.distorted",
  unsteady: "tuning.microphone.unsteady",
  good: "tuning.microphone.hearsWell",
};

const daemon = useDaemonStore();
const tuning = useTuningStore();
const message = useMessage();
const t = useTranslate();

const settings = ref<MicrophoneSettings | null>(null);
const meter = ref<MicrophoneMeter | null>(null);
const failure = ref("");
let timer: ReturnType<typeof setTimeout> | null = null;
let levelTimer: ReturnType<typeof setTimeout> | null = null;
let open = false;

const verdict = computed(() => meter.value?.hearing.verdict ?? null);
const bar = computed(() => {
  const level = meter.value?.hearing.level_db ?? BAR_FROM_DB;
  return Math.round(Math.min(100, Math.max(0, (100 * (level - BAR_FROM_DB)) / -BAR_FROM_DB)));
});
const overRoom = computed(() => {
  const heard = meter.value?.hearing;
  return heard ? Math.max(0, Math.round(heard.level_db - heard.background_db)) : 0;
});
/** A result says something about the microphone it was made with, and no other. */
const levelText = computed(() => {
  const heard = meter.value?.hearing;
  return heard ? dbfs(heard.level_db) : "";
});
/** The level as it is, and about what a sound meter would read where one was held beside the microphone. */
function dbfs(level: number) {
  const offset = tuning.dbaOffset;
  const text = t("tuning.sound.dbfs", { level: level.toFixed(0) });
  return offset === null ? text : t("tuning.sound.dbfsAndDba", { dbfs: text, dba: (level + offset).toFixed(0) });
}
const meterReading = ref<number | null>(null);
function saveSoundMeter() {
  const found = check.value;
  if (!found || meterReading.value === null) return;
  tuning.soundMeter = {
    microphone: tuning.microphone ?? "",
    level: tuning.checkedLevel,
    offset: meterReading.value - found.full_db,
  };
  meterReading.value = null;
}
/** What the sound meter said holds only while the input records as loudly as it did then. */
const meterStale = computed(() => {
  const level = settings.value?.level_percent;
  const known = tuning.soundMeter?.level;
  return tuning.dbaOffset !== null && level !== undefined && known !== null && known !== undefined && level !== known;
});
const check = computed(() => (tuning.checkedMicrophone === (tuning.microphone ?? "") ? (tuning.status?.sound_check ?? null) : null));
const checkText = computed(() => {
  const found = check.value;
  if (!found) return "";
  if (!found.hears_fans) return t("tuning.microphone.checkFailed");
  if (!found.hears_slow_fans) return t("tuning.microphone.checkFastOnly");
  return t("tuning.microphone.checkPassed");
});

function report(error: unknown) {
  message.error(String(error));
}

async function loadSettings() {
  try {
    settings.value = await invoke<MicrophoneSettings>("microphone_settings", { microphone: tuning.microphone });
    failure.value = "";
  } catch (error) {
    settings.value = null;
    failure.value = String(error);
  }
}

/** Asks again only once the last answer is in, so that a slow one never piles up. */
async function listen() {
  const asked = tuning.microphone;
  try {
    const reading = await invoke<MicrophoneMeter | null>("microphone_meter", { microphone: asked });
    if (asked === tuning.microphone && reading) meter.value = reading;
    if (failure.value) await loadSettings();
  } catch (error) {
    meter.value = null;
    failure.value = String(error);
  }
  if (open) timer = setTimeout(() => void listen(), failure.value ? 1000 : METER_MS);
  // An answer that was under way when the screen closed opened it again.
  else void invoke<void>("microphone_meter_stop").catch(() => undefined);
}

/** The meter starts over, so that the change itself is not taken for a clap. */
async function changed(change: Promise<void>) {
  try {
    await change;
    await invoke<void>("microphone_meter_stop");
    meter.value = null;
  } catch (error) {
    report(error);
  }
  await loadSettings();
}

function unmute() {
  void changed(invoke<void>("microphone_unmute", { microphone: tuning.microphone }));
}

function setLevel(percent: number) {
  const microphone = tuning.microphone;
  if (settings.value) settings.value.level_percent = percent;
  if (levelTimer !== null) clearTimeout(levelTimer);
  levelTimer = setTimeout(() => {
    void changed(invoke<void>("microphone_set_level", { microphone, percent }));
  }, LEVEL_PAUSE_MS);
}

function runCheck() {
  tuning.checkedLevel = settings.value?.level_percent ?? null;
  tuning
    .start({ part: "sound_check", depth: "quick", use_microphone: true, include_gpu: false, include_pump: true }, null)
    .catch(report);
}

watch(
  () => tuning.microphone,
  () => {
    meter.value = null;
    void loadSettings();
  },
);
onMounted(() => {
  open = true;
  void loadSettings();
  void listen();
});
onUnmounted(() => {
  open = false;
  if (timer !== null) clearTimeout(timer);
  void invoke<void>("microphone_meter_stop").catch(() => undefined);
});
</script>

<template>
  <div class="microphone-setup">
    <p class="hint">{{ t("tuning.microphone.intro") }}</p>
    <MicrophonePicker />
    <n-alert v-if="failure" type="error" :show-icon="false">{{ failure }}</n-alert>

    <ol class="checks">
      <li v-if="settings">
        <h3>{{ t("tuning.microphone.windowsTitle") }}</h3>
        <p class="line">
          <component :is="settings.allowed === false ? CircleAlert : Check" :size="16" aria-hidden="true" />
          {{ t(settings.allowed === false ? "tuning.microphone.notAllowed" : "tuning.microphone.allowed") }}
        </p>
        <p class="line">
          <component :is="settings.muted ? CircleAlert : Check" :size="16" aria-hidden="true" />
          {{ t(settings.muted ? "tuning.microphone.muted" : "tuning.microphone.notMuted") }}
          <n-button v-if="settings.muted" size="tiny" @click="unmute">{{ t("tuning.microphone.unmute") }}</n-button>
        </p>
        <div class="line level">
          <span>{{ t("tuning.microphone.level", { percent: settings.level_percent }) }}</span>
          <n-slider
            :value="settings.level_percent"
            :min="0"
            :max="100"
            :tooltip="false"
            :aria-label="t('tuning.microphone.levelLabel')"
            @update:value="setLevel"
          />
        </div>
        <p class="hint">{{ t("tuning.microphone.levelHint") }}</p>
      </li>

      <li v-if="settings && meter">
        <h3>{{ t("tuning.microphone.filterTitle") }}</h3>
        <p class="line">
          <component :is="settings.software_only || !meter.unfiltered ? CircleAlert : Check" :size="16" aria-hidden="true" />
          {{
            t(
              settings.software_only
                ? "tuning.microphone.softwareOnly"
                : meter.unfiltered
                  ? "tuning.microphone.unfiltered"
                  : "tuning.microphone.filtered",
            )
          }}
        </p>
      </li>

      <li>
        <h3>{{ t("tuning.microphone.hearingTitle") }}</h3>
        <div class="line">
          <div class="bar" role="img" :aria-label="t('tuning.microphone.overRoom', { db: overRoom })">
            <div class="fill" :style="{ width: `${bar}%` }"></div>
          </div>
          <span class="over">{{ levelText }}</span>
        </div>
        <p class="hint">{{ t("tuning.microphone.overRoom", { db: overRoom }) }}</p>
        <p class="hint">{{ t("tuning.microphone.dbfsHint") }}</p>
        <p class="line" role="status">
          <component v-if="verdict" :is="verdict === 'good' ? Check : CircleAlert" :size="16" aria-hidden="true" />
          {{ verdict ? t(VERDICT_KEYS[verdict]) : t("tuning.microphone.starting") }}
        </p>
      </li>

      <li>
        <h3>{{ t("tuning.microphone.checkTitle") }}</h3>
        <p class="hint">{{ t("tuning.microphone.checkHint") }}</p>
        <table v-if="check" class="levels">
          <thead>
            <tr>
              <th scope="col">{{ t("tuning.microphone.fansAt") }}</th>
              <th scope="col">{{ t("tuning.microphone.levelColumn") }}</th>
              <th scope="col">{{ t("tuning.microphone.louder") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <th scope="row">{{ t("tuning.microphone.slowestFans") }}</th>
              <td>{{ dbfs(check.slowest_db) }}</td>
              <td>–</td>
            </tr>
            <tr>
              <th scope="row">{{ t("tuning.microphone.slowFans") }}</th>
              <td>{{ dbfs(check.low_db) }}</td>
              <td>{{ t("tuning.microphone.byDb", { db: (check.low_db - check.slowest_db).toFixed(1) }) }}</td>
            </tr>
            <tr>
              <th scope="row">{{ t("tuning.microphone.fullFans") }}</th>
              <td>{{ dbfs(check.full_db) }}</td>
              <td>{{ t("tuning.microphone.byDb", { db: (check.full_db - check.slowest_db).toFixed(1) }) }}</td>
            </tr>
          </tbody>
        </table>
        <p v-if="check" class="line" role="status">
          <component :is="check.hears_fans && check.hears_slow_fans ? Check : CircleAlert" :size="16" aria-hidden="true" />
          {{ checkText }}
        </p>
        <p v-if="check?.unsteady" class="hint">{{ t("tuning.microphone.checkUnsteady") }}</p>
        <n-button round size="small" :disabled="tuning.busy || !daemon.canWrite" @click="runCheck">
          {{ t(check ? "tuning.microphone.checkAgain" : "tuning.microphone.checkRun") }}
        </n-button>
      </li>

      <li>
        <h3>{{ t("tuning.microphone.meterTitle") }}</h3>
        <p class="hint">{{ t("tuning.microphone.meterHint") }}</p>
        <div v-if="check" class="line">
          <label for="tuning-sound-meter">{{ t("tuning.microphone.meterLabel") }}</label>
          <n-input-number
            v-model:value="meterReading"
            :input-props="{ id: 'tuning-sound-meter' }"
            size="small"
            class="reading"
            :min="20"
            :max="110"
            placeholder="dBA"
          />
          <n-button size="small" :disabled="meterReading === null" @click="saveSoundMeter">{{ t("common.save") }}</n-button>
        </div>
        <p v-else-if="tuning.dbaOffset === null" class="hint">{{ t("tuning.microphone.meterNeedsCheck") }}</p>
        <p v-if="meterStale" class="line">
          <CircleAlert :size="16" aria-hidden="true" />
          {{ t("tuning.microphone.meterStale") }}
        </p>
        <p v-else-if="tuning.dbaOffset !== null" class="line">
          <Check :size="16" aria-hidden="true" />
          {{ t("tuning.microphone.meterKnown") }}
          <n-button size="tiny" @click="tuning.soundMeter = null">{{ t("tuning.microphone.meterForget") }}</n-button>
        </p>
      </li>
    </ol>

    <div>
      <n-button round @click="emit('close')">{{ t("common.back") }}</n-button>
    </div>
  </div>
</template>

<style scoped>
.microphone-setup,
.checks,
.checks li {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.checks {
  gap: var(--space-6);
  margin: 0;
  padding: 0;
  list-style: none;
}
.checks li {
  gap: var(--space-2);
  align-items: flex-start;
}
.checks h3 {
  margin: 0;
  font-size: var(--font-size-md, 1rem);
}
.line,
.hint {
  margin: 0;
}
.line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2);
}
.level {
  width: 420px;
  max-width: 100%;
  flex-wrap: nowrap;
}
.level span {
  white-space: nowrap;
}
.bar {
  width: 280px;
  max-width: 100%;
  height: 10px;
  border-radius: 5px;
  background: var(--border);
  overflow: hidden;
}
.fill {
  height: 100%;
  background: var(--accent);
  transition: width 0.15s linear;
}
.over {
  font-variant-numeric: tabular-nums;
  color: var(--text-secondary);
}
.reading {
  width: 130px;
}
.levels {
  border-collapse: collapse;
  font-variant-numeric: tabular-nums;
}
.levels th,
.levels td {
  padding: var(--space-1) var(--space-3) var(--space-1) 0;
  text-align: left;
  font-weight: 400;
}
.levels thead th {
  color: var(--text-secondary);
}
</style>
