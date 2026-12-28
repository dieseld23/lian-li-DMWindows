<script setup lang="ts">
import { computed } from "vue";
import type { CurveResponse } from "@/types";
import { useTranslate, type MessageKey } from "@/i18n";
import { responseChoice, responseFor, type ResponseChoice } from "@/components/fans/response";

/** Chooses how a curve reacts to its reading. A response a cooling mode wrote stays until replaced. */
const props = defineProps<{ modelValue: CurveResponse | null | undefined; disabled?: boolean }>();
const emit = defineEmits<{ "update:modelValue": [response: CurveResponse | null] }>();

const t = useTranslate();

const LABELS: Record<ResponseChoice, MessageKey> = {
  plain: "fans.response.plain",
  fast: "fans.response.fast",
  balanced: "fans.response.balanced",
  smooth: "fans.response.smooth",
  tuned: "fans.response.tuned",
};

const choice = computed(() => responseChoice(props.modelValue));

const options = computed(() => {
  const offered: ResponseChoice[] = ["plain", "fast", "balanced", "smooth"];
  if (choice.value === "tuned") offered.push("tuned");
  return offered.map((value) => ({ value, label: t(LABELS[value]) }));
});

const hint = computed(() => {
  const response = props.modelValue;
  if (!response) return t("fans.response.hintPlain");
  if (choice.value !== "tuned") return t("fans.response.hintPreset");
  return t("fans.response.hintTuned", {
    rise: Math.round(response.rise_seconds),
    band: response.band_degrees.toFixed(1),
    hold: Math.round(response.hold_seconds),
  });
});

function onChoice(value: ResponseChoice) {
  if (value === "tuned" || value === choice.value) return;
  emit("update:modelValue", responseFor(value));
}
</script>

<template>
  <div class="response">
    <label class="muted">{{ t("fans.response.label") }}</label>
    <n-select size="small" :value="choice" :options="options" :disabled="disabled" @update:value="onChoice" />
    <span class="response-hint">{{ hint }}</span>
  </div>
</template>

<style scoped>
.response {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  min-width: 0;
}
.response-hint {
  font-size: var(--font-size-xs);
  line-height: 1.45;
  color: var(--md-on-surface-variant);
}
</style>
