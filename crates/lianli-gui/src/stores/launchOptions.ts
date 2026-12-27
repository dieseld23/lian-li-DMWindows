import { defineStore } from "pinia";
import { ref } from "vue";
import { invoke } from "@/utils/backendText";

export interface LaunchOptions {
  run_at_startup: boolean;
  start_minimized: boolean;
}

export const useLaunchOptionsStore = defineStore("launchOptions", () => {
  // Stays null where the desktop decides how the app starts, and the settings are then not shown.
  const options = ref<LaunchOptions | null>(null);
  const saving = ref(false);
  const error = ref("");

  async function load() {
    options.value = await invoke<LaunchOptions | null>("launch_options").catch(() => null);
  }

  async function set(change: Partial<LaunchOptions>) {
    if (!options.value || saving.value) return;
    saving.value = true;
    error.value = "";
    try {
      options.value = await invoke<LaunchOptions>("set_launch_options", {
        options: { ...options.value, ...change },
      });
    } catch (failure) {
      error.value = String(failure);
    } finally {
      saving.value = false;
    }
  }

  return { options, saving, error, load, set };
});
