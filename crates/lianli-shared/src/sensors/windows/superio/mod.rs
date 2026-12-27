//! Motherboard sensor chips (Super I/O), read through PawnIO's `LpcIO` module.
//!
//! Register numbers, access sequences and source names follow the Linux hwmon
//! drivers `nct6683`, `nct6775` and `it87`, cross-checked against
//! LibreHardwareMonitor. No code is taken from either.

pub(crate) mod boards;
#[cfg(test)]
pub(crate) mod fake;
mod it87;
pub(crate) mod live;
pub(crate) mod monitor;
pub(crate) mod nct668x;
mod nct67xx;

use std::io;

const CHIP_ID: u8 = 0x20;
const DEVICE_SELECT: u8 = 0x07;
const DEVICE_ACTIVE: u8 = 0x30;
const BASE_ADDRESS: u8 = 0x60;
const NUVOTON_MONITOR: u8 = 0x0B;
const NUVOTON_IO_LOCK: u8 = 0x28;
const NUVOTON_IO_LOCKED: u8 = 0x10;
const ITE_MONITOR: u8 = 0x04;
const NUVOTON_KEY: [u8; 2] = [0x87, 0x87];
const NUVOTON_LEAVE: u8 = 0xAA;
const ITE_KEY: [u8; 4] = [0x87, 0x01, 0x55, 0x55];
const ITE_LEAVE: u8 = 0x02;
const SLOTS: [u8; 2] = [0, 1];

/// The seven functions of PawnIO's `LpcIO` module.
pub(crate) trait Ports {
    fn select_slot(&mut self, slot: u8) -> io::Result<()>;
    fn find_bars(&mut self) -> io::Result<()>;
    fn inb(&mut self, port: u16) -> io::Result<u8>;
    fn outb(&mut self, port: u16, value: u8) -> io::Result<()>;
    fn sio_inb(&mut self, register: u8) -> io::Result<u8>;
    fn sio_inw(&mut self, register: u8) -> io::Result<u16>;
    fn sio_outb(&mut self, register: u8, value: u8) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Nct668x,
    Nct67xx,
    Ite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chip {
    pub family: Family,
    /// The name the Linux driver gives this chip's hwmon device.
    pub hwmon_name: &'static str,
    pub id: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Found {
    pub chip: Chip,
    pub slot: u8,
    pub base: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detection {
    NoChip,
    /// A chip answered that no reader covers.
    Unknown {
        id: u16,
    },
    /// A reader covers the chip but may not run on this machine.
    Disabled(Chip),
    /// The firmware has the chip's monitor device switched off.
    Inactive(Chip),
    Ready(Found),
}

const NCT668X: [(u16, &str); 3] = [
    (0xC730, "nct6683"),
    (0xD440, "nct6686"),
    (0xD590, "nct6687"),
];
const NCT67XX: [(u16, &str); 9] = [
    (0xC560, "nct6779"),
    (0xC800, "nct6791"),
    (0xC910, "nct6792"),
    (0xD120, "nct6793"),
    (0xD350, "nct6795"),
    (0xD420, "nct6796"),
    (0xD450, "nct6797"),
    (0xD428, "nct6798"),
    (0xD800, "nct6799"),
];
const ITE: [(u16, &str); 11] = [
    (0x8613, "it8613"),
    (0x8620, "it8620"),
    (0x8622, "it8622"),
    (0x8625, "it8625"),
    (0x8628, "it8628"),
    (0x8655, "it8655"),
    (0x8665, "it8665"),
    (0x8686, "it8686"),
    (0x8688, "it8688"),
    (0x8689, "it8689"),
    (0x8696, "it8696"),
];

/// `id` is configuration register 0x20 in the high byte and 0x21 in the low.
pub(crate) fn identify(id: u16) -> Option<Chip> {
    let lookup = |table: &[(u16, &'static str)], masked: u16, family| {
        table
            .iter()
            .find(|(known, _)| *known == masked)
            .map(|(_, hwmon_name)| Chip {
                family,
                hwmon_name,
                id,
            })
    };
    lookup(&NCT668X, id & 0xFFF0, Family::Nct668x)
        .or_else(|| lookup(&NCT67XX, id & 0xFFF8, Family::Nct67xx))
        .or_else(|| lookup(&ITE, id, Family::Ite))
}

/// Whether `name` is the Linux hwmon name of a chip some reader covers.
pub(crate) fn known_name(name: &str) -> bool {
    NCT668X
        .iter()
        .chain(&NCT67XX)
        .chain(&ITE)
        .any(|(_, known)| *known == name)
}

pub(crate) fn register_port(slot: u8) -> u16 {
    if slot == 0 {
        0x2E
    } else {
        0x4E
    }
}

fn answered(id: u16) -> bool {
    id != 0xFFFF && id != 0x0000
}

fn is_ite(id: u16) -> bool {
    matches!(id >> 8, 0x86 | 0x87)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entered {
    /// The firmware left the chip in configuration mode, and it must stay there.
    ByFirmware,
    Nuvoton,
    Ite,
}

fn leave(ports: &mut dyn Ports, slot: u8, entered: Entered) -> io::Result<()> {
    match entered {
        Entered::ByFirmware => Ok(()),
        Entered::Nuvoton => ports.outb(register_port(slot), NUVOTON_LEAVE),
        Entered::Ite => ports.sio_outb(ITE_LEAVE, ITE_LEAVE),
    }
}

/// Reads the chip ID of the selected slot, entering configuration mode only
/// when the chip is not already in it.
fn enter(
    ports: &mut dyn Ports,
    slot: u8,
    first_id: Option<u16>,
) -> io::Result<Option<(u16, Entered)>> {
    let id = ports.sio_inw(CHIP_ID)?;
    if answered(id) {
        return Ok(Some((id, Entered::ByFirmware)));
    }
    // A second ITE chip misbehaves when its mode is changed, so it gets no key.
    if slot != 0 && first_id.is_some_and(is_ite) {
        return Ok(None);
    }
    if let Some(id) = unlock(ports, slot, &NUVOTON_KEY, Entered::Nuvoton)? {
        return Ok(Some((id, Entered::Nuvoton)));
    }
    if slot != 0 {
        return Ok(None);
    }
    Ok(unlock(ports, slot, &ITE_KEY, Entered::Ite)?.map(|id| (id, Entered::Ite)))
}

/// Sends one family's key and reads the ID. Whatever happens after the first
/// key byte, the matching leave sequence follows unless a chip answered, so
/// a failed read cannot strand a chip in configuration mode.
fn unlock(ports: &mut dyn Ports, slot: u8, key: &[u8], family: Entered) -> io::Result<Option<u16>> {
    let port = register_port(slot);
    let attempt = (|| {
        for byte in key {
            ports.outb(port, *byte)?;
        }
        ports.sio_inw(CHIP_ID)
    })();
    match attempt {
        Ok(id) if answered(id) => Ok(Some(id)),
        Ok(_) => leave(ports, slot, family).map(|()| None),
        Err(error) => {
            let _ = leave(ports, slot, family);
            Err(error)
        }
    }
}

enum Monitor {
    Inactive,
    NoBase,
    Base(u16),
}

fn locate(ports: &mut dyn Ports, chip: &Chip) -> io::Result<Monitor> {
    ports.find_bars()?;
    let nuvoton = chip.family != Family::Ite;
    ports.sio_outb(
        DEVICE_SELECT,
        if nuvoton {
            NUVOTON_MONITOR
        } else {
            ITE_MONITOR
        },
    )?;
    if chip.family == Family::Nct67xx && chip.hwmon_name != "nct6779" {
        let lock = ports.sio_inb(NUVOTON_IO_LOCK)?;
        if lock & NUVOTON_IO_LOCKED != 0 {
            ports.sio_outb(NUVOTON_IO_LOCK, lock & !NUVOTON_IO_LOCKED)?;
        }
    }
    if chip.family != Family::Nct668x && ports.sio_inb(DEVICE_ACTIVE)? & 0x01 == 0 {
        return Ok(Monitor::Inactive);
    }
    let base = ports.sio_inw(BASE_ADDRESS)?;
    // Two different answers mean something else was using the chip, which is
    // worth another attempt rather than a verdict.
    if ports.sio_inw(BASE_ADDRESS)? != base {
        return Err(io::Error::other(
            "The sensor chip's base address read differently twice",
        ));
    }
    let base = if nuvoton {
        let aligned = if base & 0x07 == 0x05 {
            base & 0xFFF8
        } else {
            base
        };
        (aligned >= 0x100 && aligned & 0xF007 == 0).then_some(aligned)
    } else {
        Some(base & !7).filter(|base| *base != 0)
    };
    Ok(base.map_or(Monitor::NoBase, Monitor::Base))
}

/// Looks for a sensor chip on both configuration ports. `allowed` decides
/// whether a recognised chip may be accessed beyond its ID.
pub(crate) fn detect(
    ports: &mut dyn Ports,
    allowed: &dyn Fn(&Chip) -> bool,
) -> io::Result<Detection> {
    let mut first_id = None;
    let mut unknown = None;
    for slot in SLOTS {
        ports.select_slot(slot)?;
        let Some((id, entered)) = enter(ports, slot, first_id)? else {
            continue;
        };
        // A second chip behind an ITE first port is never touched past its ID,
        // whatever it turns out to be.
        let beside_ite = slot != 0 && first_id.is_some_and(is_ite);
        first_id.get_or_insert(id);
        let Some(chip) = identify(id).filter(|_| !beside_ite) else {
            unknown.get_or_insert(id);
            leave(ports, slot, entered)?;
            continue;
        };
        if !allowed(&chip) {
            leave(ports, slot, entered)?;
            return Ok(Detection::Disabled(chip));
        }
        let monitor = locate(ports, &chip);
        leave(ports, slot, entered)?;
        match monitor? {
            Monitor::Inactive => return Ok(Detection::Inactive(chip)),
            Monitor::NoBase => {}
            Monitor::Base(base) => return Ok(Detection::Ready(Found { chip, slot, base })),
        }
    }
    Ok(unknown.map_or(Detection::NoChip, |id| Detection::Unknown { id }))
}

/// One temperature input of the detected chip.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Input {
    /// The `tempN` number the Linux driver gives this input.
    pub number: u8,
    pub label: String,
    pub register: u16,
}

const AGREEMENT_DEGREES: f32 = 1.0;

pub(crate) fn inputs(ports: &mut dyn Ports, found: &Found) -> io::Result<Vec<Input>> {
    match found.chip.family {
        Family::Nct668x => nct668x::inputs(ports, found),
        Family::Nct67xx => Ok(nct67xx::inputs(found)),
        Family::Ite => it87::inputs(ports, found),
    }
}

pub(crate) fn read_once(ports: &mut dyn Ports, found: &Found, input: &Input) -> io::Result<f32> {
    match found.chip.family {
        Family::Nct668x => nct668x::read_once(ports, found, input),
        Family::Nct67xx => nct67xx::read_once(ports, found, input),
        Family::Ite => it87::read_once(ports, found, input),
    }
}

/// An input that is not wired reads zero, a negative value or full scale.
pub(crate) fn plausible(celsius: f32) -> bool {
    (1.0..=125.0).contains(&celsius)
}

/// Reads every input twice. A value another program's access landed in the
/// middle of differs between the two reads and is dropped for this pass.
pub(crate) fn pass(
    ports: &mut dyn Ports,
    found: &Found,
    inputs: &[Input],
) -> io::Result<Vec<Option<f32>>> {
    let mut first = Vec::with_capacity(inputs.len());
    for input in inputs {
        first.push(read_once(ports, found, input)?);
    }
    let mut values = Vec::with_capacity(inputs.len());
    for (input, first) in inputs.iter().zip(first) {
        let second = read_once(ports, found, input)?;
        let agrees = (second - first).abs() <= AGREEMENT_DEGREES;
        values.push((agrees && plausible(second)).then_some(second));
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::fake::{Access, FakeChip, Key};
    use super::*;

    fn all(_: &Chip) -> bool {
        true
    }

    fn none(_: &Chip) -> bool {
        false
    }

    #[test]
    fn a_pass_returns_every_plausible_input() {
        let (mut chip, found) = nct668x::tests::msi_board();
        let inputs = inputs(&mut chip, &found).unwrap();
        assert_eq!(
            pass(&mut chip, &found, &inputs).unwrap(),
            vec![Some(45.5), Some(33.0), Some(51.0), Some(48.5), Some(40.0)]
        );
    }

    #[test]
    fn disagreeing_reads_drop_the_input() {
        let (mut chip, found) = nct668x::tests::msi_board();
        let inputs = inputs(&mut chip, &found).unwrap();
        chip.change_after(0x102, 1, 90);
        let values = pass(&mut chip, &found, &inputs).unwrap();
        assert_eq!(values[1], None);
        assert_eq!(values[2], Some(51.0));
    }

    #[test]
    fn implausible_values_have_no_reading() {
        let (mut chip, found) = nct668x::tests::msi_board();
        let chip_inputs = inputs(&mut chip, &found).unwrap();
        let mut chip = chip
            .runtime(0x100, 0)
            .runtime(0x102, 127)
            .runtime(0x104, 0xFB);
        assert_eq!(
            pass(&mut chip, &found, &chip_inputs).unwrap()[..3],
            [None, None, None]
        );
    }

    #[test]
    fn identifies_each_family_and_ignores_the_rest() {
        assert_eq!(identify(0xD592).unwrap().hwmon_name, "nct6687");
        assert_eq!(identify(0xD42B).unwrap().hwmon_name, "nct6798");
        assert_eq!(identify(0xD423).unwrap().hwmon_name, "nct6796");
        assert_eq!(identify(0xD802).unwrap().hwmon_name, "nct6799");
        assert_eq!(identify(0x8688).unwrap().family, Family::Ite);
        for id in [0xB470, 0xC330, 0x8733, 0x8695, 0x8790, 0x1234] {
            assert!(identify(id).is_none(), "{id:#x}");
        }
    }

    #[test]
    fn finds_a_nuvoton_ec_chip_and_restores_the_mode() {
        let mut chip = FakeChip::new()
            .at(0, 0xD592)
            .key(Key::Nuvoton)
            .config(0x0B, 0x60, 0x0A)
            .config(0x0B, 0x61, 0x25);
        let found = detect(&mut chip, &all).unwrap();
        assert_eq!(
            found,
            Detection::Ready(Found {
                chip: identify(0xD592).unwrap(),
                slot: 0,
                base: 0x0A20
            })
        );
        assert!(!chip.in_configuration_mode(0));
        let enters = chip.log.iter().filter(|a| **a == Access::Out(0x2E, 0x87));
        assert_eq!(enters.count(), 2);
    }

    #[test]
    fn a_chip_left_in_configuration_mode_gets_no_enter_and_no_leave() {
        let mut chip = FakeChip::new()
            .at(0, 0x8689)
            .key(Key::Ite)
            .entered(0)
            .config(0x04, 0x30, 0x01)
            .config(0x04, 0x60, 0x0A)
            .config(0x04, 0x61, 0x40);
        assert!(matches!(
            detect(&mut chip, &all).unwrap(),
            Detection::Ready(Found { base: 0x0A40, .. })
        ));
        assert!(chip
            .log
            .iter()
            .all(|a| !matches!(a, Access::Out(0x2E, _) | Access::SioOut(0x02, _))));
        assert!(chip.in_configuration_mode(0));
    }

    #[test]
    fn ite_first_port_leaves_second_port_alone() {
        // 0x8728 is an ITE chip with no reader, so detection moves on to the second port.
        for second_left_entered in [true, false] {
            let mut chip = FakeChip::new()
                .at(0, 0x8728)
                .key(Key::Ite)
                .at(1, 0x8733)
                .key(Key::Ite);
            if second_left_entered {
                chip = chip.entered(1);
            }
            assert_eq!(
                detect(&mut chip, &all).unwrap(),
                Detection::Unknown { id: 0x8728 }
            );
            let after_select = chip
                .log
                .iter()
                .position(|a| *a == Access::Select(1))
                .unwrap();
            assert_eq!(
                chip.log[after_select + 1..],
                [Access::SioIn(0x20), Access::SioIn(0x21)]
            );
        }
    }

    #[test]
    fn a_second_chip_with_a_reader_is_still_left_alone_beside_an_ite_chip() {
        let mut chip = FakeChip::new()
            .at(0, 0x8728)
            .key(Key::Ite)
            .at(1, 0x8689)
            .key(Key::Ite)
            .entered(1);
        assert_eq!(
            detect(&mut chip, &all).unwrap(),
            Detection::Unknown { id: 0x8728 }
        );
        let after_select = chip
            .log
            .iter()
            .position(|a| *a == Access::Select(1))
            .unwrap();
        assert_eq!(
            chip.log[after_select + 1..],
            [Access::SioIn(0x20), Access::SioIn(0x21)]
        );
    }

    #[test]
    fn a_failed_read_after_the_key_still_leaves_configuration_mode() {
        let mut chip = FakeChip::new().at(0, 0xD592).key(Key::Nuvoton);
        // Select, the two ID bytes read before entering, then the two key bytes.
        chip.fail_at = Some(5);
        assert!(detect(&mut chip, &all).is_err());
        assert!(!chip.in_configuration_mode(0));
        assert_eq!(chip.log.last(), Some(&Access::Out(0x2E, 0xAA)));
    }

    #[test]
    fn an_unstable_base_address_is_an_error_and_the_chip_is_left() {
        let mut chip = FakeChip::new()
            .at(0, 0xD592)
            .key(Key::Nuvoton)
            .config(0x0B, 0x60, 0x0A)
            .config(0x0B, 0x61, 0x20)
            .config_then(0x0B, 0x61, 0x28);
        assert!(detect(&mut chip, &all).is_err());
        assert!(!chip.in_configuration_mode(0));
    }

    #[test]
    fn unconfirmed_reader_stops_after_the_id() {
        let mut chip = FakeChip::new().at(0, 0xD42B).key(Key::Nuvoton);
        assert_eq!(
            detect(&mut chip, &none).unwrap(),
            Detection::Disabled(identify(0xD42B).unwrap())
        );
        assert!(!chip.log.contains(&Access::FindBars));
        assert!(chip.log.iter().all(|a| !matches!(a, Access::SioOut(..))));
        assert!(!chip.in_configuration_mode(0));
    }

    #[test]
    fn the_lock_bit_is_cleared_only_when_set_and_only_from_nct6791_on() {
        let build = |id: u16, lock: u8| {
            FakeChip::new()
                .at(0, id)
                .key(Key::Nuvoton)
                .config(0x0B, 0x28, lock)
                .config(0x0B, 0x30, 0x01)
                .config(0x0B, 0x60, 0x02)
                .config(0x0B, 0x61, 0x90)
        };
        let writes_lock = |chip: &FakeChip| {
            chip.log
                .iter()
                .any(|a| matches!(a, Access::SioOut(0x28, _)))
        };
        let mut locked = build(0xD42B, 0x10);
        detect(&mut locked, &all).unwrap();
        assert!(locked.log.contains(&Access::SioOut(0x28, 0x00)));
        let mut open = build(0xD42B, 0x00);
        detect(&mut open, &all).unwrap();
        assert!(!writes_lock(&open));
        let mut old = build(0xC562, 0x10);
        detect(&mut old, &all).unwrap();
        assert!(!writes_lock(&old));
    }

    #[test]
    fn an_inactive_monitor_device_is_not_switched_on() {
        let mut chip = FakeChip::new()
            .at(0, 0xD42B)
            .key(Key::Nuvoton)
            .config(0x0B, 0x30, 0x00);
        assert!(matches!(
            detect(&mut chip, &all).unwrap(),
            Detection::Inactive(_)
        ));
        assert!(chip
            .log
            .iter()
            .all(|a| !matches!(a, Access::SioOut(0x30, _))));
        assert!(!chip.in_configuration_mode(0));
    }

    #[test]
    fn base_address_rules() {
        let base = |high: u8, low: u8| {
            let mut chip = FakeChip::new()
                .at(0, 0xD592)
                .key(Key::Nuvoton)
                .config(0x0B, 0x60, high)
                .config(0x0B, 0x61, low);
            let detection = detect(&mut chip, &all).unwrap();
            assert!(!chip.in_configuration_mode(0));
            detection
        };
        assert!(matches!(
            base(0x0A, 0x25),
            Detection::Ready(Found { base: 0x0A20, .. })
        ));
        assert_eq!(base(0x00, 0x80), Detection::NoChip);
        assert_eq!(base(0x1A, 0x20), Detection::NoChip);
        assert_eq!(base(0x0A, 0x23), Detection::NoChip);
    }

    #[test]
    fn an_unknown_chip_is_reported_and_left() {
        let mut chip = FakeChip::new().at(0, 0xB473).key(Key::Nuvoton);
        assert_eq!(
            detect(&mut chip, &all).unwrap(),
            Detection::Unknown { id: 0xB473 }
        );
        assert!(!chip.log.contains(&Access::FindBars));
        assert!(!chip.in_configuration_mode(0));
    }
}
