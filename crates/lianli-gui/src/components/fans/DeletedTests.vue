<script setup lang="ts">
import { computed } from "vue";
import { useMessage } from "naive-ui";
import { PART_NAME_KEYS } from "@/components/fans/coolingModes";
import { useDaemonStore } from "@/stores/daemon";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";

const daemon = useDaemonStore();
const tuning = useTuningStore();
const message = useMessage();
const t = useTranslate();

const deleted = computed(() => tuning.view?.deleted ?? []);
const list = computed(() => deleted.value.map((part) => t(PART_NAME_KEYS[part])).join(t("tuning.import.separator")));

function bringBack() {
  tuning.bringBack().catch((error) => message.error(String(error)));
}
</script>

<template>
  <div v-if="deleted.length" class="deleted">
    <n-button size="small" round :disabled="!daemon.canWrite || tuning.running || tuning.busy" @click="bringBack">
      {{ t("tuning.findings.bringBack") }}
    </n-button>
    <span class="hint">{{ t("tuning.findings.deletedList", { parts: list }) }}</span>
  </div>
</template>

<style scoped>
.deleted {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-3);
}
</style>
