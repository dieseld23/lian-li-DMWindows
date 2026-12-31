<p align="center">
  <img src="assets/icons/icon.svg" width="128" height="128" alt="Lian Li DM">
</p>

<h1 align="center">Lian Li DM</h1>

<p align="center">
  A Windows port of <a href="https://github.com/sgtaziz/lian-li-linux">Lian Li Linux</a>, the open-source replacement for L-Connect 3.<br>
  Fan speed control, RGB/LED effects, LCD streaming, and sensor gauges for Lian Li devices, without L-Connect.
</p>

> **Status: beta.** Windows releases are on the
> [Releases page](https://github.com/dieseld23/lian-li-DMWindows/releases).
> This is the same app as
> [sgtaziz/lian-li-linux](https://github.com/sgtaziz/lian-li-linux), ported to
> run natively on Windows. All credit for the app, the device protocols and the
> interface goes to the original project. Only a few devices and features have
> been tried on Windows so far, on one PC. See
> [What works on Windows](#what-works-on-windows) before relying on it for
> cooling.

<table>
  <tr>
    <td><img src="docs/screenshots/devices.png" alt="Devices page with connected hardware, temperatures and device cards"></td>
    <td><img src="docs/screenshots/fan-curve.png" alt="Fan curve with typed points and the live temperature marker"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/fans.png" alt="Fans page with a speed mode for every fan and an All fans control"></td>
    <td><img src="docs/screenshots/rgb.png" alt="RGB page with a lighting preview and effect controls"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/lcd.png" alt="LCD page with screen settings and a live preview"></td>
    <td><img src="docs/screenshots/settings.png" alt="Appearance settings with the desktop accent color and light or dark style"></td>
  </tr>
</table>

Screenshots are from the original Linux app and use sample devices. The Windows
interface looks the same apart from what this port adds, such as cooling modes,
and follows your Windows accent color and light or dark setting.

**Contents:** [Why a Windows port](#why-a-windows-port) · [What it does](#what-it-does) ·
[Supported devices](#supported-devices) · [What works on Windows](#what-works-on-windows) ·
[Requirements](#requirements) · [Installing](#installing) · [Building](#building) · [Running](#running) ·
[Cooling modes and fan calibration](#cooling-modes-and-fan-calibration) ·
[Cooling safety](#cooling-safety) · [Security](#security) ·
[Differences from the Linux app](#differences-from-the-linux-app) · [Credits](#credits)

## Why a Windows port

L-Connect 3 is heavy for what it does. On the test machine it used about
430 MB of memory across three background processes and 2.9 GB on disk. In the
same machine's first hardware run, this port's background daemon used 23 MB
and about 2% of one CPU core with debug logging on. In everyday use, driving
four LCD screens, it takes about 50 MB.

The port keeps the original design: a small background daemon owns the
hardware, and the app window is an optional client that can be closed.

## What it does

These are the original app's features, unless noted. Not all of them have been
tried on Windows yet.

- **Fan curves.** Drag points on a chart or type exact temperatures and speeds. Give each
  port or fan its own Curve, Fixed or Off mode.
- **Cooling modes (experimental).** Fan calibration measures how well each fan
  group cools and how loud it is, then suggests Quiet, Balanced, Performance and Full modes for your PC. Added
  by this port, and people are needed to try it; see
  [Cooling modes and fan calibration](#cooling-modes-and-fan-calibration).
- **AIO coolers.** Control pump and radiator fan speeds, and choose the sensor readouts,
  theme and colors shown on AIO screens.
- **LCD screens.** Show images, GIFs, videos, solid colors, sensor gauges or custom
  templates, with live previews, framing, brightness and rotation.
- **Lighting.** Hardware and software RGB effects per zone, presets, direct per-LED
  control and an optional OpenRGB SDK server.
- **Alerts.** Switch every RGB device to an alert color when the CPU or GPU gets too hot.
- **Fits your desktop.** The interface follows your accent color and light or
  dark preference, in English, Spanish or Simplified Chinese.

## Supported Devices

The device support is the original project's. **Linux** is the original
project's own Tested column: **Yes** means a user confirmed the device on real
hardware there. **Windows** says whether it works with this port, confirmed on
one machine (Ryzen 7 9800X3D, RTX 5080, Windows 11). **Not yet** means it has
not been tried.

### Wired controllers and AIOs (HID)

| Device | Fan Control | RGB | LCD | Pump | Linux | Windows |
|--------|:-----------:|:---:|:---:|:----:|:-----:|:-------:|
| UNI FAN SL / AL / SL Infinity / SL V2 / AL V2 | 4 groups | Yes | - | - | Yes | Not yet |
| UNI FAN TL Controller | 4 ports | Yes | - | - | Yes | Not yet |
| UNI FAN TL LCD | 4 ports | Yes | 400x400 | - | Yes | Not yet |
| Galahad II Trinity AIO | Yes | Yes | - | Yes | Yes | Not yet |
| HydroShift LCD AIO | Yes | Yes | 480x480 | Yes | Yes | Yes |
| Galahad II LCD / Vision AIO | Yes | Yes | 480x480 | Yes | Yes | Not yet |
| Strimer Plus (wired) | - | Yes | - | - | Yes | Not yet |

### Wireless (via TX/RX dongle)

| Device | Fan Control | RGB | LCD | Pump | Linux | Windows |
|--------|:-----------:|:---:|:---:|:----:|:-----:|:-------:|
| UNI FAN TL V2 (LCD / LED) | Yes | Yes | 400x400 | - | Yes | Yes |
| UNI FAN SL V3 (LCD / LED) | Yes | Yes | 400x400 | - | Yes | Not yet |
| UNI FAN SL-INF | Yes | Yes | - | - | Yes | Not yet |
| UNI FAN CL / RL120 | Yes | Yes | - | - | Not yet | Not yet |
| HydroShift II LCD-C (Wireless) | Yes | Yes | - | Yes | Yes | Not yet |
| HydroShift II LCD-S (Wireless) | Yes | Yes | - | Yes | Yes | Not yet |
| Strimer Plus Wireless | - | Yes | - | - | Yes | Not yet |
| Lancool 217 Wireless | - | Yes | - | - | Not yet | Not yet |
| Lancool V150 Wireless | Yes | Yes | - | - | Not yet | Not yet |
| Universal Screen 8.8" Wireless | - | Yes | - | - | Not yet | Not yet |

Both V1 (VID 0x0416) and V2 (VID 0x1A86) wireless dongles are supported by the
original project. Only V1 has been tried on Windows. Wireless control requires
both TX and RX dongles.

### USB LCD screens and AIOs

| Device | Fan Control | RGB | LCD | Pump | Linux | Windows |
|--------|:-----------:|:---:|:---:|:----:|:-----:|:-------:|
| HydroShift II LCD Circle | Yes | Yes | 480x480 | Yes | Yes | Not yet |
| HydroShift II LCD Square | Yes | Yes | 480x480 | Yes | Yes | Not yet |
| Lancool 207 Digital | - | - | 720x1472 | - | Yes | Not yet |
| Universal Screen 8.8" | - | Yes | 480x1920 | - | Yes | Not yet |
| Vision 9.2" | - | - | 464x1920 | - | Yes | Not yet |
| TL Flex LCD | Yes | Yes | 400x400 | - | Yes | Not yet |
| SL Infinity Flex LCD | Yes | Yes | 400x400 | - | Not yet | Not yet |
| HydroShift II OLED Curve | - | Yes | 1080x2288 | Yes | Yes | Not yet |

If you try a device on Windows, please report the result.

## What works on Windows

The state of each feature on the test machine:

| Area | State |
|---|---|
| Device discovery over the wireless dongles and wired USB | Works |
| Reading fan and pump speeds | Works |
| Setting a fixed fan speed on a wireless group | Works |
| App window, tray icon, dark and light theme, accent color | Works |
| Sensors: CPU usage, memory, NVIDIA GPU, network and disk rates | Works |
| CPU temperature on AMD Ryzen (through the PawnIO driver) | Works when the daemon runs as the service |
| Temperature-driven fan curves | Work on the wireless fan groups |
| A temperature sensor per fan group | Added in 1.4.1-Win. Reported working on the test machine |
| AIO pump on its own curve | Works on the HydroShift LCD AIO. Fixed speed and motherboard sync are not yet tested |
| Cooling modes and fan calibration | Experimental. The Quick, Fans and CPU, Pump and normal Sound calibrations have run from start to finish on the test machine, and planned ones started there by themselves. Modes has run there with and without a microphone. Enhanced sound and Game have not yet run to the end. See [Cooling modes and fan calibration](#cooling-modes-and-fan-calibration) |
| Motherboard temperatures | Work on the MSI MAG X870E Tomahawk WiFi. Other boards are read only after you turn on a setting; see [docs/windows-sensors.md](docs/windows-sensors.md) |
| Drive temperatures | Listed for NVMe drives |
| Intel CPU temperature | Added in 1.4.1-Win. Not yet tested on Intel hardware |
| LCD images, video and sensor gauges | Reported working on the HydroShift LCD AIO screen and the TL Wireless LCD fan screens. Of the custom templates, only the built-in Ring has been shown on a screen |
| Built-in LCD templates | 15 ready-made templates, added from **Built-in templates** on the LCD page. The daemon draws all of them with live readings. Ring was added in the app and shown on the HydroShift screen; the others are not yet tried on a screen |
| LCD pixel cleaner | Runs on the HydroShift LCD AIO |
| Lighting effects | Reported working on the wireless fan groups. Not every effect was tried |
| OpenRGB SDK server | Reported working on the test machine |
| Running as a Windows service | Works. Starting at boot is configured but not yet confirmed after a restart |
| Setup program | In [Releases](https://github.com/dieseld23/lian-li-DMWindows/releases). Installing, updating in place and uninstalling were tested in Windows Sandbox, without devices attached. The 1.4.1-Win.3 setup file also updated the test machine in place, with its devices attached, and kept its settings and calibration results |
| Motherboard fan-header sync | Not available yet |
| LCD template catalog downloads | Not available yet |
| Using a screen as an extra monitor (Desktop mode) | Not available on Windows |

A fuller list, including known gaps, is in
[docs/windows-port-status.md](docs/windows-port-status.md).

## Requirements

- **Windows 10 or 11, 64-bit.** The app window uses the WebView2 runtime,
  which Windows 11 includes. The setup program warns when it is missing.
- **L-Connect stopped.** Only one program can control the devices. The daemon
  refuses to start while the `LConnectService` or `LConnectServiceWatcher`
  service is running. Stop them and set them to Manual or Disabled in the
  Windows Services console.
- **FFmpeg**, for video and GIF playback on LCDs. The setup program includes
  it. A build from source needs the FFmpeg shared libraries on `PATH`.
- **[PawnIO](https://pawnio.eu)** if you want CPU or motherboard
  temperatures. It is a signed kernel driver that this project does not
  bundle. Without it, fan curves can still follow an NVIDIA graphics card or
  a drive, but fan calibration does not start.

No driver change is needed for the devices themselves. Windows already binds
them to WinUSB or its HID driver.

## Installing

Download the setup file, `LianLiDM-Setup-<version>.exe`, from the
[Releases page](https://github.com/dieseld23/lian-li-DMWindows/releases) and
run it. It needs administrator rights.

- **It is not code signed.** Windows SmartScreen shows "Windows protected your
  PC". Choose **More info**, then **Run anyway**. Each release lists the
  file's SHA-256, which you can compare with
  `Get-FileHash` followed by the file's name in PowerShell.
- **What it installs.** The daemon, the app and FFmpeg go to
  `C:\Program Files\Lian Li DM`. The daemon is registered as the
  `LianLIDMDaemon` service, which starts with Windows. The app gets a Start
  menu entry and, if you tick it, a desktop shortcut.
- **L-Connect.** If L-Connect is installed, the setup program offers to set
  its services to start manually, so they do not block the daemon at boot.
  If L-Connect is running during the install, the daemon takes over the
  devices once you close L-Connect or restart Windows.
- **CPU temperature.** If PawnIO is not installed, the last page offers to
  open its download page.
- **Updating and removing.** Run a newer setup program to update in place.
  Remove it from Windows' installed apps; it asks whether to keep your
  settings.

Version numbers follow the original app, with `-Win` added: 1.4.1-Win is this
port built on version 1.4.1 of the original. A later release of the port on
the same original version adds a number, as in 1.4.1-Win.2, and the number
starts over when the original app's version changes. The first release was
numbered 0.1.0-alpha, before this scheme.

## Building

To build from source instead of using the release:

1. Install [Rust](https://rustup.rs), the Visual Studio 2022 C++ Build Tools,
   CMake, NASM, LLVM, Node.js and the FFmpeg shared build.
2. Set `LIBCLANG_PATH` to LLVM's `bin` folder and `FFMPEG_DIR` to the FFmpeg
   shared build's root folder.
3. Clone with submodules and build:

```powershell
git clone --recurse-submodules https://github.com/dieseld23/lian-li-DMWindows
cd lian-li-DMWindows
cargo build --release -p lianli-daemon -p lianli-gui
```

The build produces `target\release\lianli-daemon.exe` and
`target\release\lianli-gui.exe`. Building the app also builds its frontend
with npm.

## Running

**For a quick try**, with L-Connect stopped, start the daemon in a terminal and
then open the app:

```powershell
.\target\release\lianli-daemon.exe
.\target\release\lianli-gui.exe
```

Started this way the daemon keeps its settings in `%APPDATA%\lianli` and
cannot read the CPU temperature. Press Ctrl+C in its terminal to stop it. The
fans hold their last speed at first and fall back to their own default within
some minutes.

**To build a setup program**, install [Inno Setup 6](https://jrsoftware.org/isinfo.php)
and run:

```powershell
.\packaging\windows\build-installer.ps1 -FfmpegBin "C:\path\to\ffmpeg\bin"
```

It writes `target\installer\LianLiDM-Setup-<version>.exe`. The setup program
does everything the install script below does, can set L-Connect to start
manually, updates an existing installation in place, and adds an entry to
Windows' installed apps that removes the service and files again. It is not
code signed, so Windows SmartScreen warns before running it.

**To install from a console instead**, run the install script from an elevated
PowerShell:

```powershell
.\packaging\windows\install-service.ps1 -Source .\target\release -FfmpegBin "C:\path\to\ffmpeg\bin" -VendorServicesManual
```

The script:

- copies the daemon, the app and the FFmpeg files to
  `C:\Program Files\Lian Li DM`, where only administrators can replace them;
- registers the `LianLIDMDaemon` service to run as SYSTEM, start with Windows
  and restart after a failure;
- with `-VendorServicesManual`, sets the L-Connect services to manual start so
  they do not block the daemon at boot;
- adds a Start menu entry for the app.

Add `-ImportSettings "$env:APPDATA\lianli"` to carry over settings saved by a
console daemon. Run the script again to update an installation, and use
`packaging\windows\uninstall-service.ps1` to remove it.

The service keeps its settings and logs in `%ProgramData%\lianli`, which only
administrators can open. It can read the CPU temperature.

**The app window** is optional; the daemon keeps applying your saved settings
without it. Closing or minimizing the window hides it in the notification area,
and clicking the tray icon brings it back. To exit, choose **Quit** in the tray
icon's menu, or turn off **Keep running in the tray when closed** under
Settings so that closing the window exits the app. Also there, **Run at startup**
opens the app when you sign in, and **Start minimized** opens it hidden in the
notification area.

## Cooling modes and fan calibration

> **Experimental.** This feature was added by this port. The calibration and
> the modes it suggests may still change, and some parts have not yet run on real
> hardware. Check your temperatures after choosing a mode.

Instead of drawing fan curves by hand, you can let the app calibrate your fans.
The **Cooling modes** card on the **Fans** page measures how well each fan group
cools and how loud it is. The calibration has several parts that run separately.
The times are for a PC with three fan groups and a pump:

| Part | What it does | About how long |
|---|---|---|
| Quick | All groups together at a few speeds, a short listen, and the CPU at full load. Gives a first set of modes, or a check-up after a full calibration | A little over 10 minutes |
| Fans and CPU | Finds each group's slowest reliable speed, then loads the CPU at several levels. At full load each group in turn runs fast while the others are slow, which shows what it cools | About 2½ hours |
| Pump | Runs a pump this app controls at full, middle and minimum speed under full load, at full and minimum speed under medium load, and at idle | 40 minutes to an hour |
| Sound | Listens through a microphone while every fan, each group and the pump run through their speeds, and finds whines and resonances. Windows only | About 25 minutes, or about an hour as Enhanced |
| Modes | Runs each mode on offer at full and at medium CPU load and shows the temperature, the CPU power it gave up and, with a microphone, its loudness beside what the app had predicted | About 50 minutes with three modes |
| Game | Measures fan speeds while a game or benchmark that you start is running. Needs you at the PC, and an NVIDIA card | The card shows an estimate before you start |

The best order is Sound, Fans and CPU, Pump and then Modes. From the results of
Fans and CPU, or of Quick, the app offers **Quiet**, **Balanced**,
**Performance** and **Full** modes, with the loudness and temperatures it
expects from each. The other parts improve or check them.

**New in 1.4.1-Win.3.** The Modes part, running each group fast by itself at
full load, and bringing back deleted results. Earlier versions also call each
part a test.

**New in 1.4.1-Win.4.** Findings say when another program was probably busy
during a calibration, and the export for an AI shows the fan speeds the pump
was really measured at. If you exported with an earlier version after a Pump
calibration, export again before you ask an AI. The app also remembers the
temperature at which the CPU holds itself, so a calibration in a cold room no
longer sends every mode to full fan speed there, and it works the modes out
again when its results file cannot be read.

**New in 1.4.1-Win.5.** Where a microphone heard nothing from a fan group up to
some speed, no mode runs that group more than 5 points slower than that, because
slower fans would cool less and be no quieter. You can also set a group's slowest
speed yourself, under **Describe your PC**. Both take effect when you choose a
mode again after the update.

- **A mode is ordinary fan curves.** Choosing one writes curves named after
  the mode and the group, such as `Quiet: Rear Fans`, which you can inspect and
  edit. A curve you made yourself is never replaced. The fans change speed
  during a calibration, but your saved settings change only when you choose a mode.
- **Calibration can run while you are away.** Plan every part except Game for a set
  time or for as soon as nobody is using the PC. The app has to stay open; in
  the tray is enough. Windows only for now.
- **Findings** list what the calibration showed, such as a fan that turns much
  slower than its neighbors or a speed above which more noise buys almost no
  cooling. They also say when another program was probably busy during a
  calibration, which shifts the figures, so quit programs that work in the
  background first. A part's results can be deleted, and brought back until that part
  is run again or the fans change. Deleted sound recordings do not come back.
- **The Sound part draws what each part sounds like** across its speeds. Its
  Enhanced form holds steady speeds for a sharper picture and keeps its
  recordings on your PC. No audio is sent anywhere.
- **An AI can suggest better modes.** This is optional. The app exports the
  measurements to a folder, you give it to an AI yourself, and the app checks
  the answer against its own safety rules before offering it. A **Gaming**
  mode comes only from such an answer.
- **The calibration watches the temperatures.** A step ends early and fans go to full
  speed if the CPU reaches 90 °C, the graphics card 83 °C or the liquid 48 °C.
  The whole calibration stops at 94, 86 or 52 °C, or if the app closes or a fan group
  disappears.

The calibration loads the CPU with the fans slowed, so it will not start unless the
daemon can read the CPU temperature. On Windows that means the daemon running
as the service, with PawnIO installed.

The full guide is [docs/cooling-modes.md](docs/cooling-modes.md).

### Help wanted: try it with and without AI

So far this has run on one PC. It needs people with other fans, coolers and
cases to try what it can do, both ways:

- **Without AI.** Run Quick, or Fans and CPU, then choose one of the modes the
  app works out by itself.
- **With AI.** Export the measurements, give them to an AI of your choice,
  import its answer, and compare its modes with the app's own.

Then [open an issue](https://github.com/dieseld23/lian-li-DMWindows/issues) and
say which fans, cooler and CPU you have, how quiet and how warm each mode was,
which AI you used, if any, and what went wrong. The exported folder leaves out
device addresses, serial numbers and drive models, but it contains what you
typed into the description of your PC, so read that before you attach it.

## Cooling safety

Fans and pumps on a software curve need a working temperature reading. If readings
stop for five seconds, the daemon runs those fans and pumps at 100% until readings
return, then resumes the curve. Fans set to a fixed speed and hardware-managed
modes are not affected. If a curve from a cooling mode also watches something
extra, such as a drive, losing only that extra reading does not send the fans
to full speed.

This rule comes from the original project. On Windows it was tried once on a
wireless fan group, with a curve pointed at a sensor that does not exist: the
group was at full speed after about eight seconds. A sensor that fails while in
use, and the same rule on a pump, have not been tried, so check your
temperatures after setting up curves.

## Security

Reading the CPU temperature requires administrator rights, so the Windows
service runs as SYSTEM while any signed-in user can send it settings. The
Linux app avoids this by running its system daemon as an unprivileged account.
The port adds two safeguards:

- Shell-command sensors are refused whenever the daemon has administrator
  rights, so a user cannot run a command as SYSTEM through it.
- The service's settings folder is restricted to administrators.

One risk remains: media files you choose for an LCD are decoded by the daemon
and by FFmpeg with the daemon's rights. Only use media you trust.

## Differences from the Linux app

- The daemon and app talk over a named pipe, `\\.\pipe\lianli-daemon`,
  instead of a Unix socket.
- There is one daemon mode per machine. The Linux user and system service
  switching, Distrobox setup and media-copy panels are hidden.
- CPU temperature comes from the PawnIO driver instead of the Linux hardware
  monitoring files. It appears under the same name, so a configuration can
  move between Linux and Windows.
- Desktop mode, hardware video encoding through VAAPI and the LCD template
  catalog are not available. In place of the online catalog, the app carries
  15 built-in LCD templates.
- Cooling modes and fan calibration are added by this port.
- The Windows entries of the installation check are in English only for now.

The Linux build is meant to keep working from the same source, with Windows
code kept separate. The upstream checks (format, Clippy, build and tests) pass
on Ubuntu 24.04, but the port has not been run against hardware on Linux.

## Help and diagnostics

This port is not supported by the original project. Please do not report
Windows problems to
[sgtaziz/lian-li-linux](https://github.com/sgtaziz/lian-li-linux/issues);
open an issue on this repository instead, and include the daemon's log.

## Architecture

The Rust daemon owns hardware, cooling and media playback. The Tauri/Vue app
communicates with it over a named pipe. The device protocol code is shared
with the Linux app, with small changes for Windows and for fan calibration.

## Credits

This is a port of [Lian Li Linux](https://github.com/sgtaziz/lian-li-linux) by
sgtaziz and its contributors, who reverse engineered the device protocols and
built the daemon and interface. The original project's AI disclosure applies:
generative AI helped analyze USB captures and vendor software, and helped
build the frontend. The Windows port was also written with AI assistance and
checked on real hardware as described above.

CPU and motherboard temperature reading uses the [PawnIO](https://pawnio.eu)
driver and its `AMDFamily17`, `IntelMSR` and `LpcIO` modules by namazso
(LGPL-2.1-or-later, license in `crates/lianli-shared/vendor/pawnio`).

The setup program also installs an unmodified [FFmpeg](https://ffmpeg.org)
build that includes GPL components, licensed under the GNU General Public
License, version 3 or later. Its license and a note naming the exact build
and its source are installed in the `licenses` folder.

## License

MIT, the same as the original. See [LICENSE](LICENSE).

This project is not affiliated with Lian Li Industrial Co., Ltd., or with the
original Lian Li Linux project. Protocol information was obtained by the
original project through reverse engineering for interoperability purposes.
