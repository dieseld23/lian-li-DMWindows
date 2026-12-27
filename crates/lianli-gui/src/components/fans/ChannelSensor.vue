<script setup lang="ts">
import { computed } from "vue";
import type { SensorSource } from "@/types";
import SensorSelect from "@/components/common/SensorSelect.vue";
import { sameSensorSource } from "@/components/fans/speedMode";
import { useConfigStore } from "@/stores/config";
import { useDaemonStore } from "@/stores/daemon";
import { useDevicesStore } from "@/stores/devices";
import { enumerateSensorsAsOptions } from "@/stores/sensorOptions";
import { useTranslate } from "@/i18n";

/** Picks the temperature sensor of one pump or fan group and shows the reading the daemon last used for it. */
const props = defineProps<{
  modelValue: SensorSource | null | undefined;
  channel: string;
  label: string;
  placeholder: string;
  // Set when the daemon reads a sensor for this channel even with none chosen.
  readsDefault?: boolean;
  disabled?: boolean;
}>();

const emit = defineEmits<{ "update:modelValue": [value: SensorSource | null] }>();

const t = useTranslate();
const config = useConfigStore();
const daemon = useDaemonStore();
const devices = useDevicesStore();

const selected = computed(() => {
  const current = props.modelValue;
  if (!current) return null;
  const known = config.sensors.find((sensor) => sensor.unit === "C" && sameSensorSource(sensor.source, current));
  return JSON.stringify(known ? known.source : current);
});

const options = computed(() => {
  const list = enumerateSensorsAsOptions(config.sensors, false, true);
  const value = selected.value;
  if (value && !list.some((option) => option.value === value)) {
    const label = props.modelValue?.type === "command" ? t("fans.sensorOptions.customCommand") : t("fans.groupCard.temperatureMissing");
    list.push({ label, value });
  }
  return list;
});

// A reading belongs to the applied sensor, so it is hidden while the draft names another one.
const reading = computed(() => {
  const applied = daemon.connected ? devices.channelTemperature(props.channel) : null;
  if (!applied?.source) return null;
  if (!props.modelValue) return props.readsDefault ? applied : null;
  return sameSensorSource(applied.source, props.modelValue) ? applied : null;
});

function onSelect(value: string | null) {
  if (value === selected.value) return;
  emit("update:modelValue", value ? (JSON.parse(value) as SensorSource) : null);
}
</script>

<template>
  <div class="channel-sensor">
    <label class="channel-label">{{ label }}</label>
    <SensorSelect
      class="channel-select"
      size="small"
      :value="selected"
      :options="options"
      :placeholder="placeholder"
      :disabled="disabled"
      :aria-label="label"
      clearable
      @update:value="onSelect"
    />
    <span v-if="reading && (reading.full_speed_fallback || reading.celsius === null)" class="lost" role="alert">
      {{ t("fans.groupCard.temperatureLost") }}
    </span>
    <span v-else-if="reading && reading.celsius !== null" class="now">
      {{ t("fans.groupCard.temperatureNow", { temp: Math.round(reading.celsius) }) }}
    </span>
  </div>
</template>

<style scoped>
.channel-sensor {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2) var(--space-3);
  min-width: 0;
}
.channel-label {
  font-size: var(--font-size-sm);
  font-weight: 600;
  color: var(--md-on-surface-variant);
}
.channel-select {
  flex: 0 1 320px;
  min-width: 200px;
}
.now {
  font-family: var(--font-mono);
  font-variant-numeric: tabular-nums;
  font-size: var(--font-size-sm);
  color: var(--md-on-surface-variant);
}
.lost {
  font-size: var(--font-size-sm);
  font-weight: 600;
  color: var(--warning);
}
</style>
