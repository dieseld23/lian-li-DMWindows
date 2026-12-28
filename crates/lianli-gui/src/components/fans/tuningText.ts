import { useDeviceNamesStore } from "@/stores/deviceNames";
import { backendText } from "@/utils/backendText";
import { useTranslate, type MessageKey } from "@/i18n";
import type { TempSensor } from "@/types";

const SENSOR_KEYS: Record<TempSensor, MessageKey> = {
  cpu: "tuning.sensor.cpu",
  liquid: "tuning.sensor.liquid",
  gpu: "tuning.sensor.gpu",
};
const SENSOR_PHRASE_KEYS: Record<TempSensor, MessageKey> = {
  cpu: "tuning.sensorPhrase.cpu",
  liquid: "tuning.sensorPhrase.liquid",
  gpu: "tuning.sensorPhrase.gpu",
};

export const SENSORS: TempSensor[] = ["cpu", "liquid", "gpu"];

/** The words the calibration card and its findings share. */
export function useTuningText() {
  const t = useTranslate();
  const names = useDeviceNamesStore();

  function sensorLabel(sensor: TempSensor, loopEstimated: boolean) {
    return t(sensor === "liquid" && loopEstimated ? "tuning.sensor.loop" : SENSOR_KEYS[sensor]);
  }

  /** Backend text with the group shown under the user's own name for it and the sensor in the current language. */
  function localized(english: string, ui: { key: string; params?: Record<string, string> } | null | undefined, deviceId?: string | null) {
    if (!ui) return english;
    const params = { ...(ui.params ?? {}) };
    if (deviceId && params.group) params.group = names.label(deviceId, params.group);
    if (params.firstId && params.first) params.first = names.label(params.firstId, params.first);
    if (params.secondId && params.second) params.second = names.label(params.secondId, params.second);
    const sensor = params.sensor;
    if (sensor === "cpu" || sensor === "liquid" || sensor === "gpu") params.sensor = t(SENSOR_PHRASE_KEYS[sensor]);
    return backendText(english, { key: ui.key, params });
  }

  return { sensorLabel, localized };
}
