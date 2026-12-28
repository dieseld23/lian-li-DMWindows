<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { AlertCircle, CheckCircle, Loader2, Plus, X } from "lucide-vue-next";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import type { LcdTemplate, SensorCategory, SensorInfo, SensorSourceConfig } from "@/types";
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
}

const ipc = useIpc();
const lcd = useLcdStore();
const t = useTranslate();

const loading = ref(true);
const error = ref("");
const cards = ref<Card[]>([]);
const addedIds = ref<Set<string>>(new Set());
const addingId = ref("");
const addError = ref<{ id: string; text: string } | null>(null);
let disposed = false;
onUnmounted(() => { disposed = true; });

function bind(source: LcdTemplate, detected: Map<SensorCategory, SensorSourceConfig | null>, pump: SensorSourceConfig | null) {
  const template: LcdTemplate = JSON.parse(JSON.stringify(source));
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
  addedIds.value = new Set(installed.map((template) => template.id));
  cards.value = BUILTIN_TEMPLATES.map(({ template, description }) => ({
    ...bind(template, detected, pump),
    description,
    preview: "",
    previewFailed: false,
  }));
}

async function renderPreviews() {
  for (const card of cards.value) {
    if (disposed) return;
    try {
      const { jpeg_base64 } = await ipc.request<{ jpeg_base64: string }>("RenderTemplatePreview", {
        template: card.template,
        width: card.template.base_width,
        height: card.template.base_height,
      });
      card.preview = `data:image/jpeg;base64,${jpeg_base64}`;
    } catch {
      card.previewFailed = true;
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
  void renderPreviews();
});

async function add(card: Card) {
  if (addingId.value) return;
  addingId.value = card.template.id;
  addError.value = null;
  try {
    const current = await ipc.request<LcdTemplate[]>("GetLcdTemplates");
    if (!current.some((template) => template.id === card.template.id)) {
      await lcd.setTemplates([...current, card.template]);
    }
    addedIds.value = new Set([...current.map((template) => template.id), card.template.id]);
  } catch (e) {
    addError.value = { id: card.template.id, text: t("lcd.builtin.addError", { name: card.template.name, error: String(e) }) };
  } finally {
    addingId.value = "";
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
              <div v-if="addError?.id === card.template.id" class="note failed" role="alert">{{ addError.text }}</div>
              <n-button
                size="small"
                type="primary"
                :disabled="addedIds.has(card.template.id) || !!addingId"
                :loading="addingId === card.template.id"
                @click="add(card)"
              >
                <template v-if="addedIds.has(card.template.id)" #icon><CheckCircle :size="14" /></template>
                <template v-else #icon><Plus :size="14" /></template>
                {{ addedIds.has(card.template.id) ? t("lcd.builtin.added") : t("lcd.builtin.add") }}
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
