//! A simulated Super I/O chip for tests: it answers the way the real families
//! do and records every access.

use super::{identify, Family, Ports};
use std::collections::HashMap;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Select(u8),
    FindBars,
    In(u16),
    Out(u16, u8),
    SioIn(u8),
    SioOut(u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Nuvoton,
    Ite,
}

struct Slot {
    id: u16,
    key: Key,
    entered: bool,
    progress: usize,
    device: u8,
    config: HashMap<(u8, u8), u8>,
    /// What a register answers once it has been read.
    config_next: HashMap<(u8, u8), u8>,
}

struct Register {
    value: u8,
    change: Option<(usize, u8)>,
}

#[derive(Default)]
pub(crate) struct FakeChip {
    slots: [Option<Slot>; 2],
    building: usize,
    current: usize,
    registers: HashMap<u16, Register>,
    page: u8,
    index: u8,
    pub log: Vec<Access>,
    /// The access with this position in the log fails.
    pub fail_at: Option<usize>,
}

impl FakeChip {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn at(mut self, slot: u8, id: u16) -> Self {
        self.building = usize::from(slot);
        self.slots[self.building] = Some(Slot {
            id,
            key: Key::Nuvoton,
            entered: false,
            progress: 0,
            device: 0,
            config: HashMap::new(),
            config_next: HashMap::new(),
        });
        self
    }

    pub(crate) fn key(mut self, key: Key) -> Self {
        self.slots[self.building].as_mut().unwrap().key = key;
        self
    }

    /// The firmware left this slot in configuration mode.
    pub(crate) fn entered(mut self, slot: u8) -> Self {
        self.slots[usize::from(slot)].as_mut().unwrap().entered = true;
        self
    }

    pub(crate) fn config(mut self, device: u8, register: u8, value: u8) -> Self {
        let slot = self.slots[self.building].as_mut().unwrap();
        slot.config.insert((device, register), value);
        self
    }

    /// The register answers `value` from its second read on.
    pub(crate) fn config_then(mut self, device: u8, register: u8, value: u8) -> Self {
        let slot = self.slots[self.building].as_mut().unwrap();
        slot.config_next.insert((device, register), value);
        self
    }

    pub(crate) fn runtime(mut self, register: u16, value: u8) -> Self {
        self.registers.insert(
            register,
            Register {
                value,
                change: None,
            },
        );
        self
    }

    /// The register answers `value` once it has been read `reads` times.
    pub(crate) fn change_after(&mut self, register: u16, reads: usize, value: u8) {
        self.registers.get_mut(&register).unwrap().change = Some((reads, value));
    }

    pub(crate) fn in_configuration_mode(&self, slot: u8) -> bool {
        self.slots[usize::from(slot)]
            .as_ref()
            .is_some_and(|slot| slot.entered)
    }

    fn family(&self) -> Option<Family> {
        let id = self.slots.iter().flatten().next()?.id;
        identify(id).map(|chip| chip.family)
    }

    fn read_register(&mut self, register: u16) -> u8 {
        let Some(entry) = self.registers.get_mut(&register) else {
            return 0;
        };
        match &mut entry.change {
            Some((0, next)) => entry.value = *next,
            Some((reads, _)) => *reads -= 1,
            None => {}
        }
        entry.value
    }

    fn config_read(&mut self, register: u8) -> u8 {
        let Some(slot) = self.slots[self.current]
            .as_mut()
            .filter(|slot| slot.entered)
        else {
            return 0xFF;
        };
        let key = (slot.device, register);
        match register {
            0x20 => (slot.id >> 8) as u8,
            0x21 => slot.id as u8,
            0x07 => slot.device,
            _ => {
                let value = slot.config.get(&key).copied().unwrap_or(0);
                if let Some(next) = slot.config_next.remove(&key) {
                    slot.config.insert(key, next);
                }
                value
            }
        }
    }

    fn record(&mut self, access: Access) -> io::Result<()> {
        let fails = self.fail_at == Some(self.log.len());
        self.log.push(access);
        if fails {
            return Err(io::Error::other("injected failure"));
        }
        Ok(())
    }

    fn key_byte(&mut self, slot_index: usize, value: u8) {
        let last = if slot_index == 0 { 0x55 } else { 0xAA };
        let Some(slot) = self.slots[slot_index].as_mut() else {
            return;
        };
        if slot.entered {
            if slot.key == Key::Nuvoton && value == 0xAA {
                slot.entered = false;
            }
            return;
        }
        let sequence: &[u8] = match slot.key {
            Key::Nuvoton => &[0x87, 0x87],
            Key::Ite => &[0x87, 0x01, 0x55, last],
        };
        slot.progress = if sequence[slot.progress] == value {
            slot.progress + 1
        } else {
            usize::from(sequence[0] == value)
        };
        if slot.progress == sequence.len() {
            slot.entered = true;
            slot.progress = 0;
        }
    }
}

impl Ports for FakeChip {
    fn select_slot(&mut self, slot: u8) -> io::Result<()> {
        self.record(Access::Select(slot))?;
        self.current = usize::from(slot);
        Ok(())
    }

    fn find_bars(&mut self) -> io::Result<()> {
        self.record(Access::FindBars)?;
        Ok(())
    }

    fn inb(&mut self, port: u16) -> io::Result<u8> {
        self.record(Access::In(port))?;
        if port & 7 != 6 {
            return Ok(0xFF);
        }
        let register = match self.family() {
            Some(Family::Ite) => u16::from(self.index),
            _ => u16::from(self.page) << 8 | u16::from(self.index),
        };
        Ok(self.read_register(register))
    }

    fn outb(&mut self, port: u16, value: u8) -> io::Result<()> {
        self.record(Access::Out(port, value))?;
        match (port, port & 7, self.family()) {
            (0x2E, ..) => self.key_byte(0, value),
            (0x4E, ..) => self.key_byte(1, value),
            (_, 4, Some(Family::Nct668x)) if value != 0xFF => self.page = value,
            (_, 5, _) => self.index = value,
            (_, 6, Some(Family::Nct67xx)) if self.index == 0x4E => self.page = value,
            _ => {}
        }
        Ok(())
    }

    fn sio_inb(&mut self, register: u8) -> io::Result<u8> {
        self.record(Access::SioIn(register))?;
        Ok(self.config_read(register))
    }

    fn sio_inw(&mut self, register: u8) -> io::Result<u16> {
        let high = self.sio_inb(register)?;
        let low = self.sio_inb(register.wrapping_add(1))?;
        Ok(u16::from(high) << 8 | u16::from(low))
    }

    fn sio_outb(&mut self, register: u8, value: u8) -> io::Result<()> {
        self.record(Access::SioOut(register, value))?;
        let Some(slot) = self.slots[self.current]
            .as_mut()
            .filter(|slot| slot.entered)
        else {
            return Ok(());
        };
        match (register, value, slot.key) {
            (0x07, ..) => slot.device = value,
            (0x02, 0x02, Key::Ite) => slot.entered = false,
            _ => {
                slot.config.insert((slot.device, register), value);
            }
        }
        Ok(())
    }
}
