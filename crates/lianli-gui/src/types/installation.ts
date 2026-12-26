import type { UiMessage } from "@/utils/backendText";
import { IS_WINDOWS } from "@/utils/platform";
import { UPSTREAM_REPO, WINDOWS_REPO } from "@/utils/project";

export type CheckState = "passed" | "failed" | "unavailable" | "not_applicable";
export type InstallationGuide = "usb_permissions" | "service_modes" | "distrobox" | "troubleshooting";

export interface InstallationFinding {
  code: string;
  state: CheckState;
  severity: "info" | "warning" | "error";
  feature: string;
  context: string;
  title: string;
  evidence: string;
  remediation: string;
  guide: InstallationGuide;
  message_key?: string | null;
  message_params?: Record<string, string>;
}

export interface InstallationReport {
  context: { kind: "native" } | { kind: "distrobox"; name: string } | { kind: "unsupported_container" };
  daemon_context?: InstallationReport["context"] | null;
  checked_at_unix_ms: number;
  findings: InstallationFinding[];
  services?: ServiceReport | null;
}

export type ServiceProbe<T> = { state: "known"; value: T } | { state: "unavailable"; reason: string; reason_ui?: UiMessage | null };

export interface UnitState {
  name: string;
  load_state: string;
  active_state: string;
  sub_state: string;
  unit_file_state: string;
  main_pid: number;
  fragment_path: string;
  control_group?: string | null;
  kill_mode?: string | null;
  send_sigkill?: boolean | null;
  graceful_shutdown?: boolean | null;
  invocation_id?: string | null;
  distrobox_name?: string | null;
}

export type ServiceScope = "user" | "system";
export type ServiceChangeRequest =
  | { kind: "switch"; scope: ServiceScope; carry_settings: boolean }
  | { kind: "recover" };
export type ServiceAction = "start" | "stop" | "restart";
export interface ServiceOperationStatus {
  active: boolean;
  message: string;
  message_ui?: UiMessage | null;
  success: boolean | null;
}

export interface ServiceReport {
  context: InstallationReport["context"];
  user: ServiceProbe<UnitState>;
  system: ServiceProbe<UnitState>;
  global_user: ServiceProbe<string>;
  operation_lock?: ServiceProbe<{ device: string; inode: string }> | null;
  selection?: ServiceProbe<{ scope: ServiceScope; uid: number } | null> | null;
  ownership?: ServiceProbe<{
    identity: { device: string; inode: string };
    owner_pid: number | null;
    process?: ServiceProbe<{
      pid: number;
      effective_uid: number;
      start_time_ticks: string;
      control_group: string;
      service: "user" | "system" | null;
    }> | null;
  }> | null;
}

const LINUX_GUIDES = `https://github.com/${UPSTREAM_REPO}/blob/main/docs`;
const WINDOWS_README = `https://github.com/${WINDOWS_REPO}#`;

// The Linux guides cover udev rules, systemd and Distrobox, none of which exist on Windows.
export const INSTALLATION_GUIDES: Record<InstallationGuide, string> = IS_WINDOWS
  ? {
      usb_permissions: `${WINDOWS_README}requirements`,
      service_modes: `${WINDOWS_README}running`,
      distrobox: `${WINDOWS_README}running`,
      troubleshooting: `${WINDOWS_README}help-and-diagnostics`,
    }
  : {
      usb_permissions: `${LINUX_GUIDES}/usb-permissions.md`,
      service_modes: `${LINUX_GUIDES}/service-modes.md`,
      distrobox: `${LINUX_GUIDES}/distrobox.md`,
      troubleshooting: `${LINUX_GUIDES}/troubleshooting.md`,
    };
export interface ContainerDeployment {
  version: number;
  owner_uid: number;
  owner_name: string;
  route: {
    launch: { name: string; host_enter: string; binaries: string };
    user_config: string;
    system_config: string;
    user_working_directory: string;
    system_working_directory: string;
  };
}
