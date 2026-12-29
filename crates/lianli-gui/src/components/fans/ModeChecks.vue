<script setup lang="ts">
import { computed } from "vue";
import { MODE_KEYS } from "@/components/fans/coolingModes";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useTranslate, type MessageKey } from "@/i18n";
import type { CheckedLoad, CoolingProfile, ModeCheck } from "@/types";

const props = defineProps<{ profile: CoolingProfile }>();

const LOAD_KEYS: Record<CheckedLoad, MessageKey> = {
  full: "tuning.trial.fullLoad",
  medium: "tuning.trial.mediumLoad",
};

const names = useDeviceNamesStore();
const t = useTranslate();

const checks = computed(() => props.profile.checks ?? []);
const groups = computed(() => props.profile.groups.map((group) => names.label(group.device_id, group.name)));
const showsNoise = computed(() => checks.value.some((check) => typeof check.loudness_db === "number"));
const showsPower = computed(() => checks.value.some((check) => typeof check.lost_power_percent === "number"));
const anyUnsure = computed(() => checks.value.some((check) => check.unsure));

/** The measured figure, with the one that was worked out beside it where there is one. */
function beside(measured: string, expected: number | null | undefined, digits: number) {
  return typeof expected === "number" ? t("tuning.trial.against", { measured, expected: expected.toFixed(digits) }) : measured;
}
function powerText(check: ModeCheck) {
  if (typeof check.lost_power_percent !== "number") return "–";
  const lost = Math.max(0, check.lost_power_percent);
  return beside(t("tuning.trial.lost", { value: lost.toFixed(1) }), Math.max(0, check.expected_lost_percent ?? 0), 1);
}
function noiseText(check: ModeCheck) {
  if (typeof check.loudness_db !== "number") return "–";
  return beside(t("tuning.results.loudnessValue", { value: check.loudness_db.toFixed(0) }), check.expected_loudness_db, 0);
}
function temperatureText(check: ModeCheck) {
  const degrees = t("tuning.results.degrees", { value: check.cpu_c.toFixed(0) });
  return check.unsure ? t("tuning.trial.unsure", { value: degrees }) : degrees;
}
</script>

<template>
  <p v-if="!checks.length" class="muted">{{ t("tuning.trial.outdated") }}</p>
  <template v-else>
    <p class="hint">{{ t("tuning.trial.hint") }}</p>
    <div class="wide">
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t("tuning.sound.mode") }}</th>
            <th scope="col">{{ t("tuning.trial.load") }}</th>
            <th v-for="(name, index) in groups" :key="index" scope="col">{{ name }}</th>
            <th scope="col">{{ t("tuning.sensor.cpu") }}</th>
            <th v-if="showsPower" scope="col">{{ t("tuning.results.cpuPower") }}</th>
            <th v-if="showsNoise" scope="col">{{ t("tuning.results.loudness") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="check in checks" :key="`${check.mode}/${check.load}`">
            <th scope="row">{{ t(MODE_KEYS[check.mode]) }}</th>
            <td>{{ t(LOAD_KEYS[check.load]) }}</td>
            <td v-for="(speed, index) in check.speeds" :key="index">{{ t("tuning.trial.percent", { value: speed }) }}</td>
            <td>{{ check.limit_reached ? t("tuning.trial.tooHot") : temperatureText(check) }}</td>
            <td v-if="showsPower">{{ powerText(check) }}</td>
            <td v-if="showsNoise">{{ noiseText(check) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <p v-if="anyUnsure" class="hint">{{ t("tuning.trial.unsureHint") }}</p>
  </template>
</template>

<style scoped>
p {
  margin: 0;
}
.wide {
  max-width: 100%;
  overflow-x: auto;
}
table {
  border-collapse: collapse;
  font-variant-numeric: tabular-nums;
  width: fit-content;
  max-width: 100%;
}
th,
td {
  text-align: right;
  padding: var(--space-1) var(--space-3);
  border-bottom: 1px solid var(--border);
}
th:first-child {
  text-align: left;
  padding-left: 0;
  font-weight: 500;
}
td,
tbody th {
  white-space: nowrap;
}
thead th {
  color: var(--text-secondary);
  font-weight: 500;
}
</style>
