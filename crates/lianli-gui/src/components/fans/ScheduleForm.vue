<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { useMessage } from "naive-ui";
import MicrophonePicker from "@/components/fans/MicrophonePicker.vue";
import SoundDetail from "@/components/fans/SoundDetail.vue";
import { PART_NAME_KEYS } from "@/components/fans/coolingModes";
import { useDaemonStore } from "@/stores/daemon";
import { useLanguageStore } from "@/stores/language";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import type { TuningPart } from "@/types";

const emit = defineEmits<{ close: [] }>();

/** In the order they run. */
const PARTS: TuningPart[] = ["sound", "fans_cpu", "pump", "modes", "quick"];
/** The app waits this long between two tests. */
const BETWEEN_SECONDS = 180;

const daemon = useDaemonStore();
const language = useLanguageStore();
const tuning = useTuningStore();
const message = useMessage();
const t = useTranslate();

const chosen = ref<TuningPart[]>([]);
const includeCard = ref(false);
const enhanced = ref(false);
const when = ref<"away" | "time">("away");
const at = ref<number | null>(new Date().setHours(1, 0, 0, 0));
const saving = ref(false);
const seconds = ref<Partial<Record<TuningPart, number | null>>>({});

const offered = computed(() =>
  PARTS.filter((part) => {
    if (part === "pump") return tuning.view?.pump_testable ?? false;
    if (part === "sound") return tuning.microphoneAvailable;
    if (part === "quick") return (daemon.info?.capabilities ?? []).includes("quick_calibration");
    if (part === "modes") return (daemon.info?.capabilities ?? []).includes("mode_check");
    return true;
  }),
);
/** These start from what the fans part found. */
const needsFans = computed(
  () => (chosen.value.includes("pump") || chosen.value.includes("modes")) && !chosen.value.includes("fans_cpu") && !tuning.view?.profile,
);
const LISTENING: TuningPart[] = ["sound", "quick", "modes"];
const listens = computed(() => LISTENING.some((part) => chosen.value.includes(part)));
const twelveHours = computed(() => new Intl.DateTimeFormat(language.locale, { hour: "numeric" }).resolvedOptions().hour12 ?? false);
/** The next time the clock shows the chosen hour. */
const begins = computed(() => {
  if (when.value === "away" || at.value === null) return null;
  const picked = new Date(at.value);
  const next = new Date();
  next.setHours(picked.getHours(), picked.getMinutes(), 0, 0);
  if (next.getTime() <= Date.now()) next.setDate(next.getDate() + 1);
  return next;
});
const total = computed(() => {
  const each = chosen.value.map((part) => seconds.value[part] ?? 0);
  return each.reduce((sum, one) => sum + one, 0) + BETWEEN_SECONDS * Math.max(0, chosen.value.length - 1);
});
const ready = computed(() => chosen.value.length > 0 && !needsFans.value && (when.value === "away" || begins.value !== null) && daemon.canWrite);

function lasts(length: number) {
  const minutes = Math.max(1, Math.round(length / 60));
  if (minutes < 90) return t("tuning.schedule.minutes", { minutes });
  return t("tuning.schedule.hours", { hours: (minutes / 60).toLocaleString(language.locale, { maximumFractionDigits: 1 }) });
}
const summary = computed(() => {
  if (!chosen.value.length) return "";
  const length = lasts(total.value);
  if (when.value === "away") return t("tuning.schedule.summaryAway", { length });
  if (!begins.value) return "";
  const time = begins.value.toLocaleString(language.locale, { weekday: "long", hour: "numeric", minute: "2-digit" });
  return t("tuning.schedule.summaryTime", { time, length });
});

async function save() {
  saving.value = true;
  try {
    await tuning.setSchedule({
      parts: chosen.value,
      begins_unix: begins.value ? Math.floor(begins.value.getTime() / 1000) : null,
      microphone: tuning.microphone,
      use_microphone: tuning.microphoneAvailable,
      include_card: withCard(),
      enhanced: enhanced.value,
    });
    emit("close");
  } catch (error) {
    message.error(String(error));
  } finally {
    saving.value = false;
  }
}

function withCard() {
  return includeCard.value && (tuning.view?.card_testable ?? false);
}
async function estimate(part: TuningPart) {
  const sound = part === "sound";
  const [card, close] = [sound && withCard(), sound && enhanced.value];
  const length = await tuning.estimate({
    part,
    depth: "quick",
    use_microphone: sound || (LISTENING.includes(part) && tuning.microphoneAvailable),
    include_gpu: false,
    include_pump: true,
    include_card: card,
    enhanced: close,
  });
  // A choice made meanwhile asked again.
  if (!sound || (card === withCard() && close === enhanced.value)) seconds.value[part] = length;
}

watch([includeCard, enhanced], () => void estimate("sound"));
onMounted(async () => {
  for (const part of offered.value) await estimate(part);
});
</script>

<template>
  <div class="schedule">
    <h3>{{ t("tuning.schedule.title") }}</h3>
    <p class="hint">{{ t("tuning.schedule.intro") }}</p>

    <n-checkbox-group v-model:value="chosen" class="parts">
      <n-checkbox v-for="part in offered" :key="part" :value="part">
        {{ t(PART_NAME_KEYS[part]) }}
        <span v-if="seconds[part]" class="hint">{{ lasts(seconds[part]!) }}</span>
      </n-checkbox>
    </n-checkbox-group>
    <p v-if="needsFans" class="hint">{{ t("tuning.schedule.needsFans") }}</p>
    <SoundDetail v-if="chosen.includes('sound')" v-model="enhanced" />
    <n-checkbox v-if="chosen.includes('sound') && tuning.view?.card_testable" v-model:checked="includeCard">
      {{ t("tuning.card.includeCard") }}
    </n-checkbox>
    <MicrophonePicker v-if="listens && tuning.microphoneAvailable" />
    <p class="hint">{{ t("tuning.schedule.noGame") }}</p>

    <n-radio-group v-model:value="when" class="when">
      <n-radio value="away">{{ t("tuning.schedule.whenAway") }}</n-radio>
      <n-radio value="time">{{ t("tuning.schedule.whenTime") }}</n-radio>
    </n-radio-group>
    <n-time-picker
      v-if="when === 'time'"
      v-model:value="at"
      class="time"
      :format="twelveHours ? 'h:mm a' : 'HH:mm'"
      :use-12-hours="twelveHours"
      :actions="null"
      :placeholder="t('tuning.schedule.pickTime')"
    />
    <p class="hint">{{ t("tuning.schedule.rules") }}</p>
    <p v-if="summary" role="status">{{ summary }}</p>

    <div class="actions">
      <n-button round type="primary" :disabled="!ready" :loading="saving" @click="save">{{ t("tuning.schedule.save") }}</n-button>
      <n-button round quaternary @click="emit('close')">{{ t("common.cancel") }}</n-button>
    </div>
  </div>
</template>

<style scoped>
.schedule {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-3);
}
h3,
p {
  margin: 0;
}
h3 {
  font-size: var(--font-size-md, 1rem);
}
.parts,
.when {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
}
.time {
  width: 160px;
}
.actions {
  display: flex;
  gap: var(--space-3);
}
</style>
