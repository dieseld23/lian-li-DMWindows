//! Nuvoton NCT6779D to NCT6799D: banked registers, with one direct register
//! per physical temperature input.

use super::{Found, Input, Ports};
use std::io;

const BANK_SELECT: u8 = 0x4E;
const FIRST_INPUT: u16 = 0x490;
const LABELS: [&str; 7] = [
    "SYSTIN", "CPUTIN", "AUXTIN0", "AUXTIN1", "AUXTIN2", "AUXTIN3", "AUXTIN4",
];

pub(super) fn inputs(found: &Found) -> Vec<Input> {
    let count = if matches!(found.chip.hwmon_name, "nct6798" | "nct6799") {
        7
    } else {
        6
    };
    LABELS[..count]
        .iter()
        .zip(0u8..)
        .map(|(label, index)| Input {
            number: index + 1,
            label: (*label).into(),
            register: FIRST_INPUT + u16::from(index),
        })
        .collect()
}

// The bank is selected before every read: firmware and other tools switch it too.
pub(super) fn read_once(ports: &mut dyn Ports, found: &Found, input: &Input) -> io::Result<f32> {
    ports.outb(found.base + 5, BANK_SELECT)?;
    ports.outb(found.base + 6, (input.register >> 8) as u8)?;
    ports.outb(found.base + 5, input.register as u8)?;
    Ok(f32::from(ports.inb(found.base + 6)? as i8))
}

#[cfg(test)]
mod tests {
    use super::super::fake::{Access, FakeChip, Key};
    use super::super::identify;
    use super::*;

    fn found(id: u16) -> Found {
        Found {
            chip: identify(id).unwrap(),
            slot: 0,
            base: 0x0290,
        }
    }

    #[test]
    fn auxtin4_exists_only_on_the_two_newest_chips() {
        assert_eq!(inputs(&found(0xD423)).len(), 6);
        assert_eq!(inputs(&found(0xD42B)).last().unwrap().label, "AUXTIN4");
        assert_eq!(inputs(&found(0xD802)).len(), 7);
        assert_eq!(
            inputs(&found(0xC562))[1],
            Input {
                number: 2,
                label: "CPUTIN".into(),
                register: 0x491
            }
        );
    }

    #[test]
    fn every_read_selects_its_bank_first() {
        let mut chip = FakeChip::new()
            .at(0, 0xD42B)
            .key(Key::Nuvoton)
            .runtime(0x491, 0x2D)
            .runtime(0x490, 0xF6);
        let found = found(0xD42B);
        let all = inputs(&found);
        assert_eq!(read_once(&mut chip, &found, &all[1]).unwrap(), 45.0);
        assert_eq!(
            chip.log[..4],
            [
                Access::Out(0x0295, 0x4E),
                Access::Out(0x0296, 0x04),
                Access::Out(0x0295, 0x91),
                Access::In(0x0296)
            ]
        );
        chip.log.clear();
        assert_eq!(read_once(&mut chip, &found, &all[0]).unwrap(), -10.0);
        assert_eq!(chip.log[0], Access::Out(0x0295, 0x4E));
    }
}
