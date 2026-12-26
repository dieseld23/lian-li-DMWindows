import { IS_WINDOWS } from "@/utils/platform";

export const UPSTREAM_REPO = "sgtaziz/lian-li-linux";
export const UPSTREAM_AUTHOR = "sgtaziz";
export const WINDOWS_REPO = "dieseld23/lian-li-DMWindows";
export const WINDOWS_PORT_AUTHOR = "dieseld23";

/** Where this edition is released and documented. */
export const PROJECT_REPO = IS_WINDOWS ? WINDOWS_REPO : UPSTREAM_REPO;
