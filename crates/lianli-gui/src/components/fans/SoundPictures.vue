<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useThemeStore } from "@/stores/theme";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import type { CoolingProfile, PictureRow, SoundPicture, SoundPictures } from "@/types";

/** Pitch across, speed upwards, louder is stronger. A row can be picked to see it as a curve. */
const props = defineProps<{ profile: CoolingProfile }>();

const WIDTH = 720;
const LEFT = 48;
const RIGHT = 12;
const MAP_HEIGHT = 240;
const CURVE_HEIGHT = 180;
const FOOT = 24;
const PITCHES = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
/** The softest part of the colors is what most of the picture is made of. */
const QUIET_SHARE = 0.4;

const names = useDeviceNamesStore();
const tuning = useTuningStore();
const theme = useThemeStore();
const t = useTranslate();

const data = ref<SoundPictures | null>(null);
const chosen = ref(0);
const row = ref(0);
const canvas = ref<HTMLCanvasElement | null>(null);
const hover = ref<{ band: number; row: number; x: number } | null>(null);

const pictures = computed(() => data.value?.pictures ?? []);
const options = computed(() => pictures.value.map((picture, value) => ({ value, label: title(picture) })));
const picture = computed<SoundPicture | null>(() => pictures.value[chosen.value] ?? null);
const rows = computed<PictureRow[]>(() => picture.value?.rows ?? []);
const bands = computed(() => rows.value[0]?.spectrum_db.length ?? 0);
const shown = computed(() => rows.value[Math.min(row.value, rows.value.length - 1)] ?? null);
const range = computed(() => {
  const levels = rows.value.flatMap((entry) => entry.spectrum_db).sort((a, b) => a - b);
  const low = levels[Math.floor(levels.length * QUIET_SHARE)] ?? -100;
  const high = levels[levels.length - 1] ?? 0;
  return { low, high: Math.max(high, low + 10), floor: levels[0] ?? -110 };
});
const plotWidth = WIDTH - LEFT - RIGHT;

function title(entry: SoundPicture) {
  const of = entry.of;
  const group = (id: string) => names.label(id, props.profile.groups.find((known) => known.device_id === id)?.name ?? "");
  switch (of.kind) {
    case "everything":
      return t("tuning.pictures.everything");
    case "group":
      return group(of.device_id);
    case "fan":
      return t("tuning.pictures.fan", { group: group(of.device_id), number: of.fan + 1 });
    case "pump":
      return t("tuning.sound.pump");
    case "fans_and_pump":
      return t("tuning.pictures.fansAndPump");
    case "card":
      return t("tuning.sound.card");
  }
}

function pitchOf(band: number) {
  const { from_hz: from, to_hz: to } = data.value ?? { from_hz: 40, to_hz: 16000 };
  return from * Math.pow(to / from, (band + 0.5) / Math.max(1, bands.value));
}
function xOf(hz: number) {
  const { from_hz: from, to_hz: to } = data.value ?? { from_hz: 40, to_hz: 16000 };
  return LEFT + (plotWidth * Math.log(hz / from)) / Math.log(to / from);
}
function pitchText(hz: number) {
  return hz >= 1000 ? t("tuning.pictures.khz", { value: (hz / 1000).toFixed(hz >= 10000 || hz % 1000 === 0 ? 0 : 1) }) : t("tuning.pictures.hz", { value: Math.round(hz) });
}

function draw() {
  const surface = canvas.value;
  const context = surface?.getContext("2d");
  if (!surface || !context || !bands.value) return;
  const ratio = window.devicePixelRatio || 1;
  surface.width = plotWidth * ratio;
  surface.height = MAP_HEIGHT * ratio;
  const style = getComputedStyle(surface);
  const quiet = parse(style.getPropertyValue("--picture-quiet"));
  const loud = parse(style.getPropertyValue("--picture-loud"));
  const count = rows.value.length;
  const { low, high } = range.value;
  const wide = surface.width / bands.value;
  const tall = surface.height / count;
  rows.value.forEach((entry, index) => {
    entry.spectrum_db.forEach((level, band) => {
      const share = Math.min(1, Math.max(0, (level - low) / (high - low)));
      const mixed = quiet.map((from, channel) => Math.round(from + (loud[channel]! - from) * share));
      context.fillStyle = `rgb(${mixed.join(",")})`;
      context.fillRect(Math.floor(band * wide), Math.floor((count - 1 - index) * tall), Math.ceil(wide), Math.ceil(tall));
    });
  });
}
/** A canvas gives any CSS color back as numbers. */
function parse(color: string): number[] {
  const probe = document.createElement("canvas").getContext("2d");
  if (!probe) return [0, 0, 0];
  probe.fillStyle = color.trim() || "#000";
  probe.fillRect(0, 0, 1, 1);
  return [...probe.getImageData(0, 0, 1, 1).data.slice(0, 3)];
}

const top = computed(() => range.value.high + 3);
const bottom = computed(() => range.value.floor - 2);
function yOf(level: number) {
  return 8 + ((CURVE_HEIGHT - 8) * (top.value - level)) / Math.max(1, top.value - bottom.value);
}
const curve = computed(() => (shown.value?.spectrum_db ?? []).map((level, band) => `${xOf(pitchOf(band)).toFixed(1)},${yOf(level).toFixed(1)}`).join(" "));
const levelTicks = computed(() => {
  const ticks: number[] = [];
  for (let level = Math.ceil(bottom.value / 20) * 20; level <= top.value; level += 20) ticks.push(level);
  return ticks;
});
const speedTicks = computed(() =>
  rows.value
    .map((entry, index) => ({ index, percent: entry.percent }))
    .filter((entry) => entry.percent % 20 === 0 || entry.index === 0)
    .map((entry) => ({ percent: entry.percent, y: MAP_HEIGHT * (1 - (entry.index + 0.5) / rows.value.length) })),
);
const tip = computed(() => {
  const at = hover.value;
  const entry = at && rows.value[at.row];
  if (!at || !entry) return "";
  return t("tuning.pictures.tip", {
    pitch: pitchText(pitchOf(at.band)),
    level: entry.spectrum_db[at.band] ?? 0,
    percent: entry.percent,
    rpm: entry.rpm,
  });
});

function place(event: MouseEvent, inMap: boolean) {
  const box = (event.currentTarget as Element).getBoundingClientRect();
  const x = ((event.clientX - box.left) / box.width) * WIDTH;
  const band = Math.floor(((x - LEFT) / plotWidth) * bands.value);
  if (band < 0 || band >= bands.value) return (hover.value = null);
  const y = ((event.clientY - box.top) / box.height) * (MAP_HEIGHT + (inMap ? FOOT : 0));
  const index = inMap ? rows.value.length - 1 - Math.floor((y / MAP_HEIGHT) * rows.value.length) : row.value;
  if (index < 0 || index >= rows.value.length) return (hover.value = null);
  hover.value = { band, row: index, x: xOf(pitchOf(band)) };
}
function pick(event: MouseEvent) {
  place(event, true);
  if (hover.value) row.value = hover.value.row;
}

watch([picture, () => theme.mode], () => void nextTick(draw));
watch(picture, () => {
  row.value = Math.max(0, rows.value.length - 1);
  hover.value = null;
});
const themeWatch = new MutationObserver(() => draw());
onMounted(async () => {
  themeWatch.observe(document.documentElement, { attributes: true });
  data.value = await tuning.loadPictures().catch(() => null);
  row.value = Math.max(0, rows.value.length - 1);
  await nextTick();
  draw();
});
onUnmounted(() => themeWatch.disconnect());
</script>

<template>
  <div v-if="picture && bands" class="pictures">
    <h4>{{ t("tuning.pictures.title") }}</h4>
    <p class="hint">{{ t("tuning.pictures.hint") }}</p>
    <n-select v-model:value="chosen" size="small" class="choice" :options="options" :aria-label="t('tuning.pictures.choose')" />

    <figure>
      <figcaption>{{ t("tuning.pictures.mapCaption") }}</figcaption>
      <div class="plot" :style="{ aspectRatio: `${WIDTH} / ${MAP_HEIGHT + FOOT}` }">
        <canvas
          ref="canvas"
          :style="{
            left: `${(100 * LEFT) / WIDTH}%`,
            width: `${(100 * plotWidth) / WIDTH}%`,
            height: `${(100 * MAP_HEIGHT) / (MAP_HEIGHT + FOOT)}%`,
          }"
        />
        <svg :viewBox="`0 0 ${WIDTH} ${MAP_HEIGHT + FOOT}`" role="img" :aria-label="title(picture)" @pointermove="place($event, true)" @pointerleave="hover = null" @click="pick">
          <rect :x="LEFT" y="0" :width="plotWidth" :height="MAP_HEIGHT" fill="transparent" />
          <text v-for="tick in speedTicks" :key="tick.percent" :x="LEFT - 8" :y="tick.y + 4" text-anchor="end">{{ tick.percent }}%</text>
          <text v-for="hz in PITCHES" :key="hz" :x="xOf(hz)" :y="MAP_HEIGHT + 17" text-anchor="middle">{{ pitchText(hz) }}</text>
          <rect
            class="picked"
            :x="LEFT"
            :width="plotWidth"
            :y="MAP_HEIGHT * (1 - (Math.min(row, rows.length - 1) + 1) / rows.length)"
            :height="MAP_HEIGHT / rows.length"
          />
          <line v-if="hover" class="cross" :x1="hover.x" :x2="hover.x" y1="0" :y2="MAP_HEIGHT" />
        </svg>
      </div>
    </figure>

    <figure v-if="shown">
      <figcaption>{{ t("tuning.pictures.curveCaption", { percent: shown.percent, rpm: shown.rpm }) }}</figcaption>
      <svg :viewBox="`0 0 ${WIDTH} ${CURVE_HEIGHT + FOOT}`" role="img" :aria-label="t('tuning.pictures.curveCaption', { percent: shown.percent, rpm: shown.rpm })" @pointermove="place($event, false)" @pointerleave="hover = null">
        <rect x="0" y="0" :width="WIDTH" :height="CURVE_HEIGHT" fill="transparent" />
        <g v-for="level in levelTicks" :key="level">
          <line class="grid" :x1="LEFT" :x2="WIDTH - RIGHT" :y1="yOf(level)" :y2="yOf(level)" />
          <text :x="LEFT - 8" :y="yOf(level) + 4" text-anchor="end">{{ level }}</text>
        </g>
        <text v-for="hz in PITCHES" :key="hz" :x="xOf(hz)" :y="CURVE_HEIGHT + 17" text-anchor="middle">{{ pitchText(hz) }}</text>
        <polyline class="curve" :points="curve" />
        <line v-if="hover" class="cross" :x1="hover.x" :x2="hover.x" y1="8" :y2="CURVE_HEIGHT" />
      </svg>
      <n-slider v-model:value="row" class="speed" :min="0" :max="Math.max(0, rows.length - 1)" :format-tooltip="(index: number) => `${rows[index]?.percent ?? 0}%`" :aria-label="t('tuning.pictures.speed')" />
    </figure>
    <p class="hint tip" role="status">{{ tip || t("tuning.pictures.tipEmpty") }}</p>
  </div>
</template>

<style scoped>
.pictures {
  --picture-quiet: var(--md-surface-container-low);
  --picture-loud: var(--md-primary);
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  max-width: 760px;
  margin-top: var(--space-4);
}
h4,
figure,
.hint {
  margin: 0;
}
.choice {
  max-width: 320px;
}
figcaption {
  margin-bottom: var(--space-1);
  font-size: var(--font-size-sm);
  color: var(--text-secondary);
}
.plot {
  position: relative;
}
.plot canvas,
.plot svg {
  position: absolute;
  top: 0;
}
.plot canvas {
  --picture-quiet: var(--md-surface-container-low);
  --picture-loud: var(--md-primary);
}
.plot svg {
  left: 0;
  width: 100%;
  height: 100%;
  cursor: crosshair;
}
figure > svg {
  display: block;
  width: 100%;
}
text {
  font-size: 11px;
  fill: var(--text-secondary);
  font-variant-numeric: tabular-nums;
}
.grid {
  stroke: var(--border);
  stroke-width: 1;
}
.curve {
  fill: none;
  stroke: var(--md-primary);
  stroke-width: 2;
  stroke-linejoin: round;
}
.cross {
  stroke: var(--text-secondary);
  stroke-width: 1;
  pointer-events: none;
}
.picked {
  fill: none;
  stroke: var(--md-on-surface);
  stroke-width: 1.5;
  pointer-events: none;
}
.speed {
  width: calc(100% - 60px);
  margin: var(--space-2) 12px 0 48px;
}
.tip {
  min-height: 1.4em;
  font-variant-numeric: tabular-nums;
}
</style>
