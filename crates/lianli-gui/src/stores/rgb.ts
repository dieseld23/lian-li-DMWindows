import { defineStore } from "pinia";
import { ref, watch } from "vue";
import { useIpc } from "@/composables/useIpc";
import { useDebounce } from "@/composables/useDebounce";
import { useConfigStore } from "@/stores/config";
import type { RgbEffect, RGB } from "@/types";

/**
 * RGB-specific side effects: SetRgbEffect (debounced 50ms), SetRgbDirect,
 * SetLedColor, SetMbRgbSync, SetFanDirection, and preset CRUD.
 *
 * All mutations also update the config mirror in the config store so a Save
 * persists them; live changes additionally fire an IPC command immediately.
 */
export const useRgbStore = defineStore("rgb", () => {
  const ipc = useIpc();
  const config = useConfigStore();

  // Pending (debounced) effect requests keyed by `${deviceId}:${zone}`.
  const pendingEffects = ref<Map<string, () => void>>(new Map());
  const directEdits = ref(0);

  // Lighting already changed on the hardware ahead of a save, so a revert can send the saved state back.
  const liveZones = new Map<string, [string, number]>();
  const liveSync = new Set<string>();
  const restores = ref(0);

  function forgetLiveEdits() {
    liveZones.clear();
    liveSync.clear();
  }
  watch(() => config.dirty, (dirty) => { if (!dirty) forgetLiveEdits(); });

  /** Send a single SetRgbEffect now. */
  async function sendEffect(deviceId: string, zone: number, effect: RgbEffect) {
    await ipc.request("SetRgbEffect", { device_id: deviceId, zone, effect });
  }

  /**
   * Debounce an effect change by 50ms. Multiple rapid changes for the same
   * device+zone collapse into the latest value.
   */
  function scheduleEffect(deviceId: string, zone: number, effect: RgbEffect) {
    const key = `${deviceId}:${zone}`;
    const send = () => {
      pendingEffects.value.delete(key);
      void sendEffect(deviceId, zone, effect);
    };
    pendingEffects.value.set(key, send);
    const flush = useDebounce(() => {
      const fn = pendingEffects.value.get(key);
      if (fn) fn();
    }, 50);
    flush();
  }

  async function requestDirect(deviceId: string, zone: number, colors: RGB[]) {
    await ipc.request("SetRgbDirect", { device_id: deviceId, zone, colors });
    directEdits.value += 1;
  }

  /** Send the full per-zone direct LED buffer. */
  async function sendDirect(deviceId: string, zone: number, colors: RGB[]) {
    liveZones.set(`${deviceId}\n${zone}`, [deviceId, zone]);
    await requestDirect(deviceId, zone, colors);
  }

  /** Set a single LED by index. */
  async function setLedColor(deviceId: string, zone: number, ledIndex: number, color: RGB) {
    liveZones.set(`${deviceId}\n${zone}`, [deviceId, zone]);
    await ipc.request("SetLedColor", { device_id: deviceId, zone, led_index: ledIndex, color });
    directEdits.value += 1;
  }

  /** Fetch the live per-LED colors for a zone (wireless devices). */
  async function getZoneColors(deviceId: string, zone: number): Promise<RGB[]> {
    return ipc.request<RGB[]>("GetZoneColors", { device_id: deviceId, zone });
  }

  async function requestMbSync(deviceId: string, enabled: boolean) {
    await ipc.request("SetMbRgbSync", { device_id: deviceId, enabled });
  }

  async function setMbSync(deviceId: string, enabled: boolean) {
    liveSync.add(deviceId);
    await requestMbSync(deviceId, enabled);
  }

  function liveEdits() {
    return { zones: [...liveZones.values()], sync: [...liveSync] };
  }

  /**
   * Sends the saved lighting for edits that reached the hardware before a
   * save. Call it once the config store holds the saved config again.
   * Resolves false when a device refused.
   */
  async function restoreSaved(edits: ReturnType<typeof liveEdits>): Promise<boolean> {
    const devices = config.config.rgb?.devices ?? [];
    let restored = true;
    const attempt = (request: Promise<void>) => request.catch(() => { restored = false; });
    for (const deviceId of edits.sync) {
      const saved = devices.find((device) => device.device_id === deviceId);
      await attempt(requestMbSync(deviceId, saved?.mb_rgb_sync ?? false));
    }
    for (const [deviceId, zone] of edits.zones) {
      const saved = devices
        .find((device) => device.device_id === deviceId)
        ?.zones.find((entry) => entry.zone_index === zone)?.effect;
      if (!saved) continue;
      await attempt(saved.mode === "Direct" && saved.colors.length
        ? requestDirect(deviceId, zone, saved.colors)
        : sendEffect(deviceId, zone, saved));
    }
    forgetLiveEdits();
    restores.value += 1;
    return restored;
  }

  async function setFanDirection(
    deviceId: string,
    zone: number,
    swapLr: boolean,
    swapTb: boolean,
  ) {
    await ipc.request("SetFanDirection", {
      device_id: deviceId,
      zone,
      swap_lr: swapLr,
      swap_tb: swapTb,
    });
  }

  // ── Presets ────────────────────────────────────────────────────────────────
  async function savePreset(name: string, deviceId: string) {
    await ipc.request("SaveRgbPreset", { name, device_id: deviceId });
    await config.load({ keepDraft: true });
  }

  async function applyPreset(name: string, deviceId: string) {
    await ipc.request("ApplyRgbPreset", { name, device_id: deviceId });
  }

  async function deletePreset(name: string, deviceId: string) {
    await ipc.request("DeleteRgbPreset", { name, device_id: deviceId });
    await config.load({ keepDraft: true });
  }

  /** Flush every pending effect immediately (called before config save). */
  function flushPending() {
    for (const fn of pendingEffects.value.values()) fn();
    pendingEffects.value.clear();
  }

  config.registerFlush(flushPending);

  return {
    pendingEffects,
    directEdits,
    sendEffect,
    scheduleEffect,
    sendDirect,
    setLedColor,
    getZoneColors,
    setMbSync,
    liveEdits,
    restoreSaved,
    restores,
    setFanDirection,
    savePreset,
    applyPreset,
    deletePreset,
    flushPending,
  };
});
