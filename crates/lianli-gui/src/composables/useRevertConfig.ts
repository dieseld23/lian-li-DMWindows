import { useMessage } from "naive-ui";
import { storeToRefs } from "pinia";
import { useConfigStore } from "@/stores/config";
import { useRgbStore } from "@/stores/rgb";
import { useSaveConfig } from "@/composables/useSaveConfig";
import { useTranslate } from "@/i18n";

/** Discards unsaved edits for the daemon's saved config, and sends saved lighting back to devices edited live. */
export function useRevertConfig() {
  const config = useConfigStore();
  const rgb = useRgbStore();
  const message = useMessage();
  const t = useTranslate();
  const { saving } = useSaveConfig();
  const { reverting } = storeToRefs(config);

  async function revert(): Promise<boolean> {
    if (saving.value || reverting.value || !config.dirty) return false;
    const live = rgb.liveEdits();
    if (!(await config.revert())) {
      message.error(t("shell.unsaved.revertFailed"), { duration: 10000 });
      return false;
    }
    if (await rgb.restoreSaved(live)) message.success(t("shell.unsaved.reverted"));
    else message.warning(t("shell.unsaved.revertedLightingKept"), { duration: 10000 });
    return true;
  }

  return { reverting, revert };
}
