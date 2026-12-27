//! Nuvoton NCT6683D, NCT6686D and NCT6687D: an embedded controller whose
//! monitor slots each carry whatever the board's firmware assigned to them.

use super::{Found, Input, Ports};
use std::io;

const SLOTS: u16 = 32;
const SLOT_SOURCE: u16 = 0x1A0;
const SLOT_VALUE: u16 = 0x100;
const SOURCE_MASK: u8 = 0x7F;
const PAGE_UNLOCK: u8 = 0xFF;

fn read(ports: &mut dyn Ports, found: &Found, register: u16) -> io::Result<u8> {
    ports.outb(found.base + 4, PAGE_UNLOCK)?;
    ports.outb(found.base + 4, (register >> 8) as u8)?;
    ports.outb(found.base + 5, register as u8)?;
    ports.inb(found.base + 6)
}

/// The chip's name for a temperature source. Voltage sources and unassigned
/// or reserved values have none.
pub(super) fn source_label(source: u8) -> Option<String> {
    const TSI: [&str; 8] = ["90h", "92h", "94h", "96h", "98h", "9ah", "9ch", "9dh"];
    let numbered = |name: &str, first: u8| Some(format!("{name} {}", source - first));
    match source {
        0x01 => Some("Local".into()),
        0x02..=0x04 => Some(format!("Diode {} (curr)", source - 0x02)),
        0x05..=0x07 => Some(format!("Diode {} (volt)", source - 0x05)),
        0x08..=0x0A => Some(format!("Thermistor {}", source - 0x08 + 14)),
        0x0B..=0x18 => numbered("Thermistor", 0x0B),
        0x20..=0x23 => Some(format!("PECI {}.0", source - 0x20)),
        0x24..=0x27 => Some(format!("PECI {}.1", source - 0x24)),
        0x28..=0x2B => numbered("PECI DIMM", 0x28),
        0x30 => Some("PCH CPU".into()),
        0x31 => Some("PCH CHIP".into()),
        0x32 => Some("PCH CHIP CPU MAX".into()),
        0x33 => Some("PCH MCH".into()),
        0x34..=0x37 => numbered("PCH DIMM", 0x34),
        0x38..=0x3D => numbered("SMBus", 0x38),
        0x3E..=0x41 => numbered("DIMM", 0x3E),
        0x42..=0x49 => Some(format!("AMD TSI Addr {}", TSI[usize::from(source - 0x42)])),
        0x50..=0x57 => numbered("Virtual", 0x50),
        _ => None,
    }
}

pub(super) fn decode(high: u8, low: u8) -> f32 {
    f32::from(high as i8) + if low & 0x80 != 0 { 0.5 } else { 0.0 }
}

/// Temperature slots in slot order, numbered the way Linux numbers them.
pub(super) fn inputs(ports: &mut dyn Ports, found: &Found) -> io::Result<Vec<Input>> {
    let mut inputs = Vec::new();
    for slot in 0..SLOTS {
        let source = read(ports, found, SLOT_SOURCE + slot)? & SOURCE_MASK;
        if let Some(label) = source_label(source) {
            inputs.push(Input {
                number: inputs.len() as u8 + 1,
                label,
                register: SLOT_VALUE + 2 * slot,
            });
        }
    }
    Ok(inputs)
}

pub(super) fn read_once(ports: &mut dyn Ports, found: &Found, input: &Input) -> io::Result<f32> {
    let high = read(ports, found, input.register)?;
    let low = read(ports, found, input.register + 1)?;
    Ok(decode(high, low))
}

/// The monitor slot an input's value comes from.
pub(crate) fn slot(input: &Input) -> u16 {
    (input.register - SLOT_VALUE) / 2
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::fake::{Access, FakeChip, Key};
    use super::super::identify;
    use super::*;

    #[test]
    fn decodes_signed_half_degrees() {
        assert_eq!(decode(0x2A, 0x00), 42.0);
        assert_eq!(decode(0x2A, 0x80), 42.5);
        assert_eq!(decode(0xFB, 0x00), -5.0);
        assert_eq!(decode(0x2A, 0x7F), 42.0);
    }

    /// Slots 0 to 4 are temperatures, slot 5 a voltage, slot 6 disabled, slot 7 reserved.
    pub(crate) fn msi_board() -> (FakeChip, Found) {
        let mut chip = FakeChip::new().at(0, 0xD592).key(Key::Nuvoton);
        for (slot, source) in [
            (0u16, 0x20u8),
            (1, 0x0B),
            (2, 0x0C),
            (3, 0x31),
            (4, 0x0D),
            (5, 0x66),
            (6, 0x00),
            (7, 0x19),
        ] {
            chip = chip.runtime(0x1A0 + slot, source);
        }
        for (slot, high, low) in [
            (0u16, 45u8, 0x80u8),
            (1, 33, 0),
            (2, 51, 0),
            (3, 48, 0x80),
            (4, 40, 0),
            (5, 120, 0),
        ] {
            chip = chip
                .runtime(0x100 + 2 * slot, high)
                .runtime(0x101 + 2 * slot, low);
        }
        let found = Found {
            chip: identify(0xD592).unwrap(),
            slot: 0,
            base: 0x0A20,
        };
        (chip, found)
    }

    #[test]
    fn voltage_slots_are_not_inputs() {
        let (mut chip, found) = msi_board();
        let inputs = inputs(&mut chip, &found).unwrap();
        let numbers: Vec<u8> = inputs.iter().map(|input| input.number).collect();
        assert_eq!(numbers, vec![1, 2, 3, 4, 5]);
        assert_eq!(inputs[0].label, "PECI 0.0");
        assert_eq!(inputs[3].label, "PCH CHIP");
        assert_eq!(inputs[4].register, 0x108);
    }

    #[test]
    fn a_read_selects_page_then_index_then_reads_data() {
        let (mut chip, found) = msi_board();
        let input = Input {
            number: 3,
            label: "Thermistor 1".into(),
            register: 0x104,
        };
        assert_eq!(read_once(&mut chip, &found, &input).unwrap(), 51.0);
        assert_eq!(
            chip.log[..4],
            [
                Access::Out(0x0A24, 0xFF),
                Access::Out(0x0A24, 0x01),
                Access::Out(0x0A25, 0x04),
                Access::In(0x0A26)
            ]
        );
    }

    #[test]
    fn source_names_follow_the_chip_numbering() {
        assert_eq!(source_label(0x08).unwrap(), "Thermistor 14");
        assert_eq!(source_label(0x18).unwrap(), "Thermistor 13");
        assert_eq!(source_label(0x25).unwrap(), "PECI 1.1");
        assert_eq!(source_label(0x47).unwrap(), "AMD TSI Addr 9ah");
        for source in [0x00, 0x19, 0x2C, 0x4A, 0x58, 0x60, 0x7F] {
            assert!(source_label(source).is_none(), "{source:#x}");
        }
    }
}
