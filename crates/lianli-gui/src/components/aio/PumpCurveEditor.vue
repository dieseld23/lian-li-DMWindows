<script setup lang="ts">
import { computed } from "vue";
import type { CurveResponse, PumpCurve, SensorSource } from "@/types";
import ChannelSensor from "@/components/fans/ChannelSensor.vue";
import CurvePointsEditor from "@/components/fans/CurvePointsEditor.vue";
import FanCurveEditor from "@/components/fans/FanCurveEditor.vue";
import ResponseSelect from "@/components/fans/ResponseSelect.vue";
import { CURVE_RESPONSE_CAPABILITY } from "@/components/fans/response";
import { pumpChannel, sameSensorSource } from "@/components/fans/speedMode";
import { useConfigStore } from "@/stores/config";
import { useDaemonStore } from "@/stores/daemon";
import { useDevicesStore } from "@/stores/devices";
import { useTranslate } from "@/i18n";
import { IS_WINDOWS } from "@/utils/platform";

/** Edits the curve that belongs to one pump. Fan curves are never offered here. */
const props = defineProps<{ deviceId: string; curve: PumpCurve; disabled?: boolean }>();

const t = useTranslate();
const config = useConfigStore();
const daemon = useDaemonStore();
const devices = useDevicesStore();

const channel = computed(() => pumpChannel(props.deviceId));

const liveCelsius = computed(() => {
  const applied = daemon.connected ? devices.channelTemperature(channel.value) : null;
  if (!applied?.source || applied.full_speed_fallback) return null;
  const drafted = props.curve.temp_source;
  return !drafted || sameSensorSource(applied.source, drafted) ? applied.celsius : null;
});

function onPoints(points: [number, number][]) {
  props.curve.curve = points;
  config.markDirty();
}

function onSensor(source: SensorSource | null) {
  props.curve.temp_source = source ?? undefined;
  config.markDirty();
}

const honoursResponse = computed(() => (daemon.info?.capabilities ?? []).includes(CURVE_RESPONSE_CAPABILITY));

function onResponse(response: CurveResponse | null) {
  props.curve.response = response;
  config.markDirty();
}
</script>

<template>
  <div class="pump-curve">
    <ChannelSensor
      :model-value="curve.temp_source"
      :channel="channel"
      :label="t('fans.page.temperatureSource')"
      :placeholder="t(IS_WINDOWS ? 'fans.live.defaultSourceWindows' : 'fans.live.defaultSource')"
      :disabled="disabled"
      reads-default
      @update:model-value="onSensor"
    />
    <ResponseSelect v-if="honoursResponse" :model-value="curve.response" :disabled="disabled" @update:model-value="onResponse" />
    <FanCurveEditor :model-value="curve.curve" :disabled="disabled" :live-celsius="liveCelsius" @update:model-value="onPoints" />
    <CurvePointsEditor :model-value="curve.curve" :disabled="disabled" @update:model-value="onPoints" />
    <p class="scale-note">{{ t("devices.aio.pumpCurveScale") }}</p>
  </div>
</template>

<style scoped>
.pump-curve {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-width: 0;
}
.scale-note {
  margin: 0;
  font-size: 13px;
  color: var(--md-on-surface-variant);
}
</style>
