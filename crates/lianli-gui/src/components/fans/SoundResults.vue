<script setup lang="ts">
import { computed } from "vue";
import SoundPictures from "@/components/fans/SoundPictures.vue";
import { MODE_KEYS } from "@/components/fans/coolingModes";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import type { CoolingProfile, PartSound } from "@/types";

const props = defineProps<{ profile: CoolingProfile }>();

/** Slow, medium and full. A part measured at other speeds shows the nearest one within reach. */
const SPEEDS = [35, 65, 100];
const REACH = 8;

const names = useDeviceNamesStore();
const tuning = useTuningStore();
const t = useTranslate();

function figures(part: PartSound) {
  if (part.unheard) return SPEEDS.map(() => null);
  return SPEEDS.map((speed) => {
    const near = part.steps
      .filter((step) => Math.abs(step.percent - speed) <= REACH)
      .sort((a, b) => Math.abs(a.percent - speed) - Math.abs(b.percent - speed))[0];
    return near ? { db: near.added_db.toFixed(0), unsure: near.unsure ?? false } : null;
  });
}

const rows = computed(() => {
  const sound = props.profile.sound;
  if (!sound) return [];
  const groups = sound.groups.flatMap((group) => {
    const known = props.profile.groups.find((entry) => entry.device_id === group.device_id);
    const name = names.label(group.device_id, known?.name ?? "");
    return [
      { key: group.device_id, name, fan: false, unheard: false, figures: figures(group.whole) },
      ...(group.fans ?? []).map((fan, index) => ({
        key: `${group.device_id}/${index}`,
        name: t("tuning.sound.fanAlone", { number: index + 1 }),
        fan: true,
        unheard: fan.unheard ?? false,
        figures: figures(fan),
      })),
    ];
  });
  const pump = sound.pump ? [{ key: "pump", name: t("tuning.sound.pump"), fan: false, unheard: false, figures: figures(sound.pump) }] : [];
  const card = sound.card ? [{ key: "card", name: t("tuning.sound.card"), fan: false, unheard: false, figures: figures(sound.card) }] : [];
  return [...groups, ...pump, ...card];
});
const slowest = computed(() => {
  const level = props.profile.sound?.slowest_dbfs;
  if (level === null || level === undefined) return "";
  const dbfs = t("tuning.sound.dbfs", { level: level.toFixed(0) });
  const offset = tuning.dbaOffset;
  const shown = offset === null ? dbfs : t("tuning.sound.dbfsAndDba", { dbfs, dba: (level + offset).toFixed(0) });
  return t("tuning.sound.slowest", { level: shown });
});
const played = computed(() => props.profile.sound?.played ?? []);
const anyUnsure = computed(() => rows.value.some((row) => row.figures.some((figure) => figure?.unsure)));
</script>

<template>
  <div v-if="rows.length" class="sound">
    <h3>{{ t("tuning.sound.title") }}</h3>
    <p class="hint">{{ t("tuning.sound.hint") }}</p>
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t("tuning.sound.part") }}</th>
          <th v-for="speed in SPEEDS" :key="speed" scope="col">{{ t("tuning.sound.at", { percent: speed }) }}</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="row in rows" :key="row.key">
          <th scope="row" :class="{ fan: row.fan }">{{ row.name }}</th>
          <td v-if="row.unheard" :colspan="SPEEDS.length">{{ t("tuning.sound.unheard") }}</td>
          <td v-for="(figure, index) in row.unheard ? [] : row.figures" :key="index">
            {{ figure ? t(figure.unsure ? "tuning.sound.addedUnsure" : "tuning.sound.added", { db: figure.db }) : "–" }}
          </td>
        </tr>
      </tbody>
    </table>
    <p v-if="slowest" class="hint">{{ slowest }}</p>
    <template v-if="played.length">
      <p class="hint">{{ t("tuning.sound.playedHint") }}</p>
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t("tuning.sound.mode") }}</th>
            <th scope="col">{{ t("tuning.sound.cpuAt") }}</th>
            <th scope="col">{{ t("tuning.sound.measured") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="(row, index) in played" :key="index">
            <th scope="row">{{ t(MODE_KEYS[row.mode]) }}</th>
            <td>{{ t("tuning.results.degrees", { value: row.cpu_c }) }}</td>
            <td>{{ t(row.unsure ? "tuning.sound.addedUnsure" : "tuning.sound.added", { db: row.added_db.toFixed(0) }) }}</td>
          </tr>
        </tbody>
      </table>
    </template>
    <p v-if="anyUnsure" class="hint">{{ t("tuning.sound.unsureHint") }}</p>
    <SoundPictures :key="profile.sound?.created_unix" :profile="profile" />
  </div>
</template>

<style scoped>
.sound {
  width: 100%;
}
h3 {
  margin: 0;
  font-size: var(--font-size-md, 1rem);
}
.hint {
  margin: var(--space-2) 0;
}
table {
  border-collapse: collapse;
  font-variant-numeric: tabular-nums;
}
th,
td {
  padding: var(--space-1) var(--space-3);
  border-bottom: 1px solid var(--border);
  text-align: right;
}
th:first-child {
  padding-left: 0;
  text-align: left;
  font-weight: 500;
}
tbody th.fan {
  padding-left: var(--space-5);
  font-weight: 400;
}
thead th {
  color: var(--text-secondary);
  font-weight: 500;
}
</style>
