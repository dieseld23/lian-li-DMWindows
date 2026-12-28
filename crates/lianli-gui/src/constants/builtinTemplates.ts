import type { MessageKey } from "@/i18n";
import type { LcdTemplate } from "@/types";

const files = import.meta.glob<LcdTemplate>("./builtin-templates/*.json", { eager: true, import: "default" });

const DESCRIPTIONS = {
  "dm-ring": "lcd.builtin.descriptions.ring",
  "dm-dual-ring": "lcd.builtin.descriptions.dualRing",
  "dm-tach": "lcd.builtin.descriptions.tach",
  "dm-big-digits": "lcd.builtin.descriptions.bigDigits",
  "dm-pulse": "lcd.builtin.descriptions.pulse",
  "dm-bars": "lcd.builtin.descriptions.bars",
  "dm-versus": "lcd.builtin.descriptions.versus",
  "dm-clock": "lcd.builtin.descriptions.clock",
  "dm-watch": "lcd.builtin.descriptions.watch",
  "dm-quad": "lcd.builtin.descriptions.quad",
  "dm-command": "lcd.builtin.descriptions.command",
  "dm-cores": "lcd.builtin.descriptions.cores",
  "dm-chrono": "lcd.builtin.descriptions.chrono",
  "dm-cooler": "lcd.builtin.descriptions.cooler",
  "dm-traffic": "lcd.builtin.descriptions.traffic",
} satisfies Record<string, MessageKey>;

export interface BuiltinTemplate {
  template: LcdTemplate;
  description: MessageKey;
}

export const BUILTIN_TEMPLATES: BuiltinTemplate[] = Object.entries(DESCRIPTIONS).flatMap(([id, description]) => {
  const template = files[`./builtin-templates/${id}.json`];
  return template ? [{ template, description }] : [];
});
