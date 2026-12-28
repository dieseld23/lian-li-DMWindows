import type { LcdTemplate } from "@/types";

export const HOUR_STYLES = ["12", "24"] as const;
export const DATE_STYLES = ["monthFirst", "dayFirst", "us", "european", "iso"] as const;
export type HourStyle = (typeof HOUR_STYLES)[number];
export type DateStyle = (typeof DATE_STYLES)[number];

export interface ClockStyle {
  hours: HourStyle;
  date: DateStyle;
}

export const DEFAULT_CLOCK_STYLE: ClockStyle = { hours: "12", date: "monthFirst" };

type DateRole = "dateLine" | "dateOnly" | "dateShort";
type Role = "time" | "ampm" | DateRole;

const ROLES: Record<string, Record<string, Role>> = {
  "dm-clock": { time: "time", ampm: "ampm", date: "dateLine" },
  "dm-command": { time: "time", ampm: "ampm", date: "dateOnly" },
  "dm-chrono": { date: "dateShort" },
};

const TIME_FORMATS: Record<HourStyle, string> = { "12": "%-I:%M", "24": "%H:%M" };

const DATE_FORMATS: Record<DateRole, Record<DateStyle, string>> = {
  dateLine: { monthFirst: "%a, %b %-d", dayFirst: "%a %-d %b", us: "%m/%d/%Y", european: "%d/%m/%Y", iso: "%Y-%m-%d" },
  dateOnly: { monthFirst: "%B %-d", dayFirst: "%-d %B", us: "%m/%d/%Y", european: "%d/%m/%Y", iso: "%Y-%m-%d" },
  dateShort: { monthFirst: "%a %-d", dayFirst: "%a %-d", us: "%-m/%-d", european: "%-d/%-m", iso: "%m-%d" },
};

const STORAGE_KEY = "lianli-linux.builtin-clock-style.v1";

/** Sets the clock widgets of a built-in template to `style` and reports whether anything changed. */
export function applyClockStyle(template: LcdTemplate, style: ClockStyle): boolean {
  const roles = ROLES[template.id];
  if (!roles) return false;
  let changed = false;
  for (const widget of template.widgets) {
    const role = roles[widget.id];
    if (!role || widget.kind?.type !== "clock_digital") continue;
    if (role === "ampm") {
      const visible = style.hours === "12";
      if ((widget.visible ?? true) !== visible) {
        widget.visible = visible;
        changed = true;
      }
      continue;
    }
    const format = role === "time" ? TIME_FORMATS[style.hours] : DATE_FORMATS[role][style.date];
    if (widget.kind.format !== format) {
      widget.kind.format = format;
      changed = true;
    }
  }
  return changed;
}

export function loadClockStyle(): ClockStyle {
  try {
    const saved = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "null");
    return {
      hours: HOUR_STYLES.includes(saved?.hours) ? saved.hours : DEFAULT_CLOCK_STYLE.hours,
      date: DATE_STYLES.includes(saved?.date) ? saved.date : DEFAULT_CLOCK_STYLE.date,
    };
  } catch {
    return { ...DEFAULT_CLOCK_STYLE };
  }
}

export function saveClockStyle(style: ClockStyle) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(style));
  } catch {
    // The choice still applies to this window when storage is unavailable.
  }
}

const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/** The date as the screen will draw it; the daemon always uses English names. */
export function dateExample(style: DateStyle, now: Date): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  const fields: Record<string, string> = {
    "%a": DAYS[now.getDay()].slice(0, 3),
    "%b": MONTHS[now.getMonth()].slice(0, 3),
    "%-d": String(now.getDate()),
    "%d": pad(now.getDate()),
    "%m": pad(now.getMonth() + 1),
    "%Y": String(now.getFullYear()),
  };
  return DATE_FORMATS.dateLine[style].replace(/%-?[a-zA-Z]/g, (token) => fields[token] ?? token);
}
