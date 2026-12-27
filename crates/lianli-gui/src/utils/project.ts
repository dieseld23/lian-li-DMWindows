import { IS_WINDOWS } from "@/utils/platform";

export const UPSTREAM_REPO = "sgtaziz/lian-li-linux";
export const UPSTREAM_AUTHOR = "sgtaziz";
export const WINDOWS_REPO = "dieseld23/lian-li-DMWindows";
export const WINDOWS_PORT_AUTHOR = "dieseld23";

/** Where this edition is documented. */
export const PROJECT_REPO = IS_WINDOWS ? WINDOWS_REPO : UPSTREAM_REPO;

/** Where builds of this source are released. Its version numbers are its own, so the original project's releases say nothing about updates. */
export const RELEASE_REPO = WINDOWS_REPO;
