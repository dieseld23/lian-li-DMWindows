<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useMessage } from "naive-ui";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";

const tuning = useTuningStore();
const message = useMessage();
const t = useTranslate();

const scanning = ref(false);
const options = computed(() => tuning.microphones.map((name) => ({ value: name, label: name })));

async function scan() {
  scanning.value = true;
  try {
    await tuning.scanMicrophones();
  } catch (error) {
    message.error(String(error));
  } finally {
    scanning.value = false;
  }
}

onMounted(() => void scan());
</script>

<template>
  <div class="picker">
    <n-select
      v-model:value="tuning.microphone"
      size="small"
      class="microphone"
      clearable
      :options="options"
      :placeholder="t('tuning.card.microphoneDefault')"
      :aria-label="t('tuning.card.microphone')"
    />
    <n-button size="small" :loading="scanning" :aria-label="t('tuning.card.microphoneRefresh')" @click="scan">
      {{ t("common.refresh") }}
    </n-button>
    <slot />
  </div>
</template>

<style scoped>
.picker {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-3);
}
.microphone {
  width: 280px;
  max-width: 100%;
}
</style>
