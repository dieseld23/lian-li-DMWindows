<script setup lang="ts">
import { computed, ref } from "vue";
import { Plus, X } from "lucide-vue-next";
import SensorSelect from "@/components/common/SensorSelect.vue";
import { useTranslate } from "@/i18n";
import type { CurveLeg, SensorSource } from "@/types";

/** The further temperatures a curve answers to. It runs at the highest speed any of them asks for. */
const props = defineProps<{
  modelValue: CurveLeg[];
  options: { label: string; value: string }[];
  encode: (source: SensorSource) => string;
  decode: (value: string) => SensorSource;
}>();
const emit = defineEmits<{ "update:modelValue": [legs: CurveLeg[]] }>();

const MAX_LEGS = 3;
const NEW_LEG: [number, number][] = [
  [50, 20],
  [70, 100],
];
const LOWEST = 20;
const HIGHEST = 100;

/** Boards and drives report seldom, so a curve must do without them. Every other reading is one it depends on. */
const SELDOM_DRIVERS = /^(nvme|drivetemp|nct|it8|w83|f7|asus|gigabyte|acpitz|pch)/i;

const t = useTranslate();
const adding = ref(false);

function required(source: SensorSource) {
  return source.type !== "hwmon" || !SELDOM_DRIVERS.test(source.name);
}

const rows = computed(() =>
  props.modelValue.map((leg) => {
    const first = leg.curve[0] ?? [50, 20];
    const full = leg.curve.find((point) => point[1] >= 99.5) ?? leg.curve[leg.curve.length - 1] ?? first;
    return { source: props.encode(leg.source), from: Math.round(first[0]), full: Math.round(full[0]) };
  }),
);

function replace(index: number, leg: CurveLeg) {
  emit("update:modelValue", props.modelValue.map((known, at) => (at === index ? leg : known)));
}

function remove(index: number) {
  emit("update:modelValue", props.modelValue.filter((_, at) => at !== index));
}

function add(value: string) {
  adding.value = false;
  const source = props.decode(value);
  const curve = NEW_LEG.map(([at, speed]): [number, number] => [at, speed]);
  emit("update:modelValue", [...props.modelValue, { source, curve, required: required(source) }]);
}

function choose(index: number, value: string) {
  const leg = props.modelValue[index];
  const source = props.decode(value);
  if (leg) replace(index, { ...leg, source, required: required(source) });
}

/** Moves the whole curve so that it begins or ends at the new temperature, keeping its shape between. */
function stretch(index: number, from: number, full: number) {
  const leg = props.modelValue[index];
  if (!leg || full - from < 2) return;
  const rises = leg.curve.length > 1 && leg.curve[0]![1] < 99.5 && leg.curve.some((point) => point[1] >= 99.5);
  if (!rises) {
    replace(index, { ...leg, curve: [[from, NEW_LEG[0]![1]], [full, 100]] });
    return;
  }
  const low = leg.curve[0]?.[0] ?? from;
  const high = rows.value[index]?.full ?? full;
  const scale = high > low ? (full - from) / (high - low) : 1;
  replace(index, { ...leg, curve: leg.curve.map(([at, speed]) => [Math.round((from + (at - low) * scale) * 10) / 10, speed]) });
}
</script>

<template>
  <div class="legs">
    <label class="muted">{{ t("fans.legs.title") }}</label>
    <span class="legs-hint">{{ t("fans.legs.hint") }}</span>
    <div v-for="(row, index) in rows" :key="index" class="leg">
      <div class="leg-head">
        <SensorSelect
          size="small"
          :value="row.source"
          :options="options"
          filterable
          @update:value="(value: string) => choose(index, value)"
        />
        <n-button size="small" quaternary :aria-label="t('fans.legs.remove')" @click="remove(index)">
          <template #icon><X :size="14" /></template>
        </n-button>
      </div>
      <div class="leg-range">
        <span class="leg-end">
          {{ t("fans.legs.from") }}
          <n-input-number
            size="tiny"
            :value="row.from"
            :min="LOWEST"
            :max="row.full - 2"
            :aria-label="t('fans.legs.from')"
            @update:value="(value: number | null) => value !== null && stretch(index, value, row.full)"
          />
          °C
        </span>
        <span class="leg-end">
          {{ t("fans.legs.full") }}
          <n-input-number
            size="tiny"
            :value="row.full"
            :min="row.from + 2"
            :max="HIGHEST"
            :aria-label="t('fans.legs.full')"
            @update:value="(value: number | null) => value !== null && stretch(index, row.from, value)"
          />
          °C
        </span>
      </div>
    </div>
    <SensorSelect v-if="adding" size="small" :value="null" :options="options" filterable :placeholder="t('fans.legs.choose')" @update:value="add" />
    <n-button v-else-if="modelValue.length < MAX_LEGS" size="small" @click="adding = true">
      <template #icon><Plus :size="14" /></template>
      {{ t("fans.legs.add") }}
    </n-button>
  </div>
</template>

<style scoped>
.legs,
.leg {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  min-width: 0;
}
.legs-hint {
  font-size: var(--font-size-xs);
  line-height: 1.45;
  color: var(--md-on-surface-variant);
}
.leg {
  padding-left: var(--space-2);
  border-left: 2px solid var(--border);
}
.leg-head,
.leg-range {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}
.leg-head > :first-child {
  flex: 1;
  min-width: 0;
}
.leg-range {
  flex-wrap: wrap;
  font-size: var(--font-size-xs);
  color: var(--text-secondary);
}
.leg-end {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  white-space: nowrap;
}
.leg-range .n-input-number {
  width: 84px;
}
</style>
