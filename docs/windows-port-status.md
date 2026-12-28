# Windows port status

Working notes for the Windows port of
[sgtaziz/lian-li-linux](https://github.com/sgtaziz/lian-li-linux). Branch
`windows-port`; the original is the `upstream` remote. Design:
`docs/superpowers/specs/2026-12-25-windows-port-design.md`.

## Build environment

Installed with winget: Rust (toolchain 1.98 from `rust-toolchain.toml`), Visual
Studio 2022 C++ Build Tools, CMake, NASM, LLVM and the FFmpeg shared build.

The build needs these on `PATH`: `~/.cargo/bin`, CMake, NASM
(`%LOCALAPPDATA%\bin\NASM`), LLVM and FFmpeg's `bin`. It also needs
`LIBCLANG_PATH` (LLVM `bin`) and `FFMPEG_DIR` (the FFmpeg shared build root).

## Crates

| Crate | Windows state |
|---|---|
| `lianli-shared` | Compiles, tests pass, Clippy clean |
| `lianli-transport` | Compiles, tests pass, Clippy clean |
| `lianli-devices` | Compiles, 340 tests pass, Clippy clean |
| `lianli-media` | Compiles, 341 tests pass, Clippy clean |
| `lianli-control` | Compiles with a small Windows implementation of what the daemon calls (`src/windows/`); 7 tests pass. The Linux service management is compiled out |
| `lianli-daemon` | Compiles, 374 tests pass, Clippy clean. Ran once in console mode against real hardware (see below) |
| `lianli-gui` | Compiles, 24 tests pass, Clippy clean. Windows modules live in `src-tauri/src/windows/` |
| `lianli-evdi`, `lianli-display`, `lianli-session` | Compile to nothing on Windows (LCD as a monitor is out of scope for the first version) |

## Verified on hardware

Read-only USB listing: libusb's WinUSB backend lists the wireless TX (`0416:8040`) and RX
(`0416:8041`) dongles with bulk endpoints `0x01` and `0x81`, as the drivers
expect. Nothing has been opened, claimed or written yet.

CPU temperature: a throwaway probe run as administrator read 60 to 63 °C from
the Ryzen 7 9800X3D through PawnIO 2.2.0, and the default-sensor picker chose
it. Run unelevated, the same probe fails with "Access is denied" and retries
every ten seconds. This was before the sensor was moved under `walk_hwmon`;
the read path is unchanged but that listing path has not been re-run elevated.

## Known gaps in ported crates

- **LCD template catalog** (`template/catalog_windows.rs`): storage, review and
  removal are stand-ins. Install returns an error. The Linux code pins
  directories through `/proc/self/fd`; Windows needs its own store.
- **Identical wired HID controllers**: Windows HID paths carry no port
  topology, so two controllers with the same VID/PID and usage page are
  rejected instead of guessed (`detect/backends.rs`).
- **Curve motor calibration** never carries across a daemon restart on Windows
  (`hs2_oled_led/motor.rs`), which is the safe default.
- **Sensors**: CPU usage, memory, NVIDIA (`nvidia-smi`), network and disk
  rates work. CPU temperature works on AMD Zen (families 17h to 1Ah) through
  the PawnIO driver, which must be installed separately and only answers
  administrators or SYSTEM. It appears as `k10temp`/`temp1`, the identity
  Linux uses, so configurations carry over. Still missing: Intel CPU
  temperature, motherboard and drive temperatures, fan RPM inputs, PWM header
  sync and AMD GPU sensors.
- **PCI bus contention**: the temperature read waits 10 ms for the shared
  `Global\Access_PCI` mutex. Another monitor holding it makes that one read
  fail; fan control keeps the last valid reading for five seconds.
- **Network adapters** include Windows' virtual Wi-Fi Direct adapters, which
  report as hardware.
- **Sensor shell commands** run through `cmd /C` instead of `sh -c`.
- **Bounded HID writes** rely on hidapi's fixed one-second Windows timeout, so
  a shorter requested timeout is not honoured.
- **Paths** in `installation.rs` and the runtime sensor files still point at
  Linux locations.
- **Fonts** are listed by file name from `%SystemRoot%\Fonts`, not by family
  name. The default is Segoe UI.
- **Transcode size limit**: Linux caps ffmpeg's output with `RLIMIT_FSIZE`.
  Windows only checks the size after ffmpeg exits (`video/h264.rs`).
- **VAAPI** hardware encoding is Linux-only and compiled out.

## Verification gaps

- The Linux build was checked on 2026-12-25 in Ubuntu 24.04 (WSL) with the
  four steps of the upstream workflow: `cargo fmt --all --check`, Clippy on
  the workspace with warnings denied, `cargo build` and `cargo test`. All four
  pass after fixing three Unix-only test imports and one lint. Nothing was run
  against hardware on Linux, and GitHub Actions has not run on the fork.
- Many process tests call `sh`. They pass here because Git for Windows puts
  `sh` on `PATH`; on a machine without it they would fail.

## Local repository setting

`core.autocrlf` is set to `input` for this clone so Rust sources keep Unix
line endings, which the multi-line edits and upstream expect.

## Third-party files

`crates/lianli-shared/vendor/pawnio/AMDFamily17.bin` is the signed PawnIO
module (LGPL-2.1-or-later, license alongside it). It is compiled into Windows
builds only. See the README in that folder for its source and hashes.

## Daemon on Windows

- **IPC** is a named pipe, `\\.\pipe\lianli-daemon`, carrying the same
  line-delimited JSON as the Unix socket (`lianli-shared/src/local_socket`).
  SYSTEM, administrators and the pipe's owner have full control; interactive
  users may read and write but cannot create pipe instances.
- **Modes**: `lianli-daemon` runs in the console with settings in
  `%APPDATA%\lianli`. `lianli-daemon --system` runs under the service control
  manager as service `LianLIDMDaemon`, or in an elevated console, with settings
  in `%ProgramData%\lianli` and logs in its `logs` folder (this start and the
  previous one, 8 MiB each at most).
- **Single owner**: a `Global\` mutex replaces the Linux lock file, and the
  daemon refuses to start while the `LConnectService` or
  `LConnectServiceWatcher` service is running.
- **Restart** rebuilds the daemon in place instead of re-executing.
- **Shutdown** comes from Ctrl+C, console close, or the service manager's stop
  and shutdown controls.
- **Install scripts**: `packaging/windows/install-service.ps1` and
  `uninstall-service.ps1`. See "Setup program" for the packaged installer.

## Security decisions for a privileged daemon

PawnIO only answers administrators, so the service runs as SYSTEM, while any
interactive user may send it settings. Linux avoids this by running the system
daemon as an unprivileged `lianli` account.

- **Sensor shell commands are refused** whenever the daemon is elevated.
  Otherwise any user could run a command as SYSTEM.
- **The state directory is protected**: only SYSTEM and administrators may
  access `%ProgramData%\lianli`, and a directory an ordinary account created is
  refused, because that account could have planted the settings.
- **Open risk**: media files chosen by a user are decoded by the daemon and by
  `ffmpeg`, as SYSTEM. A decoder flaw would run with those rights. The safer
  design is an unprivileged daemon plus a tiny privileged helper that only
  reads the CPU temperature.
- **`ffmpeg` and `nvidia-smi` are found through the machine `PATH`**, so a
  user-writable directory on it would be a path to SYSTEM.

## More known gaps

- **IPC peer identity**: no pipe client counts as the daemon's own account, so
  the IPC stop request and 3D theme import are refused on Windows.
- **Backup restore and deletion** are ported but their tests rely on symlinks
  and run on Linux only.
- **Installation Health** reports no Windows findings yet.
- **OpenRGB**: Winsock does not wake a blocked receive on shutdown, so client
  sockets are also cancelled (`openrgb_server::interrupt`). Its buffer
  back-pressure tests are Linux-only.
- **Wired HID** always uses hidapi on Windows and devices are never reset at
  startup. No wired HID device has been tested.
- **First-run latency**: a newly built executable can take over a second to
  start child processes while antivirus scans it, which exceeds the one-second
  sensor command timeout once.

## First hardware run (2026-12-25, console mode, unelevated)

L-Connect's services were stopped first. The daemon ran for 92 seconds with a
fresh default configuration and debug logging, then was stopped with Ctrl+C.

Found and opened:

| Device | How | Reported |
|---|---|---|
| Wireless TX and RX dongles (`0416:8040`, `0416:8041`) | WinUSB bulk | Master MAC and channel 8, firmware 16 |
| UNI FAN TL Wireless LCD group, 3 fans | RF | About 800 to 850 rpm each |
| UNI FAN TL Wireless group, 3 fans | RF | About 750 to 870 rpm each |
| UNI FAN TL Wireless group, 2 fans | RF | About 630 to 840 rpm each |
| HydroShift LCD AIO (`0416:7398`) | hidapi | Pump 2700 rpm, fan channel 0 rpm, firmware `V3.0C.013` |
| Three TL wireless LCD fan screens (`1cbe:0006`) | Listed, 400 px | Not streamed to |

Verified:

- Named-pipe IPC from a separate process: `Ping`, `GetDaemonInfo`,
  `ListDevices` (7 devices), `GetTelemetry`, `ListSensors` (30 sensors),
  `GetInstallationHealth`, `GetRgbCapabilities`.
- Ordered shutdown on Ctrl+C in 1.8 s; the process, pipe and mutex were gone
  afterwards and every device still reported OK to Windows.
- Resource use: 23 MB private memory, 21 threads, 1.95 CPU-seconds over 92 s
  (about 2% of one core) with debug logging on.

What the daemon wrote to hardware: the HydroShift LCD initialisation, which
applies the default screen settings (brightness 50, rotation 0) and enables
PWM control. No fan speed, pump speed or lighting command was sent, because
the default configuration has no fan groups, curves or effects.

Not yet exercised: setting a fan speed or curve, lighting, LCD playback, CPU
temperature inside the daemon (needs elevation), service mode, suspend and
resume, hotplug, dongle recovery and in-place restart.

## Fan control test (2026-12-25, console mode, unelevated)

With L-Connect stopped, a guarded `SetFanConfig` request over the pipe set the
two-fan `UNI FAN TL Wireless` group to a fixed
PWM of 128 (50%).

- The group went from about 700 rpm to a steady 1135 rpm within a few seconds.
  The fans reported PWM `[128, 128, 0, 0]` and acknowledged every command with
  no retries.
- The other two wireless groups and the AIO pump (2700 rpm) were not changed.
- The daemon re-sent the unchanged target once a second. That is the original
  keepalive (`PWM_KEEPALIVE_INTERVAL`), not a Windows difference.
- The setting was saved to `%APPDATA%\lianli\config.json` through the normal
  persistence path, then cleared again with an empty `SetFanConfig`.
- After commands stopped the fans held 1137 rpm for the 47 seconds observed,
  so this firmware keeps its last commanded speed.
- Ctrl+C shut the daemon down in order in 2.1 s. No warning or error was
  logged in the 116-second run. Memory stayed at 23 MB.

Still not exercised: curves driven by a temperature, the 100% fail-safe on
Windows, lighting, LCD playback, AIO pump control, service mode, suspend and
resume, hotplug.

## App window on Windows

The Tauri app renders through WebView2. The frontend builds unchanged apart
from hiding three Linux-only panels (`src/utils/platform.ts`).

| Area | Windows implementation |
|---|---|
| Daemon client | Named pipe through `lianli_shared::local_socket`; one pipe for every daemon mode |
| Tray | Tauri's tray icon in place of `ksni`, same menu and quit handling. Minimizing the main window hides it to the notification area (Windows only); the icon appears for that even when "close to tray" is off |
| Theme | Light or dark and the accent colour from the registry, re-read on change |
| Links | `rundll32 url.dll,FileProtocolHandler`, https only, as on Linux |
| Installation Health | L-Connect conflict, daemon reachable, console or service mode, plus the daemon's own findings |
| Diagnostic export | Service log from `%ProgramData%\lianli\logs` (administrators only), or a chosen file |
| Service switching, container setup, media import | Not applicable. The commands exist and return an explanatory error; their panels are hidden |
| Build | `build.rs` calls `npm.cmd`; `icons/icon.ico` was generated from `icons/icon.png` with `tauri icon` |

Gaps:

- Windows-only messages (installation findings, service errors) are English
  only. They carry no translation keys yet.
- No installer or Start menu entry. `bundle.targets` is still `all`.
- Starting and stopping the service from the app is not offered, because it
  needs administrator rights.

## App window run (2026-12-25)

Release builds: `lianli-daemon.exe` 25.7 MB, `lianli-gui.exe` 17.5 MB. Windows
builds link with an 8 MiB main-thread stack (`.cargo/config.toml`), matching
Linux; the FFmpeg bindings generator overflowed the 1 MiB default.

- The app connected to the console daemon over the pipe and showed all seven
  devices with live speeds, in the Windows dark theme.
- A configuration was saved from the app: all three wireless groups at fixed 50%
  and a solid colour on the AIO screen. The daemon applied the fan speeds
  (about 1040 to 1140 rpm). Whether the screen showed the colour was not
  confirmed.
- Installation Health showed the Windows findings.
- Minimizing hid the window while the process kept running, and a second
  launch restored it through the single-instance handler. Clicking the tray
  icon itself was not exercised by the test.
- Fans page: "Motherboard" mode is unavailable because no motherboard fan
  headers are listed on Windows.

Correction to the fan test above: the two-fan group did not keep its fixed
speed indefinitely. It held for the 47 seconds observed, but by the next
daemon start about 15 minutes later it reported PWM 0 again and was following
its own default, so these fans fall back by themselves once commands stop.

## Naming on Windows

The Windows edition is named **Lian Li DM** and its service
**LianLIDMDaemon** (display name "Lian Li DM Daemon").

- `src-tauri/tauri.windows.conf.json` sets the product name and window title.
- The frontend replaces "Lian Li Linux" with "Lian Li DM" in every translated
  message on Windows (`postTranslation` in `src/i18n/index.ts`), so the locale
  files stay identical to the original.
- Unchanged: the bundle identifier `com.sgtaziz.lianlilinux`, the settings
  folders (`lianli`), the pipe name, the executable names, the `lianli-linux.`
  browser storage prefix and the daemon's log banner.

## Service install (2026-12-25)

`install-service.ps1` was run elevated twice (install, then update).

- Files went to `C:\Program Files\Lian Li DM` (daemon, app, FFmpeg DLLs,
  `ffmpeg.exe`, `ffprobe.exe`), with a Start menu entry for all users.
- `LianLIDMDaemon` runs as LocalSystem with automatic start and three restart
  attempts a day after a failure.
- The L-Connect services were already set to manual start.
- Console settings were copied into `%ProgramData%\lianli`, and the service
  applied them: three wireless groups at fixed 50%.
- Self-test: the service stopped in order in 2.9 s on a stop request and
  started again.
- Over the pipe the service reports `mode: system` and lists the CPU control
  temperature (54 °C at the time) next to the GPU temperature.

Fixed during this step: the CPU sensor was listed only when a read succeeded
at that instant, and something else on this PC holds the shared PCI lock
often enough that one listing in six missed it. The sensor now stays listed
whenever the driver session is open, and the lock wait is 50 ms instead of 10.

Not yet tested: starting at boot (no restart since install), behaviour when
L-Connect is started while the service runs, service recovery after a crash,
and the uninstall script.

## Fan curve test (2026-12-26 UTC)

Run against the installed service on the two-fan wireless group, with a curve
on the CPU control temperature (40 °C 25%, 50 °C 35%, 60 °C 55%, 70 °C 80%,
80 °C 100%). The other groups stayed at fixed 50%. The saved settings were
restored afterwards and read back identical.

- The curve works. At idle the group followed the temperature between about
  660 and 1000 rpm, and on a compile spike to 68 °C it reached 1700 rpm within
  four seconds.
- Fail-safe works. With the curve pointed at a sensor that does not exist,
  telemetry flagged the full-speed fallback within four seconds and the group
  read 2300 rpm about eight seconds later.
- The Windows test suite passes with the Linux fixes applied.

Defect found and fixed: **wireless fan control stalled under heavy CPU
load.**

- With all 16 threads busy, every status poll of the receiver dongle fails
  with "missing or invalid GetDev response": no reply, or a reply without the
  expected first byte, within the 100 ms first-read timeout
  (`poll_and_discover`, `validate_discovery_response`).
- Each failure doubles the wait before the next poll (2, 4, 8, 16 s in
  `start_polling`), so one loaded stretch leaves the daemon blind for 14 to 30
  seconds. That matches the frozen readings exactly.
- After 15 s without a reply the devices are dropped. The service log then
  shows "Discovered 0 wireless device(s)" and the fan controller logs "Fan
  group N: waiting for wireless device" for all three groups, so no speed
  commands are sent until a poll succeeds again.
- Five failures in a row trigger a TX reset, and polling stops after three
  resets without a success. A sustained all-core load has not been run to see
  whether that happens.
- The same failure shows up singly at idle about ten times in 30 minutes,
  mostly while a build was running. One poll returned a single device and one
  returned an "Unknown" identity for a published group.
- Cause, from a run with debug logging for `lianli_devices::wireless`: the
  rejected replies are 192 to 384 bytes that start in the middle of a device
  record. The head of the 512-byte reply is missing, so the 64-byte chunked
  read with 5 ms and 10 ms timeouts (`read_flush`, `read_silence_checked`)
  loses or misaligns data when the daemon is not scheduled promptly. A short
  reply of 130 bytes or more still passes validation, which can leave a tail
  for the next poll.
- Priority test, one 20 s all-thread load each: at normal priority 18 polls
  succeeded and 5 were rejected; with the process at above-normal priority 37
  succeeded and none were rejected, the same rate as idle.
- First mitigation, later removed: the daemon raised itself to above-normal
  priority at start on Windows.
- Re-test with the fix installed, curve on the two-fan group: three 20 s
  loads and one 120 s load on all 16 threads (utility measured at 116%). One
  poll failed ("truncated GetDev response") in 180 s of load, readings stayed
  live, no group was dropped and the fan controller never waited for a
  device. Before the fix every loaded stretch failed repeatedly.
- One-transfer read tried and it does not fix the cause. With the status
  poll reading the whole buffer in one transfer (uncommitted
  `read_whole_checked`), 60 s of all-thread load at normal priority still
  gave 11 good polls and 10 rejected, with the same missing head, and all
  three groups were dropped once. At above-normal priority: 92 good, none
  rejected.
- The one-transfer read also slowed polling from about 544 ms to 651 ms per
  cycle. The transfer asks for 512 bytes and waits out its 100 ms timeout, so
  a page on the wire is shorter than 512 bytes. Rejected lengths of 320 and
  384 bytes, missing exactly one or two 64-byte packets, point to 448.
- Cause confirmed by a read-only probe of the receiver dongle with the
  service stopped. A one-page reply is 448 bytes: a 4-byte header and ten
  42-byte records padded to seven 64-byte packets. The dongle streams it at
  about one packet per millisecond and does not hold it:

  | Read started | Bytes received |
  | --- | --- |
  | Right after the write | 448, complete, 10 of 10 |
  | 1 ms later | 448 or 384 |
  | 2 ms later | 320 |
  | 3 ms later | 192 to 256 |
  | 4 ms later | 128 |
  | 6 to 50 ms later | 64, the last packet only |
  | Pending before the write | 448, complete, 10 of 10 |

  A 448-byte read completes in under 5 ms. A 512-byte read waits out its
  whole timeout.
- This is device behaviour, so the same loss is possible on Linux whenever
  the daemon is delayed between the write and the read. Not tested there.
- Fixed on Windows: the status poll submits its read before it writes the
  command (`RusbBulk::write_with_pending_read`, `pending_read.rs`) and asks
  for exactly 448 bytes when one page is requested. Replies of more than one
  page keep the 512-byte allowance and end by timeout, because their layout
  could not be measured with three devices. Linux keeps the original read.
- Probe under all-thread load, 150 polls each at normal priority: write then
  read returned a complete reply 34 times, read pending first 150 times.
- Service with the fix, 60 s of all-thread load each: 108 good polls and none
  rejected at normal priority, 113 and none at above-normal. Poll cycle 531 ms
  idle and 555 ms under load at normal priority, against 544 ms before.
- The priority raise was then removed, since it rested on the earlier
  diagnosis. Service at its normal priority with the fix, 90 s of all-thread
  load: 163 good polls, none rejected, poll cycle 554 ms.
- A game or other real sustained workload has not been tried.
- Not checked on Linux or against L-Connect.

Smaller findings from the same run:

- The sensor list reported CPU usage as 0% during full load.
- A synthetic all-thread load (measured at 116% utility) only raised the CPU
  reading to about 48–55 °C over two minutes, while compile bursts reached
  75 °C. The reading was not cross-checked against another tool.
- The app cannot read the service's log, so a diagnostic export on Windows
  cannot include it.

## App fixes after first real use (2026-12-26 UTC)

- **Curve without a sensor ran fans at full speed.** A curve with no source
  fell back to a Linux shell command for thermal zone 0, which gives no
  reading on Windows, so the fail-safe held every fan on it at 100%. On
  Windows the default is now the CPU temperature
  (`FanCurve::effective_source`), mirrored in the app, with its own wording in
  all three languages. Verified on the installed service: the same curve read
  44 °C and the fans fell from about 2300 to 520–600 rpm. Without a readable
  CPU temperature (no PawnIO, or an Intel CPU) the default still has no
  reading and the fail-safe still applies.
- **No tray icon.** The icon only appeared with "Keep running in the tray when
  closed" on, which defaulted to off. It now defaults to on for Windows until
  the user changes it. Verified: the icon is in the taskbar notification area
  with the app open. Its accessible name showed both the offline and the
  connected tooltip, which was not investigated.
- Still not built: starting the app with Windows.
- The "Custom command" box on the Fans page still shows a Linux example, and
  commands do not run under the Windows service.

- **HydroShift screen showed wrong colours, blank or overlapping pictures.**
  The pictures were correct: the JPEG the daemon builds is byte-identical on
  Windows and Linux, and the report sizes match the device descriptor (64,
  512 and 1024 bytes with the id byte). The cause is delivery speed. A
  1024-byte report completes in about 0.25 ms on Windows, and at that rate
  the panel drops packets of a multi-packet frame and draws only part of it.
  A small solid-colour frame (5 packets) then shows a wrong flat colour, and
  a larger picture shows blank, bars or the previous picture underneath.
  Test cards sent with 3 ms between packets drew whole; the same cards sent
  unpaced overlapped. The daemon now waits 3 ms between the packets of one
  transfer on Windows (`PACKET_GAP` in `hydroshift_lcd/controller.rs`). The
  frame rate told to the panel (10 to 24) made no difference once packets
  were paced, and neither did chroma subsampling or quality.
- Cost of the gap: a 17-packet picture takes about 50 ms to send, so JPEG
  playback on this screen tops out near 10 to 20 frames a second depending on
  picture size. Gaps under 3 ms were not tried. H.264 playback, which uses
  the same packet loops, was not tested.
- The panel sends no reply to a JPEG frame on this firmware (V3.0C.013, 1.3),
  so a dropped packet cannot be detected from the host.
- One test card showed a green cast (black drawn green, white drawn
  lavender) while the others were correct. It did not come back: cards sent
  after an LCD control command in mode 1 and in mode 4, both at brightness
  100, had correct colours. A card sent by the installed service was read on
  the screen with no colour complaint, which is weaker evidence. The cause is
  unknown.
- The rotation byte of the LCD control command (values 0, 1 and 3 tried in
  mode 1) did not turn JPEG frames on this firmware. Pictures are turned by
  the daemon before sending, through the screen's Orientation setting. On the
  test machine's pump head mounting the upright setting is 270. A CPU
  temperature gauge sent by the installed service at 270 was confirmed on the
  screen.

- **Pixel cleaner failed with "os error 3".** Its session id was read from
  `/dev/urandom`. On Windows it now comes from the system random generator
  (`random_bytes` in the daemon's `service/pixel_cleaner.rs`). Verified
  through IPC on the installed service: a 15-minute session prepared,
  activated, reported itself active on the HydroShift screen and stopped on
  request. What the screen showed during the run was not observed.

## Revert button (2026-12-26)

The unsaved-changes bar has a Revert button beside Save. It reloads the
daemon's saved config and drops the draft on every page. Edits that reached
hardware before a save (per-LED painting and the motherboard sync switch) are
followed by the saved lighting being sent back to those devices.

Verified in the installed app: a draft frame rate and an added fan curve were
discarded, the bar and the sidebar marker cleared, and the daemon's config was
unchanged afterwards. Not verified: the lighting being sent back on real
devices, and the Spanish and Chinese wording by a speaker.

The app does not reload the config when another client changes it, so a save
from a window opened earlier overwrites that change.

## Setup program (2026-12-26)

`packaging/windows/build-installer.ps1` builds `LianLiDM-Setup-<version>.exe`
with Inno Setup 6 from `lian-li-dm.iss`. The wizard copies the files, calls
`install-service.ps1 -StopOnly` before and `-RegisterOnly` after copying,
offers a desktop shortcut and setting L-Connect to manual start, warns when
the WebView2 runtime is missing, and offers the PawnIO download page when the
driver is absent. Its uninstaller calls `uninstall-service.ps1 -ServiceOnly`
and asks whether to remove settings. It is not code signed.

The programs now link the Visual C++ runtime statically (`crt-static` in
`.cargo/config.toml`). Before that, neither program started on a Windows
without the Visual C++ redistributable: the service failed to start and the
app did not open.

Checked in Windows Sandbox with the 76 MB setup file, with no Lian Li
hardware, L-Connect or PawnIO present:

- Silent install: exit 0, service running as LocalSystem with automatic
  start, Start menu and desktop shortcuts, an installed-apps entry, and the
  settings folder owned by Administrators with access for SYSTEM and
  Administrators only.
- Silent install over the running installation: exit 0, service running
  again, a file placed in the settings folder kept.
- Silent uninstall: exit 0, service, program folder, shortcuts and the
  installed-apps entry gone, settings kept.
- The wizard's task and finish pages were captured from an interactive run.

Two faults were found and fixed there. The service update step passed a
quoted path to `sc.exe`, which Windows PowerShell 5.1 mangles; it now uses
`Win32_Service.Change`. The WebView2 check trusted a registry version whose
folder was gone; it now requires the folder.

Not checked: the installer on a PC with devices, an update from an
installation made by the install script, the L-Connect task, the uninstaller's
settings question in a non-silent run, the Spanish wizard text, and the app
window after install, because the Sandbox's WebView2 runtime is unusable.

## Windows wording in the app (2026-12-26)

On Windows the app now hides the HID backend choice and the fan curve's
custom command field, names the daemon connection a pipe, drops the GNOME tray
note, gives Windows steps when the service is not running or no device is
found, links the help buttons to this repository's README, checks this
repository for updates, and credits the Windows port and the original project
in About. Type and locale checks pass; the pages were not looked at in a
running app after the change.

The app reloads its settings when the daemon reports a new
`config_revision` in telemetry and there are no unsaved edits. Unsaved edits
are kept, so a save made from them still overwrites the other change.

The remaining Linux wording is covered under "Diagnostic export on Windows".

## Curve graph on the AIO page (2026-12-26)

A pump or cooler fan set to a curve now shows that curve's graph and point
list under it on the AIO page (`InlineCurveEditor.vue`), with a note that the
curve is shared with whatever else uses it. The pump's graph starts open and
the fan slots' start closed. Seen in a running app on the test machine with
the pump on a curve, including the live temperature marker. Dragging points
there and saving was not tried.

The user reported on 2026-12-26 that images and videos work on the LCD
screens. Which screens and which media were not recorded; a video had just
been set on a TL wireless LCD fan screen. This is the first report of video
playback after the packet pause.

## Diagnostic export on Windows (2026-12-26)

The export needs the daemon's log, and the service's log file can be read
only by administrators, so an app run by an ordinary user had no logs and
could not save a report. The daemon now answers a `GetDaemonLog` request with
the newest 100 lines of the log file it writes, and the app asks for that
before trying the file. A daemon started from a console writes no log file and
refuses the request. On Linux the request is refused, because the journal is
the source there.

Checked in Windows Sandbox against the installed service: an administrator
and a standard account each received the eight lines of the current start,
including the startup banner, while the standard account was denied the log
file itself. The pipe grants ordinary users read and write-data only, so a
client that asks for full write access is refused; the app asks for the
narrower rights.

Also changed for Windows: the daemon's command-line help and startup banner
name Lian Li DM, the custom command option is gone from the sensor lists, the
asset access notice links to this repository, and the export dialog hides the
journal-based log source choice and words the missing-log message for the
service.

Linux check in WSL on these changes: formatting and Clippy clean, 1,731
tests passed.

Not checked: the export dialog itself in a running Windows app (preview,
redaction and saving), and the new wording on screen.

## Pump curve and per-group temperature (2026-12-27)

A pump no longer picks from the fan curves. Each pump keeps one curve of its
own in its AIO settings (`pump_curve`, with its own temperature sensor), and
`pump_speed` holds the reserved value `__pump_curve__` while the pump follows
it. The two kinds of curve mean different things: a fan curve's percent is a
duty, while a pump curve's percent spans the pump's speed range.

Each fan group can also carry a temperature sensor of its own
(`temp_source` on the group, `fan_temp_source` for an AIO's fans). When set,
the group's curves read that sensor in place of each curve's own. Without it
nothing changes.

Old settings: on load, and when an older app saves, a pump that names a fan
curve gets a copy of that curve and its sensor as its own. A pump that names
a curve which no longer exists is left alone and keeps running at full
speed. The fan curve list and the fan assignments are not touched.

Telemetry gained `channel_temperatures`: the reading last used by each pump
on its own curve and by each group with its own sensor. A lost reading still
sends that pump or group to full speed after five seconds.

Checked: shared and daemon tests, Clippy and formatting; the saved settings
of the development PC run through the load step (the pump received its copy
of the curve it followed, the rest was unchanged); the AIO and Fans pages in
a browser against recorded data from the running service, including the
saved payload.

Linux check in WSL on this change: formatting and Clippy clean, 1,750 tests
passed. One earlier run stopped on
`removal_rechecks_authorization_and_contents_before_deleting_partial_install`
in the template catalog code. That test fails when it runs alone, with or
without this change (8 of 8 runs without it), and passes inside the full
suite, so it depends on timing and is not caused by this change.

Not checked: on hardware or in the installed app.

## First release, 0.1.0-alpha (2026-12-27)

The port has its own version numbers from here on. The workspace version is
`0.1.0-alpha`; it is based on version 1.4.0 of the original app. The setup
script passes Inno Setup a numbers-only version for the file version fields.
The app's update check now looks at this repository's releases on every
platform and accepts a pre-release running version: a release with the same
numbers replaces its own pre-release.

The release is tagged `v0.1.0-alpha` and marked as a pre-release. It is built
from the source of the first setup program (commit 71cb5bc) plus the two
version commits, so it does not contain the pump curve and per-group
temperature change above. The upstream release workflow skips tag pushes
outside the original repository.

How it was built: `cargo build --release --locked -p lianli-daemon -p
lianli-gui` with `RUSTFLAGS` set to the flags from `.cargo/config.toml` plus
`--remap-path-prefix` for the user profile folder and the build folder, so
the programs do not contain the build machine's paths. Then
`packaging\windows\build-installer.ps1`.

Checked: neither program contains the user profile path. In Windows Sandbox,
without devices: silent install (service running as LocalSystem with
automatic start, Start menu and desktop shortcuts, installed apps entry
"Lian Li DM 0.1.0-alpha"), install over the running install (settings kept),
silent uninstall (service, files and shortcuts gone, settings kept), and the
service log request from an administrator and a standard account.

Not checked: this setup file on a PC with devices attached, the wizard past
its WebView2 warning (Sandbox has no usable WebView2), and the app's version
display on screen.

Known gap: `packaging/debian/build.sh` accepts only a plain `X.Y.Z` workspace
version and stops with an error on `0.1.0-alpha`. The Arch and Fedora recipes
still name 1.4.0. No Linux packages are published from this repository.

## Pump curve on hardware (2026-12-27)

A setup file built from the branch after the release (0.1.0-alpha plus the
pump curve and per-group temperature change) was installed on the
development PC over the published 0.1.0-alpha. Read from the installed
service afterwards: the HydroShift LCD pump is set to its own curve, the
curve and its CPU temperature source survived in the settings file, the pump
ran at 2,580 rpm at 53 °C where the curve asks for about 27% of its range
(2,620 rpm), and the pump's reading is published in `channel_temperatures`.
The three wireless fan groups kept following their curves.

Before that install, the published 0.1.0-alpha ran with settings saved by a
newer test daemon. It did not know the pump's own curve and held the pump at
full speed (3,780 rpm), reported as "Cooling fallback active". This is the
expected result of running an older build on newer settings.

The update notice ignores a cached answer from another repository. Builds
before 2026-12-26 checked the original project's releases and cached 1.4.0,
which the 0.1.0-alpha app then offered as an update.

Not checked: a fan group or the AIO's fans on a sensor of their own, a lost
sensor on the pump's curve, and editing the pump's curve in the installed
app.

## Version 1.4.1-Win and the upstream merge (2026-12-27)

The original project's 1.4.1 was merged: its fix that reads leftover replies
from a USB fan screen when the screen is opened and when it recovers
(`winusb/lcd/core.rs`), and its version bump. The only conflict was the
version number.

The version scheme changed at the owner's request. The workspace version is
now the original app's version with `-Win` added, `1.4.1-Win`, instead of
the port's own numbers. Releases are tagged the same way, `v1.4.1-Win`. The
update check compares the numbers only and keeps the suffix, so the notice
and its link name the release as tagged. The published `v0.1.0-alpha`
pre-release keeps its name.

An app and a daemon with different version text refuse changes from each
other, so a PC running the 0.1.0-alpha build needs both replaced together,
which the setup program does.

`packaging/debian/build.sh` still accepts only a plain `X.Y.Z` version.

## Release 1.4.1-Win (2026-12-27)

Tagged `v1.4.1-Win`. It contains everything up to this point: the original
project's 1.4.1, the pump's own curve, a temperature sensor per fan group,
the motherboard, drive and Intel CPU temperature sensors, the AIO screen
settings hidden for wired coolers, and the retry of a cancelled read below.

HydroShift reconnect on media swap. Each time a settings save swapped the
HydroShift screen's media, the daemon logged a failed read
(`ERROR_OPERATION_ABORTED`), reopened the device and re-sent the screen
settings. hidapi leaves a timed-out Windows read pending, and Windows cancels
a thread's pending reads when the thread exits, which the old stream thread
does on a swap. The next read on the handle reports the cancellation once.
`HidrawTransport::read_timeout` now reads again on the same handle for that
error; a second failure still reopens. Seen in a test daemon log as two
aborts, each about two seconds after a "media swapped" line, and none in the
other 53 minutes.

The setup file was built as described for 0.1.0-alpha and is the one
installed on the development PC, where the service listed twelve temperature
sensors and the pump followed its own curve.

Checked: workspace tests, Clippy and formatting on Windows; the Linux check
in WSL; install, update in place and uninstall in Windows Sandbox.

Not checked on hardware: the read retry on a real media swap, a fan group on
a sensor of its own, the LCD CPU gauge under load, and the Intel CPU sensor.

## Version 1.4.1-Win.2 and the startup settings (2026-12-27)

The port's own releases on one version of the original app are now told
apart by a number after `-Win`: `1.4.1-Win`, then `1.4.1-Win.2`, and so on.
The part before `-Win` always equals the original app's version, and the
number starts over when that version changes. The workspace version is
`1.4.1-Win.2`. It is not released.

- The update check compares the three numbers and then this revision, so
  an installed `1.4.1-Win.2` is told about `1.4.1-Win.3`. The published
  `1.4.1-Win` compares the three numbers only and will not announce a
  later revision of 1.4.1.
- The setup program's Windows file version carries the revision as its
  fourth field, `1.4.1.2`.

The app gained two settings on Windows, kept in the user's registry: Run at
startup, which adds the app to the programs Windows starts at sign-in, and
Start minimized, which opens the app hidden in the notification area on
every launch. A window that starts hidden is shown after 20 seconds if its
icon has not appeared. Uninstalling removes the startup entry.

Checked: the app's tests on Windows and in WSL; in Windows Sandbox, a normal
start, a hidden start that stayed hidden, reopening by a second launch, and
the uninstaller's cleanup. Not checked: the two switches in a running app.

## Hardware reported working (2026-12-28)

The user reported that the HydroShift LCD AIO, the UNI FAN TL Wireless
groups and the UNI FAN TL Wireless LCD group all work with the port. The
README now lists them as confirmed hardware and marks their rows in the
device tables as working. Lighting is counted from that report and from the
effects saved for those devices; which effects were tried was not recorded.
The user also confirmed that the TL Wireless LCD fan screens work.

## Built-in LCD templates (2026-12-28)

The online template catalog cannot install on Windows, so on Windows the
LCD page's catalog button is **Built-in templates**. It opens a gallery of 15
templates that ship inside the app: nine laid out for the 400 px fan screens
(Ring, Dual Ring, Tach, Big Digits, Pulse, Bars, Versus, Clock, Watch) and
six for the 480 px cooler screen (Quad, Command Center, Cores, Chrono,
Cooler, Traffic). Every template scales to either screen.

- The template files are `crates/lianli-gui/src/constants/builtin-templates`.
  They use no image, video or font files.
- The gallery asks the daemon for the sensor it would pick for each reading
  (CPU and GPU temperature and load, memory, network and disk speed), finds
  the cooler's pump, and has the daemon draw each preview with live
  readings.
- **Add** saves the template to the user's own list through the same request
  the editor uses. After that it is an ordinary template: it can be edited,
  duplicated or deleted. A reading with no sensor on the machine stays
  unset, and the card says so.
- Clocks are 12-hour with an AM/PM mark and dates put the month first. The
  gallery has a 12-hour or 24-hour choice and five date formats, kept for
  the next visit. They change the previews and what Add saves; a template
  that was already added offers **Update clock**, which changes only its
  clock and date text.
- Watch and Chrono redraw once a second for the second hand.
- The daemon is unchanged. Linux keeps the online catalog.

The LCD page's file-access row is hidden on Windows unless a file has a
problem, at the user's request. Linux keeps it because the row holds the
managed-copies button there.

Checked: a test that every built-in file matches the daemon's template
format, needs no files and is not tied to one machine's sensors; the app's
tests, Clippy and formatting on Windows and in WSL; the app's type and
translation checks; the installed daemon matched all nine reading
kinds and the pump on the test machine and drew all 15 templates with live
readings; the gallery page in a browser with a stand-in for the app's
backend, including adding, an already added template, a refused save, a
missing sensor, both time choices, a date choice and Update clock; the
three clock templates drawn by the daemon in all ten time and date
combinations.

Not checked: the gallery in the real app window, a template on a real
screen, the hidden file-access row in a running app, and the Spanish and
Chinese wording by a speaker.

## Reports from the test machine (2026-12-28)

- The user reported that the OpenRGB connection works with this setup: the
  HydroShift LCD AIO and the UNI FAN TL Wireless and TL Wireless LCD groups.
  The OpenRGB version and which effects were driven were not recorded.
- The user added Ring from the built-in gallery in the running app and put
  it on the cooler's screen.
- On this cooler's screen a faded copy of earlier content stays visible,
  and fixed vertical stripes about four pixels apart show on flat dark
  gray. Both also show on a plain solid color, and the sensor gauge frame
  the daemon draws measures flat, so they come from the unit and not from
  what the app sends. The pixel cleaner and a gauge background other than
  dark gray are the workarounds in the app.
