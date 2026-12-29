<script setup lang="ts">
import { computed } from "vue";
import { PART_NAME_KEYS } from "@/components/fans/coolingModes";
import { useTuningText } from "@/components/fans/tuningText";
import { useLanguageStore } from "@/stores/language";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate, type MessageKey } from "@/i18n";
import type { ScheduledTest, ScheduleWaitsFor } from "@/types";

const WAIT_KEYS: Record<Exclude<ScheduleWaitsFor, "time">, MessageKey> = {
  user: "tuning.schedule.waitsUser",
  programs: "tuning.schedule.waitsPrograms",
  pause: "tuning.schedule.waitsPause",
  daemon: "tuning.schedule.waitsDaemon",
};

const language = useLanguageStore();
const tuning = useTuningStore();
const { localized } = useTuningText();
const t = useTranslate();

const waits = computed(() => {
  const schedule = tuning.schedule;
  if (!schedule || schedule.over || schedule.entries.some((entry) => entry.state === "running")) return "";
  const waitsFor = schedule.waits_for;
  if (waitsFor === "time" && schedule.begins_unix) {
    const time = new Date(schedule.begins_unix * 1000).toLocaleString(language.locale, { weekday: "long", hour: "numeric", minute: "2-digit" });
    return t("tuning.schedule.waitsTime", { time });
  }
  return waitsFor && waitsFor !== "time" ? t(WAIT_KEYS[waitsFor]) : t("tuning.schedule.waitsQuiet");
});

function result(entry: ScheduledTest) {
  switch (entry.state) {
    case "waiting":
      return t(entry.tries ? "tuning.schedule.stateAgain" : "tuning.schedule.stateWaiting");
    case "running":
      return t("tuning.schedule.stateRunning");
    case "finished":
      return t("tuning.schedule.stateFinished");
    case "busy":
      return t("tuning.schedule.stateBusy");
    case "missed":
      return t("tuning.schedule.stateMissed");
    case "cut_off":
      return t("tuning.schedule.stateCutOff");
    case "stopped":
      return t("tuning.schedule.stateStopped");
    case "failed":
      return t("tuning.schedule.stateFailed", { reason: localized(entry.error ?? "", entry.ui) });
  }
}
</script>

<template>
  <div v-if="tuning.schedule" class="schedule" role="status">
    <strong>{{ t(tuning.schedule.over ? "tuning.schedule.done" : "tuning.schedule.planned") }}</strong>
    <ul>
      <li v-for="entry in tuning.schedule.entries" :key="entry.part">
        {{ t("tuning.schedule.entry", { part: t(PART_NAME_KEYS[entry.part]), result: result(entry) }) }}
      </li>
    </ul>
    <p v-if="waits" class="hint">{{ waits }}</p>
    <n-button size="small" round @click="tuning.clearSchedule()">
      {{ t(tuning.schedule.over ? "tuning.schedule.dismiss" : "tuning.schedule.drop") }}
    </n-button>
  </div>
</template>

<style scoped>
.schedule {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-2);
  padding: var(--space-3);
  border: 1px solid var(--border);
  border-radius: var(--radius-md, 8px);
}
ul,
p {
  margin: 0;
}
ul {
  padding-left: var(--space-5);
}
</style>
