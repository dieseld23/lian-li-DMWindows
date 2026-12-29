import type { ClosePicture, PictureRow } from "@/types";

/** A part that raises a pitch by less than this cannot be told from the room's own ups and downs. */
const TOLD_APART_DB = 1;
/** How far under the quietest pitch the curve rests where nothing was added. */
const UNDER_QUIET_DB = 6;
/** Pitches worth a label, from the widest view to the closest. */
const LABELS = [50, 100, 200, 500, 1000, 2000, 5000, 10000, 70, 150, 300, 700, 1500, 3000, 7000, 15000, 60, 80, 120, 250, 400, 600, 800, 1200, 2500, 4000, 6000, 8000, 12000];

const ENOUGH_LABELS = 4;

function power(level: number) {
  return Math.pow(10, level / 10);
}

/** What a part adds to the quiet PC at one pitch. Both are steady, so their powers add up. */
function added(level: number, quiet: number, floor: number) {
  if (level < quiet + TOLD_APART_DB) return floor;
  return 10 * Math.log10(power(level) - power(quiet));
}

/** The rows of a close look in whole decibels, without what the quiet PC sounds like where that is asked for. */
export function closeRows(picture: ClosePicture, quiet: number[], filtered: boolean): PictureRow[] {
  const usable = filtered && quiet.length > 0;
  const floor = Math.min(...quiet) / 10 - UNDER_QUIET_DB;
  return picture.rows.map((row) => ({
    percent: row.percent,
    rpm: row.rpm,
    level_db: row.level_db,
    spectrum_db: row.close_db.map((level, index) => (usable && index < quiet.length ? added(level / 10, quiet[index]! / 10, floor) : level / 10)),
  }));
}

/** A curve worked out again from its recording, treated as the stored one is. `quietest` is that of the stored curve, so both rest at one height. */
export function closerLevels(levels: number[], quiet: number[] | null, quietest: number): number[] {
  const floor = quietest - UNDER_QUIET_DB;
  return quiet ? levels.map((level, index) => added(level, quiet[index] ?? level, floor)) : levels;
}

/** The pitches to label between two others, at least so far apart on screen. */
export function pitchLabels(from: number, to: number, width: number, apart: number): number[] {
  const place = (hz: number) => (width * Math.log(hz / from)) / Math.log(to / from);
  const shown: number[] = [];
  for (const hz of LABELS) {
    if (hz >= from && hz <= to && shown.every((other) => Math.abs(place(other) - place(hz)) >= apart)) shown.push(hz);
  }
  if (shown.length >= ENOUGH_LABELS) return shown.sort((a, b) => a - b);
  // Close up, round pitches at an even distance.
  const rough = (to - from) / ENOUGH_LABELS;
  const unit = Math.pow(10, Math.floor(Math.log10(rough)));
  const step = unit * ([1, 2, 5].find((factor) => unit * factor >= rough) ?? 10);
  const first = Math.ceil(from / step);
  return Array.from({ length: Math.floor(to / step) - first + 1 }, (_, index) => (first + index) * step);
}

/** The pitch of a fan's blades at a speed, and its multiples. */
export function bladePitches(blades: number, rpm: number, multiples: number): number[] {
  return Array.from({ length: multiples }, (_, index) => (rpm / 60) * blades * (index + 1));
}
