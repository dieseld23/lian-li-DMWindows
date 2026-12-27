//! ITE IT86xx environment controllers: one signed byte per temperature input.

use super::{Found, Input, Ports};
use std::io;

const FIRST_INPUT: u16 = 0x29;
const EXTRA_INPUT_MODES: u16 = 0x77;
const TEMPERATURE_MODE: u8 = 2;

fn read(ports: &mut dyn Ports, found: &Found, register: u16) -> io::Result<u8> {
    ports.outb(found.base + 5, register as u8)?;
    ports.inb(found.base + 6)
}

fn input(number: u8) -> Input {
    Input {
        number,
        label: format!("Temperature {number}"),
        register: FIRST_INPUT + u16::from(number) - 1,
    }
}

/// Inputs 4 to 6 share their pins with voltages, so they count only where
/// the chip says the pin measures a temperature. Chips the Linux driver does
/// not describe get the three inputs every chip has.
pub(super) fn inputs(ports: &mut dyn Ports, found: &Found) -> io::Result<Vec<Input>> {
    let mut inputs: Vec<Input> = (1..=3).map(input).collect();
    match found.chip.hwmon_name {
        "it8622" => inputs.push(input(4)),
        "it8620" | "it8628" | "it8686" | "it8689" => {
            let modes = read(ports, found, EXTRA_INPUT_MODES)?;
            inputs.extend(
                (0u8..3)
                    .filter(|extra| (modes >> (2 * extra)) & 0x03 >= TEMPERATURE_MODE)
                    .map(|extra| input(4 + extra)),
            );
        }
        _ => {}
    }
    Ok(inputs)
}

pub(super) fn read_once(ports: &mut dyn Ports, found: &Found, input: &Input) -> io::Result<f32> {
    Ok(f32::from(read(ports, found, input.register)? as i8))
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
            base: 0x0A40,
        }
    }

    #[test]
    fn extra_inputs_follow_the_pin_mode_register() {
        let mut chip = FakeChip::new()
            .at(0, 0x8689)
            .key(Key::Ite)
            .runtime(0x77, 0b00_10_01_11);
        let inputs = inputs(&mut chip, &found(0x8689)).unwrap();
        let numbers: Vec<u8> = inputs.iter().map(|input| input.number).collect();
        assert_eq!(numbers, vec![1, 2, 3, 4, 6]);
        assert_eq!(
            inputs[4],
            Input {
                number: 6,
                label: "Temperature 6".into(),
                register: 0x2E
            }
        );
    }

    #[test]
    fn chip_specific_input_counts() {
        let mut chip = FakeChip::new()
            .at(0, 0x8622)
            .key(Key::Ite)
            .runtime(0x77, 0xFF);
        assert_eq!(inputs(&mut chip, &found(0x8622)).unwrap().len(), 4);
        assert_eq!(inputs(&mut chip, &found(0x8613)).unwrap().len(), 3);
        assert_eq!(inputs(&mut chip, &found(0x8688)).unwrap().len(), 3);
    }

    #[test]
    fn reads_one_signed_byte_through_index_and_data() {
        let mut chip = FakeChip::new()
            .at(0, 0x8689)
            .key(Key::Ite)
            .runtime(0x2A, 38);
        let found = found(0x8689);
        let input = Input {
            number: 2,
            label: "Temperature 2".into(),
            register: 0x2A,
        };
        assert_eq!(read_once(&mut chip, &found, &input).unwrap(), 38.0);
        assert_eq!(
            chip.log[..2],
            [Access::Out(0x0A45, 0x2A), Access::In(0x0A46)]
        );
    }
}
