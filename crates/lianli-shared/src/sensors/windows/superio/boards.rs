//! What is known about particular motherboards: which inputs measure what,
//! and which chips have been confirmed on real hardware.

use super::{nct668x, Chip, Family, Input};

struct Board {
    product: &'static str,
    hwmon_name: &'static str,
    /// Monitor slot and what it measures.
    names: &'static [(u16, &'static str)],
    /// Set once the reader has run cleanly on this board and the names have
    /// been checked against what the firmware shows.
    confirmed: bool,
}

const BOARDS: [Board; 1] = [Board {
    product: "MAG X870E TOMAHAWK WIFI (MS-7E59)",
    hwmon_name: "nct6687",
    // Checked on 2026-12-26 against HWiNFO64's readings through a load run;
    // these are the names the board vendor uses. The sixth input never
    // moved and keeps the chip's own name.
    names: &[
        (0, "CPU"),
        (1, "System"),
        (2, "MOS"),
        (3, "Chipset A"),
        (4, "Chipset B"),
    ],
    confirmed: true,
}];

fn board(chip: &Chip, product: &str) -> Option<&'static Board> {
    BOARDS.iter().find(|board| {
        board.hwmon_name == chip.hwmon_name && board.product.eq_ignore_ascii_case(product.trim())
    })
}

/// Whether this chip's reader has run cleanly on this board. Readers for
/// anything else are written from documentation alone.
pub(crate) fn confirmed(chip: &Chip, product: &str) -> bool {
    board(chip, product).is_some_and(|board| board.confirmed)
}

pub(crate) fn sensor_name(chip: &Chip, product: &str, input: &Input) -> String {
    board(chip, product)
        .filter(|_| chip.family == Family::Nct668x)
        .and_then(|board| {
            let slot = nct668x::slot(input);
            board.names.iter().find(|(known, _)| *known == slot)
        })
        .map_or_else(|| input.label.clone(), |(_, name)| (*name).to_string())
}

#[cfg(test)]
mod tests {
    use super::super::identify;
    use super::*;

    const TOMAHAWK: &str = "MAG X870E TOMAHAWK WIFI (MS-7E59)";

    #[test]
    fn names_come_from_the_table_only_for_the_matching_board_and_chip() {
        let chip = identify(0xD592).unwrap();
        let input = Input {
            number: 3,
            label: "Thermistor 1".into(),
            register: 0x104,
        };
        assert_eq!(sensor_name(&chip, TOMAHAWK, &input), "MOS");
        assert_eq!(
            sensor_name(&chip, "mag x870e tomahawk wifi (ms-7e59)", &input),
            "MOS"
        );
        let second_chipset = Input {
            number: 5,
            label: "Thermistor 2".into(),
            register: 0x108,
        };
        assert_eq!(sensor_name(&chip, TOMAHAWK, &second_chipset), "Chipset B");
        assert_eq!(
            sensor_name(&chip, "Some Other Board", &input),
            "Thermistor 1"
        );
        let unnamed = Input {
            number: 6,
            label: "Thermistor 5".into(),
            register: 0x10C,
        };
        assert_eq!(sensor_name(&chip, TOMAHAWK, &unnamed), "Thermistor 5");
    }

    #[test]
    fn only_the_board_checked_on_hardware_is_confirmed() {
        assert!(confirmed(&identify(0xD592).unwrap(), TOMAHAWK));
        assert!(!confirmed(&identify(0xD592).unwrap(), "Some Other Board"));
        assert!(!confirmed(&identify(0xD42B).unwrap(), TOMAHAWK));
        assert!(!confirmed(&identify(0xC732).unwrap(), TOMAHAWK));
    }
}
