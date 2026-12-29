<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useMessage } from "naive-ui";
import SegmentedControl from "@/components/common/SegmentedControl.vue";
import { bladePitches, closeRows, closerLevels, pitchLabels } from "@/components/fans/soundPicture";
import { useDeviceNamesStore } from "@/stores/deviceNames";
import { useThemeStore } from "@/stores/theme";
import { useTuningStore } from "@/stores/tuning";
import { useTranslate } from "@/i18n";
import { invoke } from "@/utils/backendText";
import type { CoolingProfile, PictureRow, SoundPicture, SoundPictures } from "@/types";

/** Pitch across, speed upwards, louder is stronger. A row can be picked to see it as a curve. */
const props = defineProps<{ profile: CoolingProfile }>();

const WIDTH = 720;
const LEFT = 48;
const RIGHT = 12;
const MAP_HEIGHT = 240;
const CURVE_HEIGHT = 180;
const FOOT = 24;
const LABEL_WIDTH = 44;
const MULTIPLES = 4;
/** The pitch slider runs from 0 to this. */
const PITCH_STEPS = 400;
/** The closest it goes to one pitch. */
const LEAST_STEPS = 4;
/** The recording is read again once the slider rests. */
const RESTS_MS = 250;
type Fineness = "standard" | "fine" | "finest";
const HALVINGS: Record<Fineness, number> = { standard: 0, fine: 1, finest: 2 };
/** The softest part of the colors is what most of the picture is made of. */
const QUIET_SHARE = 0.4;

const names = useDeviceNamesStore();
const tuning = useTuningStore();
const theme = useThemeStore();
const message = useMessage();
const t = useTranslate();

const data = ref<SoundPictures | null>(null);
const chosen = ref(0);
const row = ref(0);
const canvas = ref<HTMLCanvasElement | null>(null);
const hover = ref<{ band: number; row: number; x: number; point?: { hz: number; level: number } } | null>(null);
const wanted = ref<"sweep" | "close">("close");
const filtered = ref(true);
const pitches = ref<[number, number]>([0, PITCH_STEPS]);
const fineness = ref<Fineness>("standard");
/** The curve from the recording, and the pitches it runs between. */
const finer = ref<{ from: number; to: number; levels: number[] } | null>(null);
const missing = ref(false);

const pictures = computed(() => data.value?.pictures ?? []);
const options = computed(() => pictures.value.map((picture, value) => ({ value, label: title(picture) })));
const picture = computed<SoundPicture | null>(() => pictures.value[chosen.value] ?? null);
const anyClose = computed(() => (data.value?.close ?? []).length > 0);
const closeLook = computed(() => {
  const of = JSON.stringify(picture.value?.of);
  return data.value?.close?.find((entry) => JSON.stringify(entry.of) === of) ?? null;
});
const closely = computed(() => wanted.value === "close" && closeLook.value !== null);
const view = computed<"sweep" | "close">({ get: () => (closely.value ? "close" : "sweep"), set: (value) => (wanted.value = value) });
const views = computed(() => [
  { value: "sweep" as const, label: t("tuning.pictures.viewSweep") },
  { value: "close" as const, label: t("tuning.pictures.viewClose") },
]);
const rows = computed<PictureRow[]>(() => {
  if (closely.value && closeLook.value) return closeRows(closeLook.value, data.value?.close_quiet_db ?? [], filtered.value);
  return picture.value?.rows ?? [];
});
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

const whole = computed(() => ({ from: data.value?.from_hz ?? 40, to: data.value?.to_hz ?? 16000 }));
/** The bands in view, the last one not included. */
const inView = computed(() => {
  const at = (step: number) => Math.round((bands.value * step) / PITCH_STEPS);
  const [one, other] = pitches.value;
  const from = Math.min(at(Math.min(one, other)), Math.max(0, bands.value - at(LEAST_STEPS)));
  return { from, to: Math.max(at(Math.max(one, other)), from + at(LEAST_STEPS)) };
});
function edgeOf(band: number) {
  const { from, to } = whole.value;
  return from * Math.pow(to / from, band / Math.max(1, bands.value));
}
function pitchOf(band: number) {
  return edgeOf(band + 0.5);
}
function xOf(hz: number) {
  const [from, to] = [edgeOf(inView.value.from), edgeOf(inView.value.to)];
  return LEFT + (plotWidth * Math.log(hz / from)) / Math.log(to / from);
}
const labels = computed(() => pitchLabels(edgeOf(inView.value.from), edgeOf(inView.value.to), plotWidth, LABEL_WIDTH));
function labelText(hz: number) {
  return hz >= 1000 && hz % 500 !== 0 ? t("tuning.pictures.hz", { value: hz }) : pitchText(hz);
}
const marks = computed(() => {
  const count = closely.value ? closeLook.value?.blades : null;
  if (!count || !shown.value) return [];
  return bladePitches(count, shown.value.rpm, MULTIPLES)
    .map(xOf)
    .filter((x) => x >= LEFT && x <= LEFT + plotWidth);
});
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
  const { from, to } = inView.value;
  const wide = surface.width / (to - from);
  const tall = surface.height / count;
  rows.value.forEach((entry, index) => {
    entry.spectrum_db.slice(from, to).forEach((level, band) => {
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
const points = computed<{ hz: number; level: number }[]>(() => {
  if (finer.value) {
    const { from, to, levels } = finer.value;
    return levels.map((level, index) => ({ hz: from * Math.pow(to / from, (index + 0.5) / levels.length), level }));
  }
  const { from, to } = inView.value;
  return (shown.value?.spectrum_db ?? []).slice(from, to).map((level, index) => ({ hz: pitchOf(from + index), level }));
});
const curve = computed(() => points.value.map(({ hz, level }) => `${xOf(hz).toFixed(1)},${yOf(level).toFixed(1)}`).join(" "));

const levelsOfDetail = computed(() => [
  { value: "standard" as const, label: t("tuning.pictures.standard") },
  { value: "fine" as const, label: t("tuning.pictures.fine") },
  { value: "finest" as const, label: t("tuning.pictures.finest") },
]);
/** What the finer curve is of. Null while the stored one is shown. */
const wantedCurve = computed(() => {
  if (!closely.value || fineness.value === "standard") return null;
  const recording = closeLook.value?.rows[row.value]?.recording;
  const quiet = filtered.value ? (data.value?.quiet_recording ?? null) : null;
  return { recording, quiet, from: edgeOf(inView.value.from), to: edgeOf(inView.value.to), halvings: HALVINGS[fineness.value] };
});
async function lookCloser(recording: string, asked: NonNullable<typeof wantedCurve.value>) {
  return invoke<number[] | null>("tuning_look_closer", { recording, fromHz: asked.from, toHz: asked.to, fineness: asked.halvings }).catch(() => null);
}
async function loadFiner() {
  const asked = wantedCurve.value;
  if (!asked) return;
  const [levels, quiet] = await Promise.all([asked.recording ? lookCloser(asked.recording, asked) : null, asked.quiet ? lookCloser(asked.quiet, asked) : null]);
  if (asked !== wantedCurve.value) return;
  missing.value = !levels || (asked.quiet !== null && !quiet);
  if (!levels || missing.value) return;
  const quietest = Math.min(...(data.value?.close_quiet_db ?? [0])) / 10;
  finer.value = { from: asked.from, to: asked.to, levels: closerLevels(levels, quiet, quietest) };
}
let resting: ReturnType<typeof setTimeout> | undefined;
watch(wantedCurve, (asked) => {
  clearTimeout(resting);
  finer.value = null;
  missing.value = false;
  if (asked) resting = setTimeout(() => void loadFiner(), RESTS_MS);
});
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
  const point = at.point ?? { hz: pitchOf(at.band), level: entry.spectrum_db[at.band] ?? 0 };
  return t("tuning.pictures.tip", {
    pitch: at.point ? t("tuning.pictures.hz", { value: at.point.hz.toFixed(1) }) : pitchText(point.hz),
    level: Number(point.level.toFixed(1)),
    percent: entry.percent,
    rpm: entry.rpm,
  });
});

function place(event: MouseEvent, inMap: boolean) {
  const box = (event.currentTarget as Element).getBoundingClientRect();
  const x = ((event.clientX - box.left) / box.width) * WIDTH;
  const { from, to } = inView.value;
  const band = from + Math.floor(((x - LEFT) / plotWidth) * (to - from));
  if (band < from || band >= to) return (hover.value = null);
  const y = ((event.clientY - box.top) / box.height) * (MAP_HEIGHT + (inMap ? FOOT : 0));
  const index = inMap ? rows.value.length - 1 - Math.floor((y / MAP_HEIGHT) * rows.value.length) : row.value;
  if (index < 0 || index >= rows.value.length) return (hover.value = null);
  const point = !inMap && finer.value ? points.value[Math.floor(((x - LEFT) / plotWidth) * points.value.length)] : undefined;
  hover.value = { band, row: index, x: xOf(point?.hz ?? pitchOf(band)), point };
}
function pick(event: MouseEvent) {
  place(event, true);
  if (hover.value) row.value = hover.value.row;
}

async function openRecordings() {
  await invoke("tuning_recordings").catch((error) => message.error(String(error)));
}

watch([rows, inView, () => theme.mode], () => void nextTick(draw));
watch([picture, view], () => {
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
onUnmounted(() => {
  themeWatch.disconnect();
  clearTimeout(resting);
});
</script>

<template>
  <div v-if="picture && bands" class="pictures">
    <h4>{{ t("tuning.pictures.title") }}</h4>
    <p class="hint">{{ t(closely ? "tuning.pictures.hintClose" : "tuning.pictures.hint") }}</p>
    <div class="choices">
      <n-select v-model:value="chosen" size="small" class="choice" :options="options" :aria-label="t('tuning.pictures.choose')" />
      <SegmentedControl v-if="closeLook" v-model="view" :options="views" :label="t('tuning.pictures.view')" size="small" />
      <n-button v-if="anyClose" size="small" quaternary @click="openRecordings">{{ t("tuning.pictures.recordings") }}</n-button>
    </div>
    <template v-if="closely">
      <n-checkbox v-model:checked="filtered">{{ t("tuning.pictures.filter") }}</n-checkbox>
      <p class="hint">{{ t("tuning.pictures.filterHint") }}</p>
    </template>
    <div class="range">
      <span class="hint">{{ pitchText(edgeOf(inView.from)) }}</span>
      <n-slider v-model:value="pitches" range :min="0" :max="PITCH_STEPS" :tooltip="false" :aria-label="t('tuning.pictures.pitchRange')" />
      <span class="hint">{{ pitchText(edgeOf(inView.to)) }}</span>
    </div>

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
          <text v-for="hz in labels" :key="hz" :x="xOf(hz)" :y="MAP_HEIGHT + 17" text-anchor="middle">{{ labelText(hz) }}</text>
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
        <text v-for="hz in labels" :key="hz" :x="xOf(hz)" :y="CURVE_HEIGHT + 17" text-anchor="middle">{{ labelText(hz) }}</text>
        <line v-for="(x, index) in marks" :key="index" class="blades" :x1="x" :x2="x" y1="8" :y2="CURVE_HEIGHT" />
        <polyline class="curve" :points="curve" />
        <line v-if="hover" class="cross" :x1="hover.x" :x2="hover.x" y1="8" :y2="CURVE_HEIGHT" />
      </svg>
      <n-slider v-model:value="row" class="speed" :min="0" :max="Math.max(0, rows.length - 1)" :format-tooltip="(index: number) => `${rows[index]?.percent ?? 0}%`" :aria-label="t('tuning.pictures.speed')" />
    </figure>
    <div v-if="closely" class="choices">
      <SegmentedControl v-model="fineness" :options="levelsOfDetail" :label="t('tuning.pictures.fineness')" size="small" />
      <span class="hint" role="status">{{ t(missing ? "tuning.pictures.recordingGone" : "tuning.pictures.finenessHint") }}</span>
    </div>
    <p v-if="marks.length" class="hint">{{ t("tuning.pictures.blades", { count: closeLook?.blades ?? 0 }) }}</p>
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
.choices {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2);
}
.choice {
  width: 320px;
  max-width: 100%;
}
.range {
  display: grid;
  grid-template-columns: 64px 1fr 64px;
  align-items: center;
  gap: var(--space-3);
}
.range > :first-child {
  text-align: right;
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
.blades {
  stroke: var(--text-secondary);
  stroke-width: 1;
  stroke-dasharray: 3 3;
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
