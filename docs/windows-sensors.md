# Temperature sensors on Windows

Linux gives the daemon every hardware sensor through the kernel. Windows
has no equivalent, so the Windows daemon reads the hardware itself. This
page says what it reads, what it needs, and what to do when your board is
not recognised.

## What is read

| Sensor | How | Needs |
|---|---|---|
| CPU temperature, AMD Zen | PawnIO `AMDFamily17` module | PawnIO, daemon as service or administrator |
| CPU per-die temperatures, AMD Zen | same module | same |
| CPU package temperature, Intel | PawnIO `IntelMSR` module, read function only | same |
| Motherboard temperatures | The board's sensor chip, through PawnIO `LpcIO` | same |
| Drive temperatures | Windows' storage interface | nothing extra |
| Graphics card | `nvidia-smi` | NVIDIA driver |

The new sensors appear in the sensor list and can drive a fan curve or an
LCD widget like any other.

Drive temperatures and read and write rates are listed with the disk number
Disk Management shows, the drive letters on that disk and the drive's model,
so that several drives of one model can be told apart.

They cost nothing while unused. A small sampling thread runs only while
something has asked for one of these sensors in the last 20 seconds, and
reads the motherboard at most once a second and each drive at most once
every two seconds. Whoever reads a sensor gets the last sample with the
time it was taken, so a slow drive or a busy chip never holds up fan
control.

## Motherboard sensor chips

Three chip families are covered:

| Family | Typical boards | Shown as |
|---|---|---|
| Nuvoton NCT6683D, NCT6686D, NCT6687D | Recent MSI | The chip's own source names, such as "Thermistor 0" or "PECI 0.0" |
| Nuvoton NCT6779D to NCT6799D | Most ASUS and ASRock, older MSI | `SYSTIN`, `CPUTIN`, `AUXTIN0` to `AUXTIN4` |
| ITE IT86xx | Most Gigabyte | "Temperature 1" to "Temperature 6" |

An input that is not wired to anything is hidden. On a board the daemon
knows, the inputs carry proper names instead. Known so far:

- MSI MAG X870E TOMAHAWK WIFI (MS-7E59): CPU, System, MOS (the CPU's
  voltage regulators), Chipset A, Chipset B. A sixth input that never
  moves is shown under the chip's own name, "Thermistor 15".

### Unconfirmed hardware

Only the board above has been checked on real hardware (2026-12-26: its
readings matched HWiNFO64's value for value through a load run). Its
sensors are read by default. Everything else was written from the
published register documentation, and a wrong access to a sensor chip is
not harmless. So for any other chip or board:

- By default the daemon identifies the chip and logs what it found, and
  reads nothing further.
- **Settings > Read motherboard sensors on unconfirmed hardware** turns
  reading on. Those sensors are listed under "Motherboard (unconfirmed)".

If you turn it on and the readings look right, please report it so the
board can be marked confirmed.

### Reporting a board

The daemon log has two lines at start, for example:

```text
Motherboard sensor chip nct6687 (0xd592) on port 0x2e, base 0x0a20, confirmed: true
Motherboard sensor inputs: [Some(45.5), Some(33.0), Some(51.0), Some(48.5), Some(40.0)]
```

Send those with the board's exact model and what each input corresponds
to in the BIOS or the vendor's tool. The diagnostic export in the app
contains the log.

If the chip cannot be found at start, for example because another program
holds the bus, the daemon tries again after 2, 5, 15 and then 60 seconds,
and gives up after ten failures until it restarts. A chip that stops
answering for 30 seconds is looked for again.

### Limits

- **Second chip on some Gigabyte boards.** These boards carry a second ITE
  chip that misbehaves when its mode is changed, so the daemon reads only
  the main one. A few extra inputs are missing.
- **NCT6775 and NCT6776** are not read. They use different registers.
- **Five ITE chips** (IT8625E, IT8655E, IT8665E, IT8688E, IT8696E) show
  only their first three inputs.
- **Hard disks** are skipped, because asking one for its temperature can
  spin it up. SATA solid-state drives are listed only when Windows reports
  a temperature for them, and a SATA drive that does not say whether it
  spins is treated as a hard disk.
- **Drives behind a RAID or VMD controller or a USB bridge** are usually
  not listed, because Windows reports no temperature for them.
- **Voltages and motherboard fan speeds** are not read.

## Other monitoring programs

HWiNFO, LibreHardwareMonitor and vendor tools such as MSI Center read the
same chip. The daemon takes the same system-wide locks those tools use,
reads every value twice, and drops a value whose two reads disagree. A
reading that cannot be refreshed for three seconds fails, and a fan curve
on it then follows the daemon's usual rule: full speed after five seconds
without a valid temperature.

If readings drop out often while such a tool runs, close the tool or use a
different sensor for fan curves.

## Sources

Register numbers, access sequences and source names follow the Linux
hwmon drivers `nct6683`, `nct6775`, `it87`, `k10temp` and `coretemp`, and
were cross-checked against LibreHardwareMonitor. No code is taken from
either. The driver modules come from
[PawnIO.Modules](https://github.com/namazso/PawnIO.Modules); see
`crates/lianli-shared/vendor/pawnio/README.md`.
