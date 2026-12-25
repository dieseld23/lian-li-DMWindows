/**
 * Windows has a single daemon service managed by the system, and its daemon
 * reads user files directly, so the Linux service-switching and media-copy
 * panels do not apply there.
 */
export const IS_WINDOWS = typeof navigator !== "undefined" && navigator.userAgent.includes("Windows");
