<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useRouter } from "vue-router";
import { useMessage } from "naive-ui";
import { Fan } from "lucide-vue-next";
import { useDaemonStore } from "@/stores/daemon";
import { useDevicesStore } from "@/stores/devices";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import type { DeviceInfo, PcDescription } from "@/types";

/**
 * A liquid cooler among the fans. A fan plugged into the cooler is set on its own page. Without one, the fans on its
 * radiator belong to another group, and only the user knows which.
 */
const props = defineProps<{ device: DeviceInfo; groups: DeviceInfo[] }>();

const DESCRIPTION_CAPABILITY = "cooling_tuning";
/** A plugged-in fan is seen turning sooner or later; it may rest for a while. */
const turned = ref(false);

const daemon = useDaemonStore();
const devices = useDevicesStore();
const names = useDeviceNamesStore();
const tuning = useTuningStore();
const router = useRouter();
const message = useMessage();
const t = useTranslate();

const description = ref<PcDescription | null>(null);
const saving = ref(false);

const title = computed(() => label(props.device));
const rpms = computed(() => devices.fanRpms(props.device.device_id).slice(0, props.device.fan_count ?? 0));
const hasOwnFan = computed(() => {
  if (rpms.value.some((rpm) => rpm > 0)) turned.value = true;
  return turned.value;
});
const canDescribe = computed(() => (daemon.info?.capabilities ?? []).includes(DESCRIPTION_CAPABILITY));
const options = computed(() => props.groups.map((group) => ({ value: group.device_id, label: label(group) })));
const onRadiator = computed(() =>
  (description.value?.groups ?? [])
    .filter((group) => group.radiator === "cpu_cooler" && props.groups.some((known) => known.device_id === group.device_id))
    .map((group) => group.device_id),
);
const radiatorFans = computed(() =>
  props.groups
    .filter((group) => onRadiator.value.includes(group.device_id))
    .map((group) => ({ id: group.device_id, name: label(group), speeds: devices.fanRpms(group.device_id) })),
);

function label(device: DeviceInfo) {
  return names.label(device.device_id, devices.labels.get(device.device_id) ?? device.name);
}

function speedText(speeds: number[]) {
  return speeds.map((rpm) => t("fans.cooler.rpm", { rpm })).join(" · ");
}

/** The same choice that Describe your PC keeps, so the cooling test and an export know it as well. */
async function choose(chosen: string[]) {
  saving.value = true;
  try {
    const saved = (await tuning.loadDescription()).description;
    for (const id of chosen) {
      if (saved.groups.some((group) => group.device_id === id)) continue;
      saved.groups.push({
        device_id: id,
        label: names.label(id, "").slice(0, 40),
        fan_model: props.groups.find((group) => group.device_id === id)?.name ?? "",
        size_mm: null,
        role: null,
        position: null,
        radiator: null,
        slowest_percent: null,
        notes: "",
      });
    }
    for (const group of saved.groups) {
      if (chosen.includes(group.device_id)) group.radiator = "cpu_cooler";
      else if (group.radiator === "cpu_cooler" && props.groups.some((known) => known.device_id === group.device_id)) group.radiator = null;
    }
    await tuning.saveDescription(saved);
    description.value = saved;
  } catch (error) {
    message.error(String(error));
  } finally {
    saving.value = false;
  }
}

onMounted(async () => {
  if (!canDescribe.value) return;
  try {
    description.value = (await tuning.loadDescription()).description;
  } catch {
    // The entry still tells whether the cooler has a fan.
  }
});
</script>

<template>
  <div class="cooler">
    <div class="head">
      <Fan :size="20" aria-hidden="true" />
      <div class="heading">
        <span class="title">{{ title }}</span>
        <span class="meta">{{ t("fans.cooler.kind") }}</span>
      </div>
    </div>

    <template v-if="hasOwnFan">
      <p class="line">{{ t("fans.cooler.ownFan", { speeds: speedText(rpms) }) }}</p>
      <div><n-button size="small" @click="router.push('/aio')">{{ t("fans.cooler.openCooler") }}</n-button></div>
    </template>
    <template v-else>
      <p class="line">{{ t("fans.cooler.noFan") }}</p>
      <template v-if="canDescribe && groups.length">
        <label class="muted" :for="`radiator-${device.device_id}`">{{ t("fans.cooler.onRadiator") }}</label>
        <n-select
          :value="onRadiator"
          :input-props="{ id: `radiator-${device.device_id}` }"
          multiple
          size="small"
          class="choice"
          :options="options"
          :loading="saving"
          :disabled="saving || !description || !daemon.canWrite"
          :placeholder="t('fans.cooler.choose')"
          @update:value="choose"
        />
        <p v-for="group in radiatorFans" :key="group.id" class="line">
          {{ t("fans.cooler.radiatorFan", { name: group.name, speeds: speedText(group.speeds) }) }}
        </p>
        <p class="hint">{{ t("fans.cooler.radiatorHint") }}</p>
      </template>
    </template>
  </div>
</template>

<style scoped>
.cooler {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: var(--space-4);
  border-radius: 24px;
  border: 1px solid var(--md-outline-variant);
}
.head {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}
.heading {
  display: flex;
  flex-direction: column;
  min-width: 0;
}
.title {
  font-size: 16px;
  font-weight: 600;
}
.meta,
.hint {
  font-size: var(--font-size-sm);
  color: var(--md-on-surface-variant);
}
.line,
.hint {
  margin: 0;
}
.choice {
  max-width: 420px;
}
</style>
