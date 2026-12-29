<script setup lang="ts">
import { computed } from "vue";
import SegmentedControl from "@/components/common/SegmentedControl.vue";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";

/** Whether the Sound test also holds steady speeds for a close look. */
const enhanced = defineModel<boolean>({ required: true });

const tuning = useTuningStore();
const t = useTranslate();

const detail = computed<"normal" | "enhanced">({
  get: () => (enhanced.value ? "enhanced" : "normal"),
  set: (value) => (enhanced.value = value === "enhanced"),
});
const options = computed(() => [
  { value: "normal" as const, label: t("tuning.detail.normal") },
  { value: "enhanced" as const, label: t("tuning.detail.enhanced") },
]);
</script>

<template>
  <div class="detail">
    <SegmentedControl v-model="detail" :options="options" :label="t('tuning.detail.label')" size="small" />
    <p class="hint">{{ t(enhanced ? "tuning.detail.enhancedHint" : "tuning.detail.normalHint") }}</p>
    <p v-if="enhanced && tuning.view?.sound_addable" class="hint">{{ t("tuning.detail.adds") }}</p>
  </div>
</template>

<style scoped>
.detail {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-1);
}
.hint {
  margin: 0;
}
</style>
