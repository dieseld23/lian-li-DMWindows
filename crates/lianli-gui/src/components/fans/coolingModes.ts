import type { MessageKey } from "@/i18n";
import type { CoolingMode, TuningPart } from "@/types";

export const MODES: CoolingMode[] = ["quiet", "normal", "gaming", "performance", "full"];

export const MODE_KEYS: Record<CoolingMode, MessageKey> = {
  quiet: "tuning.mode.quiet",
  normal: "tuning.mode.normal",
  gaming: "tuning.mode.gaming",
  performance: "tuning.mode.performance",
  full: "tuning.mode.full",
};

export const PART_NAME_KEYS: Record<TuningPart, MessageKey> = {
  quick: "tuning.card.partQuick",
  fans_cpu: "tuning.card.partFansCpu",
  pump: "tuning.card.partPump",
  sound: "tuning.card.partSound",
  game: "tuning.card.partGame",
  modes: "tuning.card.partModes",
  sound_check: "tuning.card.partCheck",
};
