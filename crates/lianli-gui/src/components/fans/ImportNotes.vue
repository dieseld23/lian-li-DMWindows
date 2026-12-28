<script setup lang="ts">
import { computed } from "vue";
import { useTranslate, type MessageKey } from "@/i18n";
import { backendText } from "@/utils/backendText";
import { MODES, MODE_KEYS } from "@/components/fans/coolingModes";
import type { CoolingMode, ImportNote, TempSensor } from "@/types";

/** What the check of an answer changed or refused, by mode. */
const props = defineProps<{ notes: ImportNote[] }>();

const t = useTranslate();

const SENSOR_KEYS: Record<TempSensor, MessageKey> = {
  cpu: "tuning.sensorPhrase.cpu",
  liquid: "tuning.sensorPhrase.liquid",
  gpu: "tuning.sensorPhrase.gpu",
};

/** What the daemon calls the pump where a note names a fan group. */
const PUMP = "Pump";

function text(note: ImportNote) {
  const params = { ...(note.ui.params ?? {}) };
  const sensor = params.sensor;
  if (sensor === "cpu" || sensor === "liquid" || sensor === "gpu") params.sensor = t(SENSOR_KEYS[sensor]);
  if (params.group === PUMP) params.group = t("tuning.results.pumpName");
  return backendText(note.message, { key: note.ui.key, params });
}

const groups = computed(() => {
  const order: (CoolingMode | null)[] = [null, ...MODES];
  return order
    .map((mode) => ({
      mode,
      title: mode ? t(MODE_KEYS[mode]) : t("tuning.import.general"),
      notes: props.notes.filter((note) => (note.mode ?? null) === mode),
    }))
    .filter((group) => group.notes.length);
});
</script>

<template>
  <div v-if="groups.length" class="notes">
    <section v-for="group in groups" :key="group.mode ?? 'general'">
      <h4>
        {{ group.title }}
        <span v-if="group.notes.some((note) => note.refused)" class="refused">{{ t("tuning.import.refused") }}</span>
      </h4>
      <ul>
        <li v-for="(note, index) in group.notes" :key="index">{{ text(note) }}</li>
      </ul>
    </section>
  </div>
</template>

<style scoped>
.notes {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
}
h4 {
  margin: 0;
  font-size: var(--font-size-sm);
}
.refused {
  color: var(--danger);
  font-weight: 500;
}
ul {
  margin: 0;
  padding-left: var(--space-5);
  color: var(--text-secondary);
  font-size: var(--font-size-sm);
}
</style>
