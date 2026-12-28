import type { CurveResponse } from "@/types";

export const CURVE_RESPONSE_CAPABILITY = "curve_response";
export const CURVE_LEGS_CAPABILITY = "curve_legs";

export type ResponsePreset = "fast" | "balanced" | "smooth";
export type ResponseChoice = "plain" | ResponsePreset | "tuned";

// The same numbers as ResponsePreset in lianli-shared/src/fan_response.rs.
const PRESETS: Record<ResponsePreset, CurveResponse> = {
  fast: preset(8, 20, 1.5, 25, 5, 5),
  balanced: preset(25, 50, 2.5, 10, 2, 15),
  smooth: preset(45, 90, 4, 5, 1, 30),
};

function preset(rise: number, fall: number, band: number, up: number, down: number, hold: number): CurveResponse {
  return {
    rise_seconds: rise,
    fall_seconds: fall,
    band_degrees: band,
    up_percent_per_second: up,
    down_percent_per_second: down,
    hold_seconds: hold,
  };
}

const NUMBERS = [
  "rise_seconds",
  "fall_seconds",
  "band_degrees",
  "up_percent_per_second",
  "down_percent_per_second",
  "hold_seconds",
] as const;

/** A response with a guard of its own was written by a cooling mode, whatever its numbers. */
export function responseChoice(response: CurveResponse | null | undefined): ResponseChoice {
  if (!response) return "plain";
  if (response.guard_celsius != null) return "tuned";
  const matches = (name: ResponsePreset) => NUMBERS.every((key) => PRESETS[name][key] === response[key]);
  return (Object.keys(PRESETS) as ResponsePreset[]).find(matches) ?? "tuned";
}

export function responseFor(choice: Exclude<ResponseChoice, "tuned">): CurveResponse | null {
  return choice === "plain" ? null : { ...PRESETS[choice] };
}
