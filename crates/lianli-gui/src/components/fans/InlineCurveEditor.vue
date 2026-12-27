<script setup lang="ts">
import { computed } from "vue";
import { useRouter } from "vue-router";
import FanCurveEditor from "@/components/fans/FanCurveEditor.vue";
import CurvePointsEditor from "@/components/fans/CurvePointsEditor.vue";
import { useConfigStore } from "@/stores/config";
import { useDaemonStore } from "@/stores/daemon";
import { useDevicesStore } from "@/stores/devices";
import { useTranslate } from "@/i18n";

/** Edits a named fan curve where it is used, outside the Fans page. */
const props = defineProps<{
  name: string;
  disabled?: boolean;
  // Set when the fans read their own sensor, whose reading is published under this key.
  channel?: string;
}>();

const t = useTranslate();
const router = useRouter();
const config = useConfigStore();
const daemon = useDaemonStore();
const devices = useDevicesStore();

// The daemon runs the last curve carrying a name, so that is the one to edit.
const curve = computed(() => {
  const sameName = config.config.fan_curves.filter((entry) => entry.name === props.name);
  return sameName[sameName.length - 1] ?? null;
});

const liveCelsius = computed(() => {
  const applied = () => (props.channel ? devices.channelTemperature(props.channel) : devices.curveTemperature(props.name));
  const reading = daemon.connected ? applied() : null;
  return reading && !reading.full_speed_fallback ? reading.celsius : null;
});

function onChange(points: [number, number][]) {
  if (!curve.value) return;
  curve.value.curve = points;
  config.markDirty();
}
</script>

<template>
  <div v-if="curve" class="inline-curve">
    <FanCurveEditor
      :model-value="curve.curve"
      :disabled="disabled"
      :live-celsius="liveCelsius"
      @update:model-value="onChange"
    />
    <CurvePointsEditor :model-value="curve.curve" :disabled="disabled" @update:model-value="onChange" />
    <p class="shared-note">
      {{ t("devices.aio.curveShared") }}
      <button type="button" class="fans-link" @click="router.push('/fans')">{{ t("devices.aio.openFans") }}</button>
    </p>
  </div>
</template>

<style scoped>
.inline-curve {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-width: 0;
}
.shared-note {
  margin: 0;
  font-size: 13px;
  color: var(--md-on-surface-variant);
}
.fans-link {
  padding: 0;
  border: none;
  background: none;
  color: var(--accent);
  font: inherit;
  cursor: pointer;
}
.fans-link:hover {
  color: var(--accent-hover);
}
</style>
