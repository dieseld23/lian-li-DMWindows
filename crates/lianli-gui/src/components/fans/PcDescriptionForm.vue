<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useMessage } from "naive-ui";
import { useConfigStore } from "@/stores/config";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useDevicesStore } from "@/stores/devices";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import { MODES, MODE_KEYS } from "@/components/fans/coolingModes";
import type { GroupDescription, PcDescription } from "@/types";

/** What the user knows about the PC. The test uses the fan directions, and an export carries the rest. */
const emit = defineEmits<{ close: [] }>();

const MAX_TEXT = 500;
const MAX_LABEL = 40;

const config = useConfigStore();
const devices = useDevicesStore();
const names = useDeviceNamesStore();
const tuning = useTuningStore();
const message = useMessage();
const t = useTranslate();

const pc = ref<PcDescription | null>(null);
const shown = ref<GroupDescription[]>([]);
const saving = ref(false);

const roles = computed(() => [
  { value: "intake", label: t("tuning.describe.intake") },
  { value: "exhaust", label: t("tuning.describe.exhaust") },
]);
const positions = computed(() => [
  { value: "front", label: t("tuning.describe.front") },
  { value: "top", label: t("tuning.describe.top") },
  { value: "rear", label: t("tuning.describe.rear") },
  { value: "bottom", label: t("tuning.describe.bottom") },
  { value: "side", label: t("tuning.describe.side") },
  { value: "other", label: t("tuning.describe.other") },
]);
const radiators = computed(() => [
  { value: "cpu_cooler", label: t("tuning.describe.radiatorCpu") },
  { value: "graphics_card", label: t("tuning.describe.radiatorGpu") },
]);
const bothers = computed(() => [
  { value: "steady_noise", label: t("tuning.describe.steadyNoise") },
  { value: "changing_noise", label: t("tuning.describe.changingNoise") },
]);
const wishes = MODES.filter((mode) => mode !== "full");

/** The name typed here, or the one the Fans page shows, so the groups can be told apart. */
function heading(group: GroupDescription, index: number) {
  const listed = devices.labels.get(group.device_id);
  return group.label || listed || t("tuning.describe.groupFallback", { number: index + 1 });
}

function graphicsCardName() {
  const suffix = ": Temp";
  const card = config.sensors.find((sensor) => sensor.display_name?.endsWith(suffix));
  return card?.display_name?.slice(0, -suffix.length) ?? "";
}

function report(error: unknown) {
  message.error(String(error));
}

onMounted(async () => {
  try {
    const view = await tuning.loadDescription();
    const saved = view.description;
    saved.cpu ||= view.known_cpu ?? "";
    saved.graphics_card ||= graphicsCardName();
    // Groups that are away stay in the description and out of the form.
    shown.value = view.known_groups.map((group) => {
      const known = saved.groups.find((entry) => entry.device_id === group.device_id);
      if (known) return known;
      const added: GroupDescription = {
        device_id: group.device_id,
        label: names.label(group.device_id, "").slice(0, MAX_LABEL),
        fan_model: group.device_type,
        size_mm: null,
        role: null,
        position: null,
        radiator: null,
        slowest_percent: null,
        notes: "",
      };
      saved.groups.push(added);
      return added;
    });
    pc.value = saved;
  } catch (error) {
    report(error);
    emit("close");
  }
});

async function save() {
  if (!pc.value) return;
  saving.value = true;
  try {
    await tuning.saveDescription(pc.value);
    message.success(t("tuning.describe.saved"));
    emit("close");
  } catch (error) {
    report(error);
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <div class="describe">
    <p class="hint">{{ t("tuning.describe.intro") }}</p>
    <n-spin v-if="!pc" size="small" />
    <template v-else>
      <fieldset v-for="(group, index) in shown" :key="group.device_id" class="group">
        <legend>{{ heading(group, index) }}</legend>
        <div class="grid">
          <label>
            <span class="muted">{{ t("tuning.describe.label") }}</span>
            <n-input v-model:value="group.label" size="small" :maxlength="MAX_LABEL" :placeholder="t('tuning.describe.labelPlaceholder')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.fanModel") }}</span>
            <n-input v-model:value="group.fan_model" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.size") }}</span>
            <n-input-number v-model:value="group.size_mm" size="small" :min="40" :max="230" :placeholder="t('tuning.describe.sizePlaceholder')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.direction") }}</span>
            <n-select v-model:value="group.role" size="small" clearable :options="roles" :placeholder="t('tuning.describe.choose')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.position") }}</span>
            <n-select v-model:value="group.position" size="small" clearable :options="positions" :placeholder="t('tuning.describe.choose')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.radiator") }}</span>
            <n-select v-model:value="group.radiator" size="small" clearable :options="radiators" :placeholder="t('tuning.describe.noRadiator')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.slowest") }}</span>
            <n-input-number v-model:value="group.slowest_percent" size="small" :min="1" :max="100" :precision="0" :placeholder="t('tuning.describe.slowestPlaceholder')" />
          </label>
        </div>
        <label>
          <span class="muted">{{ t("tuning.describe.notes") }}</span>
          <n-input v-model:value="group.notes" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.notesPlaceholder')" />
        </label>
      </fieldset>
      <p v-if="shown.length" class="hint">{{ t("tuning.describe.slowestHint") }}</p>

      <fieldset class="group">
        <legend>{{ t("tuning.describe.pc") }}</legend>
        <div class="grid">
          <label>
            <span class="muted">{{ t("tuning.describe.cpu") }}</span>
            <n-input v-model:value="pc.cpu" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.graphicsCard") }}</span>
            <n-input v-model:value="pc.graphics_card" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.case") }}</span>
            <n-input v-model:value="pc.case" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.cooler") }}</span>
            <n-input v-model:value="pc.cooler" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
          </label>
        </div>
        <label>
          <span class="muted">{{ t("tuning.describe.obstructions") }}</span>
          <n-input v-model:value="pc.obstructions" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
        </label>
        <label v-if="tuning.microphoneAvailable">
          <span class="muted">{{ t("tuning.describe.microphonePlace") }}</span>
          <n-input v-model:value="pc.microphone_place" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
        </label>
        <label>
          <span class="muted">{{ t("tuning.describe.comments") }}</span>
          <n-input
            v-model:value="pc.comments"
            type="textarea"
            size="small"
            :maxlength="MAX_TEXT"
            :autosize="{ minRows: 2, maxRows: 6 }"
            :placeholder="t('tuning.describe.commentsPlaceholder')"
          />
        </label>
      </fieldset>

      <fieldset class="group">
        <legend>{{ t("tuning.describe.wants") }}</legend>
        <div class="grid">
          <label>
            <span class="muted">{{ t("tuning.describe.cpuMax") }}</span>
            <n-input-number v-model:value="pc.wants.cpu_max_c" size="small" :min="40" :max="110" :placeholder="t('tuning.describe.optionalDegrees')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.gpuMax") }}</span>
            <n-input-number v-model:value="pc.wants.gpu_max_c" size="small" :min="40" :max="110" :placeholder="t('tuning.describe.optionalDegrees')" />
          </label>
          <label>
            <span class="muted">{{ t("tuning.describe.bothers") }}</span>
            <n-select v-model:value="pc.wants.bothered_by" size="small" clearable :options="bothers" :placeholder="t('tuning.describe.choose')" />
          </label>
        </div>
        <label v-for="mode in wishes" :key="mode">
          <span class="muted">{{ t("tuning.describe.modeWish", { mode: t(MODE_KEYS[mode]) }) }}</span>
          <n-input v-model:value="pc.wants.per_mode[mode]" size="small" :maxlength="MAX_TEXT" :placeholder="t('tuning.describe.optional')" />
        </label>
      </fieldset>

      <div class="actions">
        <n-button round type="primary" :loading="saving" @click="save">{{ t("tuning.describe.save") }}</n-button>
        <n-button round quaternary @click="emit('close')">{{ t("common.cancel") }}</n-button>
      </div>
    </template>
  </div>
</template>

<style scoped>
.describe,
.group,
.group label {
  display: flex;
  flex-direction: column;
}
.describe {
  gap: var(--space-4);
}
.describe .hint {
  margin: 0;
}
.group {
  gap: var(--space-3);
  margin: 0;
  padding: var(--space-3) var(--space-4) var(--space-4);
  border: 1px solid var(--border);
  border-radius: var(--radius-card);
  min-width: 0;
}
.group legend {
  padding: 0 var(--space-2);
  font-weight: 600;
}
.group label {
  gap: var(--space-1);
  min-width: 0;
}
.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
  gap: var(--space-3);
}
.actions {
  display: flex;
  gap: var(--space-3);
}
</style>
