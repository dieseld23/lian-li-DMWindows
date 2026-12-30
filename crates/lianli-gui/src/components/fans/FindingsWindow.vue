<script setup lang="ts">
import { computed, h, ref, watch } from "vue";
import { useDialog, useMessage } from "naive-ui";
import { Trash2 } from "lucide-vue-next";
import SegmentedControl from "@/components/common/SegmentedControl.vue";
import DeletedTests from "@/components/fans/DeletedTests.vue";
import ImportNotes from "@/components/fans/ImportNotes.vue";
import ModeChecks from "@/components/fans/ModeChecks.vue";
import SoundResults from "@/components/fans/SoundResults.vue";
import { MODES, MODE_KEYS, PART_NAME_KEYS } from "@/components/fans/coolingModes";
import { SENSORS, useTuningText } from "@/components/fans/tuningText";
import { useDaemonStore } from "@/stores/daemon";
import { useLanguageStore } from "@/stores/language";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate, type MessageKey } from "@/i18n";
import type { CoolingFinding, CoolingMode, CoolingProfile, CoolingScenario, TuningPart } from "@/types";

type Tab = "findings" | "expected" | "sound";

const props = defineProps<{ profile: CoolingProfile }>();
const show = defineModel<boolean>("show", { required: true });

const daemon = useDaemonStore();
const dialog = useDialog();
const message = useMessage();
const language = useLanguageStore();
const tuning = useTuningStore();
const { sensorLabel, localized } = useTuningText();
const t = useTranslate();

const SCENARIO_KEYS: Record<CoolingScenario, MessageKey> = {
  idle: "tuning.scenario.idle",
  light: "tuning.scenario.light",
  cpu_heavy: "tuning.scenario.cpuHeavy",
  gaming: "tuning.scenario.gaming",
  gaming_busy_cpu: "tuning.scenario.gamingBusyCpu",
};
const CHECK_UP_FINDINGS = ["coolsWorse", "coolsTheSame", "hotSinceFullTest", "fanDead", "fansStopLow", "loadUnsteady", "loadHigher"];

const tab = ref<Tab>("findings");
const tabs = computed(() => [
  { value: "findings" as const, label: t("tuning.findings.stoodOut") },
  { value: "expected" as const, label: t("tuning.findings.expected") },
  ...(props.profile.sound ? [{ value: "sound" as const, label: t("tuning.findings.sound") }] : []),
]);

const shownMode = ref<CoolingMode>("normal");
watch(show, (open) => {
  if (!open) return;
  shownMode.value = tuning.view?.active_mode ?? "normal";
  tab.value = tuning.startedPart === "sound" && props.profile.sound ? "sound" : "findings";
});
const imported = computed(() => props.profile.imported ?? null);
const offered = computed(() => (imported.value?.modes.length ? imported.value.modes : props.profile.modes));
const modeOptions = computed(() =>
  MODES.filter((mode) => offered.value.some((plan) => plan.mode === mode)).map((mode) => ({ value: mode, label: t(MODE_KEYS[mode]) })),
);

function powerText(lost: number) {
  return lost < 0.5 ? t("tuning.results.powerFull") : t("tuning.results.powerLost", { value: lost.toFixed(0) });
}

const shownPlan = computed(() => offered.value.find((plan) => plan.mode === shownMode.value) ?? null);
const explanation = computed(() => imported.value?.explanations[shownMode.value] ?? "");
const predictions = computed(() => shownPlan.value?.predictions ?? []);
const shownSensors = computed(() => SENSORS.filter((sensor) => predictions.value.some((row) => row.temps[sensor] !== undefined)));
const burstText = computed(() => {
  const figures = shownPlan.value?.response_figures;
  if (!figures) return null;
  return t(figures.tuned ? "tuning.results.burstTuned" : "tuning.results.burstUntuned", {
    changes: figures.changes,
    minutes: figures.minutes.toFixed(0),
    low: figures.low_percent,
    high: figures.high_percent,
    beforeChanges: figures.before_changes,
    beforeLow: figures.before_low_percent,
    beforeHigh: figures.before_high_percent,
  });
});
/** How calmly this mode's fans follow the temperature, which choosing the mode sets along with its curves. */
const responseText = computed(() => {
  const plan = shownPlan.value;
  const own = (plan?.group_responses ?? []).filter((response) => response !== null);
  const response = plan?.response ?? own[0];
  if (!response) return "";
  const slowest = Math.min(response.up_percent_per_second, ...own.map((each) => each.up_percent_per_second));
  return t("tuning.results.response", {
    rise: Math.round(response.rise_seconds),
    ramp: Math.max(1, Math.round(slowest)),
    hold: Math.round(response.hold_seconds),
  });
});
const pumpText = computed(() => {
  const setting = shownPlan.value?.pump;
  const pump = props.profile.pump;
  if (!setting || !pump) return "";
  if (setting.kind !== "curve") return t("tuning.results.pumpFull");
  const slowest = setting.points[0]?.[1] ?? 0;
  const full = setting.points.find((point) => point[1] >= 99.5);
  if (!full) return "";
  const rpm = pump.min_rpm + ((pump.max_rpm - pump.min_rpm) * slowest) / 100;
  return t("tuning.results.pumpCurve", { rpm: Math.round(rpm), celsius: full[0].toFixed(0) });
});
const showsPower = computed(() => predictions.value.some((row) => typeof row.lost_power_percent === "number"));
const measured = computed(() => props.profile.groups.some((group) => group.loudness === "measured"));
const calibrated = computed(() => {
  const date = new Date(props.profile.created_unix * 1000).toLocaleDateString(language.locale);
  const quickly = props.profile.findings.some((finding) => finding.code === "quickOnly");
  return t(quickly ? "tuning.results.calibratedQuick" : "tuning.results.calibratedFull", { date });
});

/** An answer explains its own modes, but what a check-up found since still counts. */
const findings = computed(() => {
  const all = props.profile.findings;
  return imported.value ? all.filter((finding) => CHECK_UP_FINDINGS.includes(finding.code)) : all;
});

interface Section {
  part: TuningPart | null;
  begun: number;
  findings: CoolingFinding[];
}
/** By the test they came from, the latest first. A test without findings is listed too, so it is clear that it counted. */
const sections = computed<Section[]>(() => {
  const dates = props.profile.part_dates ?? {};
  const parts = (Object.keys(PART_NAME_KEYS) as TuningPart[]).filter((part) => dates[part] !== undefined || findings.value.some((finding) => finding.part === part));
  const known: Section[] = parts.map((part) => ({
    part,
    begun: dates[part] ?? 0,
    findings: findings.value.filter((finding) => finding.part === part),
  }));
  known.sort((a, b) => b.begun - a.begun);
  const others = findings.value.filter((finding) => !finding.part || !parts.includes(finding.part));
  return others.length ? [...known, { part: null, begun: 0, findings: others }] : known;
});
function sectionTitle(section: Section) {
  if (!section.part) return t("tuning.findings.otherTest");
  const part = t(PART_NAME_KEYS[section.part]);
  if (!section.begun) return t("tuning.findings.test", { part });
  const date = new Date(section.begun * 1000).toLocaleString(language.locale, { dateStyle: "medium", timeStyle: "short" });
  return t("tuning.findings.testOn", { part, date });
}

const canDelete = computed(() => daemon.canWrite && !tuning.running && !tuning.busy);
/** What goes with a test beyond its own findings. */
const LOSES_KEYS: Partial<Record<TuningPart, MessageKey>> = {
  fans_cpu: "tuning.findings.deleteFansCpu",
  sound: "tuning.findings.deleteSound",
};
function confirmDelete(part: TuningPart | null) {
  const more = part ? LOSES_KEYS[part] : undefined;
  dialog.warning({
    title: part ? t("tuning.findings.deleteTitle", { part: t(PART_NAME_KEYS[part]) }) : t("tuning.findings.clearTitle"),
    content: () => [h("p", t(part ? "tuning.findings.deleteText" : "tuning.findings.clearText")), more ? h("p", t(more)) : null],
    positiveText: t(part ? "tuning.findings.delete" : "tuning.findings.clear"),
    negativeText: t("common.cancel"),
    onPositiveClick: () => {
      tuning.forget(part).catch((error) => message.error(String(error)));
    },
  });
}

function findingText(finding: CoolingFinding) {
  return localized(finding.message, finding.ui, finding.device_id);
}
</script>

<template>
  <n-modal
    v-model:show="show"
    preset="card"
    :title="t('tuning.results.findings')"
    style="width: min(960px, 94vw)"
    :content-style="{ maxHeight: '75vh', overflowY: 'auto' }"
  >
    <div class="window">
      <SegmentedControl v-model="tab" :options="tabs" :label="t('tuning.findings.show')" size="small" />

      <template v-if="tab === 'findings'">
        <section v-for="section in sections" :key="section.part ?? 'other'" class="test">
          <div class="heading">
            <h3>{{ sectionTitle(section) }}</h3>
            <n-button
              v-if="section.part && section.begun"
              size="tiny"
              quaternary
              :disabled="!canDelete"
              :aria-label="t('tuning.findings.deleteLabel', { part: t(PART_NAME_KEYS[section.part]) })"
              @click="confirmDelete(section.part)"
            >
              <template #icon><Trash2 :size="12" /></template>
              {{ t("tuning.findings.delete") }}
            </n-button>
          </div>
          <ModeChecks v-if="section.part === 'modes'" :profile="profile" />
          <ul v-if="section.findings.length" class="list">
            <li v-for="(finding, index) in section.findings" :key="index">{{ findingText(finding) }}</li>
          </ul>
          <p v-else-if="section.part !== 'modes'" class="muted">{{ t("tuning.findings.nothing") }}</p>
        </section>
        <p v-if="!sections.length" class="muted">{{ t("tuning.findings.nothing") }}</p>
        <template v-if="imported?.advice.length">
          <h3>{{ t("tuning.import.advice") }}</h3>
          <ul class="list">
            <li v-for="(line, index) in imported.advice" :key="index">{{ line }}</li>
          </ul>
        </template>
        <details v-if="imported?.notes.length">
          <summary>{{ t("tuning.import.changed") }}</summary>
          <ImportNotes :notes="imported.notes" />
        </details>
        <n-button v-if="sections.length" size="small" round :disabled="!canDelete" @click="confirmDelete(null)">
          {{ t("tuning.findings.clear") }}
        </n-button>
        <DeletedTests />
      </template>

      <template v-else-if="tab === 'expected'">
        <SegmentedControl v-model="shownMode" :options="modeOptions" :label="t('tuning.findings.mode')" size="small" />
        <p v-if="explanation" class="explanation">{{ explanation }}</p>
        <table v-if="predictions.length" class="expect">
          <caption>
            {{ t("tuning.results.expectIn", { mode: t(MODE_KEYS[shownMode]) }) }}
          </caption>
          <thead>
            <tr>
              <th scope="col">{{ t("tuning.results.scenario") }}</th>
              <th scope="col" :title="t('tuning.results.loudnessHint')">{{ t("tuning.results.loudness") }}</th>
              <th v-for="sensor in shownSensors" :key="sensor" scope="col">{{ sensorLabel(sensor, props.profile.loop_from_pauses ?? false) }}</th>
              <th v-if="showsPower" scope="col" :title="t('tuning.results.cpuPowerHint')">{{ t("tuning.results.cpuPower") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="row in predictions" :key="row.scenario">
              <th scope="row">{{ t(SCENARIO_KEYS[row.scenario]) }}</th>
              <td>{{ t("tuning.results.loudnessValue", { value: row.loudness_db.toFixed(0) }) }}</td>
              <td v-for="sensor in shownSensors" :key="sensor">
                {{ row.temps[sensor] === undefined ? "" : t("tuning.results.degrees", { value: row.temps[sensor]!.toFixed(0) }) }}
              </td>
              <td v-if="showsPower">{{ typeof row.lost_power_percent === "number" ? powerText(row.lost_power_percent) : "" }}</td>
            </tr>
          </tbody>
        </table>
        <p v-if="responseText" class="hint">{{ responseText }}</p>
        <p v-if="burstText" class="hint">{{ burstText }}</p>
        <p v-if="pumpText" class="hint">{{ pumpText }}</p>
      </template>

      <SoundResults v-else :profile="profile" />

      <p v-if="tab !== 'findings'" class="hint calibrated">
        <span>{{ calibrated }}</span>
        <span>{{ t(measured ? "tuning.results.loudnessMeasured" : "tuning.results.loudnessEstimated") }}</span>
      </p>
    </div>
  </n-modal>
</template>

<style scoped>
.window {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-3);
}
.window > * {
  max-width: 100%;
}
.test {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
}
.heading {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2);
}
.test .muted {
  margin: 0;
}
h3 {
  margin: 0;
  font-size: var(--font-size-md, 1rem);
}
.list {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  margin: 0;
  padding-left: var(--space-5);
}
.calibrated {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-3);
  margin: 0;
}
.explanation {
  margin: 0;
  white-space: pre-line;
  overflow-wrap: anywhere;
}
details summary {
  cursor: pointer;
  color: var(--text-secondary);
}
.expect {
  border-collapse: collapse;
  font-variant-numeric: tabular-nums;
  width: fit-content;
  max-width: 100%;
}
.expect caption {
  text-align: left;
  color: var(--text-secondary);
  padding-bottom: var(--space-1);
}
.expect th,
.expect td {
  text-align: right;
  padding: var(--space-1) var(--space-3);
  border-bottom: 1px solid var(--border);
}
.expect th:first-child {
  text-align: left;
  padding-left: 0;
  font-weight: 500;
}
.expect thead th {
  color: var(--text-secondary);
  font-weight: 500;
}
</style>
