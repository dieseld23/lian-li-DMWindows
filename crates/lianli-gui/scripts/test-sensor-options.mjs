import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import ts from "typescript";

const toDataUrl = (code) => `data:text/javascript;base64,${Buffer.from(code).toString("base64")}`;
const i18nStub = toDataUrl(
  `export const tr = (key) => (key === "fans.sensorOptions.customCommand" ? "Custom command" : key);`,
);
const source = await readFile(new URL("../src/stores/sensorOptions.ts", import.meta.url), "utf8");
const javascript = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ES2022 },
}).outputText
  .replace(`from "@/i18n"`, `from "${i18nStub}"`)
  .replace(`from "@/utils/platform"`, `from "${toDataUrl("export const IS_WINDOWS = false;")}"`);
const {
  alertTemperature, decodeOption, enumerateSensorsAsOptions, gaugeTextForSource, optionForConfig, sourceConfigsAsOptions,
} = await import(toDataUrl(javascript));

const withSortedKeys = (value) => Object.fromEntries(Object.entries(value).sort(([a], [b]) => a.localeCompare(b)));

for (const [source, config] of [
  [{ type: "network_rate", iface: "enp14s0", direction: "rx" }, { type: "network_rx", iface: "enp14s0" }],
  [{ type: "network_rate", iface: "enp14s0", direction: "tx" }, { type: "network_tx", iface: "enp14s0" }],
  [{ type: "disk_rate", device: "nvme0n1", direction: "read" }, { type: "disk_read", device: "nvme0n1" }],
  [{ type: "disk_rate", device: "nvme0n1", direction: "write" }, { type: "disk_write", device: "nvme0n1" }],
  [{ type: "hwmon", name: "k10temp", label: "Tctl", device_path: "pci-0000:00:18.3" },
   { type: "hwmon", name: "k10temp", label: "Tctl", device_path: "pci-0000:00:18.3" }],
]) {
  const sensors = [{ source, unit: "MBps", display_name: "fixture" }];
  const option = enumerateSensorsAsOptions(sensors, false)[0];
  assert.deepEqual(decodeOption(option.value), config);
  assert.equal(optionForConfig(sensors, config), option.value);
  assert.deepEqual(JSON.parse(sourceConfigsAsOptions(sensors)[0].value), config);
  assert.deepEqual(decodeOption(JSON.stringify(config)), config);

  const daemonSensors = [{ source: withSortedKeys(source), unit: "MBps", display_name: "fixture" }];
  const daemonConfig = withSortedKeys(config);
  const daemonOption = enumerateSensorsAsOptions(daemonSensors, false)[0];
  assert.equal(optionForConfig(daemonSensors, daemonConfig), daemonOption.value);
  assert.equal(gaugeTextForSource(daemonSensors, daemonConfig)?.unit, "MB/s");
}
const cpuSensors = [{ source: { type: "cpu_usage" }, unit: "PERCENT", display_name: "fixture" }];
assert.equal(optionForConfig(cpuSensors, { cmd: "echo 1", type: "command" }), "command");
assert.equal(decodeOption("command"), null);
assert.equal(decodeOption("invalid JSON"), null);
assert.equal(optionForConfig([], { type: "cpu_usage" }), "");
assert.deepEqual(sourceConfigsAsOptions([], true), [{ label: "Custom command", value: "command" }]);

const hwmon = (name, label, device_name, sensor_name, current_value, unit = "C") => ({
  source: { type: "hwmon", name, label, device_path: "" },
  sensor_name: { device_name, sensor_name },
  display_name: null,
  unit,
  current_value,
});
const nvidia = (metric, unit, current_value) => ({
  source: { type: "nvidia_gpu", gpu_index: 0, metric },
  sensor_name: null,
  display_name: `NVIDIA GeForce RTX 5080: ${metric}`,
  unit,
  current_value,
});
const coolant = {
  source: { type: "wireless_coolant", device_id: "aio" },
  sensor_name: null,
  display_name: "CPU Cooler (Coolant)",
  unit: "C",
  current_value: 31,
};
const board = hwmon("nct6687", "temp1", "Motherboard", "CPU", 49);
const ryzen = [hwmon("k10temp", "temp1", "CPU", "Control Temp", 86), hwmon("k10temp", "temp3", "CPU", "Temp Die 1", 39)];
const radeon = [
  hwmon("amdgpu", "in0", "AMD GPU 0", "GPU Voltage", 900, "V"),
  hwmon("amdgpu", "temp1", "AMD GPU 0", "Edge Temp", 62),
  hwmon("amdgpu", "temp2", "AMD GPU 0", "Hotspot Temp", 78),
];
const geforce = [nvidia("usage", "PERCENT", 97), nvidia("temp", "C", 71)];

assert.equal(alertTemperature([coolant, board, ...ryzen, ...geforce], "cpu_temp"), 86);
assert.equal(alertTemperature([hwmon("coretemp", "temp1", "CPU", "Control Temp", 91)], "cpu_temp"), 91);
assert.equal(alertTemperature([coolant, board], "cpu_temp"), null);
assert.equal(alertTemperature([...ryzen, ...radeon], "gpu_temp"), 62);
assert.equal(alertTemperature([...radeon, ...geforce], "gpu_temp"), 71);
assert.equal(alertTemperature(ryzen, "gpu_temp"), null);
assert.equal(alertTemperature([{ ...ryzen[0], current_value: null }, ryzen[1]], "cpu_temp"), null);
console.log("Sensor picker configuration conversion and saved selections passed");
