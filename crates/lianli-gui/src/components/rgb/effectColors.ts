import type { RGB, RgbEffectParameters } from "@/types";

type EffectColorLimits = Pick<RgbEffectParameters, "mode" | "min_colors" | "max_colors" | "per_fan_colors">;

const WHITE: RGB = [255, 255, 255];

const DISTINCT_COLORS: RGB[] = [
  [255, 0, 0],
  [0, 80, 255],
  [0, 255, 64],
  [255, 212, 0],
  [138, 43, 226],
  [0, 229, 255],
];

const SOLID_MODES = ["Static", "Breathing"];

/** Whether the effect moves through several colors, rather than showing one per fan. */
export function movesThroughColors(parameters: EffectColorLimits | undefined): boolean {
  return !!parameters && parameters.max_colors > 1 && !parameters.per_fan_colors && !SOLID_MODES.includes(parameters.mode);
}

/** A color for one more slot that none of the others uses yet. */
export function nextColor(colors: RGB[]): RGB {
  const unused = DISTINCT_COLORS.find((candidate) => !colors.some((color) => sameColor(color, candidate)));
  return [...(unused ?? DISTINCT_COLORS[colors.length % DISTINCT_COLORS.length])] as RGB;
}

/**
 * The colors an effect opens with. Chosen colors carry over. A palette still
 * on its white default is replaced, because an effect that moves between equal
 * colors looks like a static one.
 */
export function colorsForEffect(current: RGB[], parameters: EffectColorLimits | undefined): RGB[] {
  const min = parameters?.min_colors ?? 0;
  const max = parameters?.max_colors ?? 0;
  const moving = movesThroughColors(parameters);
  const replace = moving && current.every((color) => sameColor(color, WHITE));
  const count = replace ? max : Math.min(max, Math.max(min, current.length));
  const colors = replace ? [] : current.slice(0, count).map((color) => [...color] as RGB);
  while (colors.length < count) colors.push(moving ? nextColor(colors) : ([...WHITE] as RGB));
  return colors;
}

function sameColor(a: RGB, b: RGB): boolean {
  return a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
}
