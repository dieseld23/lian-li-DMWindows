<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { AlertCircle, CheckCircle, Clock, Loader2, Plus, X } from "lucide-vue-next";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import type { LcdTemplate, SensorCategory, SensorInfo, SensorSourceConfig } from "@/types";
import SegmentedControl from "@/components/common/SegmentedControl.vue";
import {
  applyClockStyle,
  DATE_STYLES,
  dateExample,
  loadClockStyle,
  saveClockStyle,
  type ClockStyle,
  type DateStyle,
  type HourStyle,
} from "@/constants/builtinClock";
import { BUILTIN_TEMPLATES } from "@/constants/builtinTemplates";
import { useIpc } from "@/composables/useIpc";
import { useLcdStore } from "@/stores/lcd";
import { isSensorCategory, sourceToConfig } from "@/stores/sensorOptions";
import { useTranslate, type MessageKey } from "@/i18n";

interface Card {
  template: LcdTemplate;
  description: MessageKey;
  unmatched: boolean;
  preview: string;
  previewFailed: boolean;
  renders: number;
}

type CardState = "new" | "outdated" | "added";

const STATE_LABELS: Record<CardState, MessageKey> = {
  new: "lcd.builtin.add",
  outdated: "lcd.builtin.updateClock",
  added: "lcd.builtin.added",
};

const ipc = useIpc();
const lcd = useLcdStore();
const t = useTranslate();

const loading = ref(true);
const error = ref("");
const cards = ref<Card[]>([]);
const saved = ref<LcdTemplate[]>([]);
const savingId = ref("");
const saveError = ref<{ id: string; text: string } | null>(null);
const style = ref<ClockStyle>(loadClockStyle());
let disposed = false;
onUnmounted(() => { disposed = true; });

const hourOptions = computed<{ value: HourStyle; label: string }[]>(() => [
  { value: "12", label: t("lcd.builtin.hour12") },
  { value: "24", label: t("lcd.builtin.hour24") },
]);
const dateOptions = computed(() => {
  const now = new Date();
  return DATE_STYLES.map((value) => ({ value, label: dateExample(value, now) }));
});

function copyOf(template: LcdTemplate): LcdTemplate {
  return JSON.parse(JSON.stringify(template));
}

const states = computed(() => new Map(cards.value.map((card): [string, CardState] => {
  const mine = saved.value.find((template) => template.id === card.template.id);
  if (!mine) return [card.template.id, "new"];
  return [card.template.id, applyClockStyle(copyOf(mine), style.value) ? "outdated" : "added"];
})));

function bind(source: LcdTemplate, detected: Map<SensorCategory, SensorSourceConfig | null>, pump: SensorSourceConfig | null) {
  const template = copyOf(source);
  let unmatched = false;
  for (const widget of template.widgets) {
    if (!widget.kind?.source) continue;
    if (isSensorCategory(widget.sensor_category)) {
      const found = detected.get(widget.sensor_category);
      if (found) {
        widget.kind.source = found;
        delete widget.sensor_category;
      } else {
        unmatched = true;
      }
    } else if (widget.kind.source.type === "aio_pump") {
      if (pump) widget.kind.source = pump;
      else unmatched = true;
    }
  }
  applyClockStyle(template, style.value);
  return { template, unmatched };
}

async function load() {
  const categories = [...new Set(
    BUILTIN_TEMPLATES.flatMap(({ template }) => template.widgets.map((widget) => widget.sensor_category).filter(isSensorCategory)),
  )];
  const [installed, sensors, suggestions] = await Promise.all([
    ipc.request<LcdTemplate[]>("GetLcdTemplates"),
    ipc.request<SensorInfo[]>("ListSensors"),
    lcd.suggestSensorSources(categories),
  ]);
  const detected = new Map(categories.map((category, index) => [category, suggestions[index] ?? null]));
  const pumpSensor = sensors.find((sensor) => sensor.source.type === "aio_pump");
  const pump = pumpSensor ? sourceToConfig(pumpSensor.source) : null;
  saved.value = installed;
  cards.value = BUILTIN_TEMPLATES.map(({ template, description }) => ({
    ...bind(template, detected, pump),
    description,
    preview: "",
    previewFailed: false,
    renders: 0,
  }));
}

async function renderPreviews(list: Card[]) {
  for (const card of list) {
    if (disposed) return;
    const render = ++card.renders;
    try {
      const { jpeg_base64 } = await ipc.request<{ jpeg_base64: string }>("RenderTemplatePreview", {
        template: card.template,
        width: card.template.base_width,
        height: card.template.base_height,
      });
      if (render !== card.renders) continue;
      card.preview = `data:image/jpeg;base64,${jpeg_base64}`;
      card.previewFailed = false;
    } catch {
      if (render === card.renders) card.previewFailed = true;
    }
  }
}

onMounted(async () => {
  try {
    await load();
  } catch (e) {
    error.value = t("lcd.builtin.loadError", { error: String(e) });
    return;
  } finally {
    loading.value = false;
  }
  void renderPreviews(cards.value);
});

function setStyle(change: Partial<ClockStyle>) {
  style.value = { ...style.value, ...change };
  saveClockStyle(style.value);
  void renderPreviews(cards.value.filter((card) => applyClockStyle(card.template, style.value)));
}

async function save(card: Card) {
  if (savingId.value) return;
  const id = card.template.id;
  savingId.value = id;
  saveError.value = null;
  let updating = false;
  try {
    const current = await ipc.request<LcdTemplate[]>("GetLcdTemplates");
    const mine = current.find((template) => template.id === id);
    updating = !!mine;
    let next = current;
    if (!mine) {
      next = [...current, copyOf(card.template)];
    } else {
      const restyled = copyOf(mine);
      if (applyClockStyle(restyled, style.value)) next = current.map((template) => (template === mine ? restyled : template));
    }
    if (next !== current) await lcd.setTemplates(next);
    saved.value = next;
  } catch (e) {
    const key: MessageKey = updating ? "lcd.builtin.updateError" : "lcd.builtin.addError";
    saveError.value = { id, text: t(key, { name: card.template.name, error: String(e) }) };
  } finally {
    savingId.value = "";
  }
}

function closeWindow() {
  void getCurrentWebviewWindow().close();
}
</script>

<template>
  <div class="builtin-window">
    <div class="topbar">
      <span class="title">{{ t("lcd.builtin.title") }}</span>
      <div class="spacer" />
      <n-button size="small" quaternary @click="closeWindow"><template #icon><X :size="14" /></template>{{ t("common.close") }}</n-button>
    </div>

    <div class="content">
      <div v-if="loading" class="state">
        <Loader2 :size="28" class="spin" />
        <span>{{ t("lcd.builtin.loading") }}</span>
      </div>
      <template v-else>
        <p class="intro">{{ t("lcd.builtin.intro") }}</p>
        <p v-if="error" class="error" role="alert"><AlertCircle :size="16" /> {{ error }}</p>
        <div v-else class="clock-options">
          <span class="option-label">{{ t("lcd.builtin.clockTime") }}</span>
          <SegmentedControl
            size="small"
            :model-value="style.hours"
            :options="hourOptions"
            :label="t('lcd.builtin.clockTime')"
            @update:model-value="(v: HourStyle) => setStyle({ hours: v })"
          />
          <span class="option-label">{{ t("lcd.builtin.dateFormat") }}</span>
          <n-select
            size="small"
            class="date-select"
            :value="style.date"
            :options="dateOptions"
            :aria-label="t('lcd.builtin.dateFormat')"
            @update:value="(v: DateStyle) => setStyle({ date: v })"
          />
          <span class="clock-note muted">{{ t("lcd.builtin.clockNote") }}</span>
        </div>
        <div class="grid">
          <div v-for="card in cards" :key="card.template.id" class="card tpl-card">
            <div class="preview">
              <img v-if="card.preview" :src="card.preview" :alt="t('lcd.builtin.previewOf', { name: card.template.name })" />
              <span v-else-if="card.previewFailed" class="preview-note">{{ t("lcd.builtin.previewUnavailable") }}</span>
              <Loader2 v-else :size="22" class="spin" aria-hidden="true" />
            </div>
            <div class="info">
              <div class="name">{{ card.template.name }}</div>
              <div class="badges">
                <span class="badge">{{ card.template.base_width }}×{{ card.template.base_height }}</span>
              </div>
              <div class="desc muted">{{ t(card.description) }}</div>
              <div v-if="card.unmatched" class="note">{{ t("lcd.builtin.unmatched") }}</div>
              <div v-if="saveError?.id === card.template.id" class="note failed" role="alert">{{ saveError.text }}</div>
              <n-button
                size="small"
                type="primary"
                :disabled="states.get(card.template.id) === 'added' || !!savingId"
                :loading="savingId === card.template.id"
                @click="save(card)"
              >
                <template v-if="states.get(card.template.id) === 'added'" #icon><CheckCircle :size="14" /></template>
                <template v-else-if="states.get(card.template.id) === 'outdated'" #icon><Clock :size="14" /></template>
                <template v-else #icon><Plus :size="14" /></template>
                {{ t(STATE_LABELS[states.get(card.template.id) ?? "new"]) }}
              </n-button>
            </div>
          </div>
        </div>
      </template>
    </div>
  </div>
</template>

<style scoped>
.builtin-window { display: flex; flex-direction: column; height: 100vh; width: 100vw; background: var(--md-surface); }
.topbar { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) var(--space-3); padding: 20px 28px 12px; }
.title { font-family: var(--font-display); font-size: 28px; font-weight: 600; letter-spacing: -0.3px; }
.spacer { flex: 1; }
.content { flex: 1; overflow-y: auto; padding: var(--space-1) 28px 28px; }
.intro { margin: 0 0 var(--space-4); max-width: 72ch; color: var(--md-on-surface-variant); font-size: var(--font-size-sm); line-height: 1.5; }
.clock-options { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) var(--space-3); margin: 0 0 var(--space-4); }
.option-label { font-size: var(--font-size-sm); font-weight: 600; }
.date-select { width: 190px; }
.clock-note { flex-basis: 100%; font-size: var(--font-size-xs); line-height: 1.4; }
.error { display: flex; align-items: center; gap: var(--space-2); margin: 0 0 var(--space-4); color: var(--danger); overflow-wrap: anywhere; }
.state { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--space-2); padding: var(--space-8); color: var(--md-on-surface-variant); }
.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: var(--space-4); }
.tpl-card { padding: 0; display: flex; flex-direction: column; overflow: hidden; border-radius: 24px; border: 1px solid var(--md-outline-variant); }
.preview { display: flex; align-items: center; justify-content: center; aspect-ratio: 1 / 1; background: #050507; color: var(--md-on-surface-variant); }
.preview img { width: 100%; height: 100%; object-fit: contain; }
.preview-note { font-size: var(--font-size-xs); }
.info { display: flex; flex-direction: column; gap: var(--space-2); flex: 1; padding: var(--space-3) var(--space-4) var(--space-4); }
.info .n-button { align-self: flex-start; margin-top: auto; }
.name { font-family: var(--font-display); font-weight: 600; font-size: 17px; }
.badges { display: flex; gap: var(--space-1); flex-wrap: wrap; }
.badge { font-size: 11px; font-weight: 700; background: var(--md-secondary-container); padding: 3px 9px; border-radius: 8px; color: var(--md-on-secondary-container); }
.desc { font-size: 13px; line-height: 1.45; }
.note { font-size: var(--font-size-xs); line-height: 1.4; color: var(--warning); overflow-wrap: anywhere; }
.failed { color: var(--danger); }
.spin { animation: spin 1s linear infinite; }
@keyframes spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .spin { animation: none; } }
</style>
