<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useMessage } from "naive-ui";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import { invoke } from "@/utils/backendText";
import { MODES, MODE_KEYS } from "@/components/fans/coolingModes";
import ImportNotes from "@/components/fans/ImportNotes.vue";
import type { ImportedSet } from "@/types";

/** Checks an answer with the daemon and shows what would come of it before anything is kept. */
const emit = defineEmits<{ close: [] }>();

const tuning = useTuningStore();
const message = useMessage();
const t = useTranslate();

const text = ref("");
const checked = ref<ImportedSet | null>(null);
const problem = ref("");
const busy = ref(false);

const accepted = computed(() => {
  const offered = new Set(checked.value?.modes.map((plan) => plan.mode) ?? []);
  return MODES.filter((mode) => offered.has(mode)).map((mode) => t(MODE_KEYS[mode]));
});

watch(text, () => {
  checked.value = null;
  problem.value = "";
});

async function openFile() {
  try {
    const read = await invoke<string | null>("tuning_open_answer", { title: t("tuning.import.openTitle") });
    if (read !== null) text.value = read;
  } catch (error) {
    problem.value = String(error);
  }
}

async function run(work: () => Promise<void>) {
  busy.value = true;
  problem.value = "";
  try {
    await work();
  } catch (error) {
    problem.value = String(error);
  } finally {
    busy.value = false;
  }
}

function check() {
  const asked = text.value;
  return run(async () => {
    const result = await tuning.checkAnswer(asked);
    if (asked === text.value) checked.value = result;
  });
}

function keep() {
  return run(async () => {
    await tuning.importAnswer(text.value);
    message.success(t("tuning.import.done"));
    emit("close");
  });
}
</script>

<template>
  <div class="import">
    <p class="hint">{{ t("tuning.import.intro") }}</p>
    <n-input
      v-model:value="text"
      type="textarea"
      :placeholder="t('tuning.import.placeholder')"
      :input-props="{ 'aria-label': t('tuning.import.placeholder'), spellcheck: false }"
      :autosize="{ minRows: 4, maxRows: 14 }"
    />
    <n-alert v-if="problem" type="error" :show-icon="false">{{ problem }}</n-alert>
    <template v-if="checked">
      <n-alert v-if="accepted.length" type="success" :show-icon="false">
        {{ t("tuning.import.accepted", { modes: accepted.join(t("tuning.import.separator")) }) }}
      </n-alert>
      <n-alert v-else type="error" :show-icon="false">{{ t("tuning.import.noneAccepted") }}</n-alert>
      <ImportNotes :notes="checked.notes" />
    </template>
    <div class="actions">
      <n-button v-if="!checked" round type="primary" :disabled="!text.trim()" :loading="busy" @click="check">
        {{ t("tuning.import.check") }}
      </n-button>
      <n-button v-else round type="primary" :disabled="!accepted.length" :loading="busy" @click="keep">
        {{ t("tuning.import.use") }}
      </n-button>
      <n-button round :disabled="busy" @click="openFile">{{ t("tuning.import.open") }}</n-button>
      <n-button round quaternary @click="emit('close')">{{ t("common.cancel") }}</n-button>
    </div>
  </div>
</template>

<style scoped>
.import {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.import .hint {
  margin: 0;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-3);
}
</style>
