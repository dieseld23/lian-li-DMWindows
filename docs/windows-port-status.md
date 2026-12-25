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

- The Linux build has not been re-run since these changes, and code Linux
  also uses was restructured: `video/process.rs`, `sensors/command.rs`, the
  daemon's `persistence.rs`, `state_backups.rs`, `catalog_references.rs`, IPC
  server and entry point, plus the two helper programs' entry files. It needs
  a Linux `cargo test` (WSL or upstream CI) before anything is offered
  upstream.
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
  `uninstall-service.ps1`. There is no packaged installer.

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
