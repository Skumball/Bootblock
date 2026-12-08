//! Gayle (A1200 gate array): ID register, IDE interrupt/config registers, IDE port.
//!
//! The ID register at $DE1000 is read serially: each read returns the next bit of the
//! Gayle ID ($D0) in bit 7, most significant bit first; a write restarts the sequence.
//! IDE: one ATA drive (see [`crate::ide`]) at $DA2000 (command block) and $DA3000
//! (control block). Bit 7 of the status ($DA8000), interrupt-change ($DA9000) and enable
//! ($DAA000) registers is the IDE interrupt; when latched and enabled it raises INT2.

use crate::ide::AtaDrive;

pub const GAYLE_ID: u8 = 0xD0;
pub const GAYLE_IRQ_IDE: u8 = 0x80;

#[derive(Default)]
pub struct Gayle {
    id_count: u8,
    pub cs: u8,
    pub irq: u8,
    pub int_ena: u8,
    pub cfg: u8,
    pub drive: Option<AtaDrive>,
}

pub enum Access {
    /// Register implemented here.
    Handled,
    /// IDE port or unknown register: still a stub.
    Stub,
}

impl Gayle {
    /// Reset the registers; the attached drive stays (its image survives a reset).
    pub fn reset(&mut self) {
        let drive = self.drive.take();
        *self = Gayle { drive, ..Gayle::default() };
        if let Some(d) = self.drive.as_mut() {
            d.write_devctl(4);
            d.write_devctl(0);
        }
    }

    /// Latch the drive's interrupt line. Returns true when INT2 should be requested.
    pub fn irq_pending(&mut self) -> bool {
        let line = self.drive.as_ref().is_some_and(|d| d.intrq);
        if line {
            self.irq |= GAYLE_IRQ_IDE;
            self.cs |= GAYLE_IRQ_IDE;
        } else {
            self.cs &= !GAYLE_IRQ_IDE;
        }
        self.irq & self.int_ena & GAYLE_IRQ_IDE != 0
    }

    fn ide_reg(addr: u32) -> Option<(bool, usize)> {
        let a = addr & 0x00FF_FFFF;
        if (0xDA_0000..0xDA_4000).contains(&a) {
            let off = a & 0x1FFF;
            let ctrl = off & 0x1000 != 0;
            Some((ctrl, ((off >> 2) & 7) as usize))
        } else {
            None
        }
    }

    /// 16-bit access: the data register transfers a word; others act on the byte lane.
    pub fn read16(&mut self, addr: u32) -> (u16, Access) {
        if let (Some((false, 0)), Some(d)) = (Self::ide_reg(addr), self.drive.as_mut()) {
            return (d.read_data(), Access::Handled);
        }
        let (v, a) = self.read8(addr);
        ((v as u16) << 8 | v as u16, a)
    }

    pub fn write16(&mut self, addr: u32, v: u16) -> Access {
        if let (Some((false, 0)), Some(d)) = (Self::ide_reg(addr), self.drive.as_mut()) {
            d.write_data(v);
            return Access::Handled;
        }
        self.write8(addr, (v >> 8) as u8)
    }

    pub fn read8(&mut self, addr: u32) -> (u8, Access) {
        if let Some((ctrl, reg)) = Self::ide_reg(addr) {
            return match self.drive.as_mut() {
                // Nothing on the cable: the data lines float high but for DD7, pulled
                // low (so the status reads $7F, "no device", not a drive still busy).
                None => (0x7F, Access::Stub),
                Some(d) => match (ctrl, reg) {
                    (false, 0) => ((d.read_data() >> 8) as u8, Access::Handled),
                    (false, r) => (d.read_reg(r), Access::Handled),
                    (true, 6) => (d.read_altstatus(), Access::Handled),
                    _ => (0xFF, Access::Handled),
                },
            };
        }
        let a = addr & 0x00FF_F000;
        if GAYLE_TRACE.with(|t| *t) && a != 0xDE_1000 {
            eprintln!("Gayle R {addr:08X} cs {:02X} irq {:02X} ena {:02X} cfg {:02X}", self.cs, self.irq, self.int_ena, self.cfg);
        }
        match a {
            0xDE_1000 => {
                let bit = if self.id_count < 8 { (GAYLE_ID << self.id_count) & 0x80 } else { 0 };
                self.id_count = self.id_count.saturating_add(1);
                (bit, Access::Handled)
            }
            0xDA_8000 => (self.cs, Access::Handled),
            0xDA_9000 => (self.irq, Access::Handled),
            0xDA_A000 => (self.int_ena, Access::Handled),
            0xDA_B000 => (self.cfg, Access::Handled),
            _ => (0, Access::Stub),
        }
    }

    pub fn write8(&mut self, addr: u32, v: u8) -> Access {
        if let Some((ctrl, reg)) = Self::ide_reg(addr) {
            return match self.drive.as_mut() {
                None => Access::Stub,
                Some(d) => {
                    match (ctrl, reg) {
                        (false, 0) => d.write_data((v as u16) << 8 | v as u16),
                        (false, r) => d.write_reg(r, v),
                        (true, 6) => d.write_devctl(v),
                        _ => {}
                    }
                    Access::Handled
                }
            };
        }
        if GAYLE_TRACE.with(|t| *t) && addr & 0x00FF_F000 != 0xDE_1000 {
            eprintln!("Gayle W {addr:08X} <- {v:02X}");
        }
        match addr & 0x00FF_F000 {
            0xDE_1000 => self.id_count = 0,
            0xDA_8000 => self.cs = v,
            // Interrupt-change bits are cleared by writing 0 to them.
            0xDA_9000 => self.irq &= v,
            0xDA_A000 => self.int_ena = v,
            0xDA_B000 => self.cfg = v & 0x0F,
            _ => return Access::Stub,
        }
        Access::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn id_reads_serially() {
        let mut g = Gayle::default();
        g.write8(0xDE_1000, 0);
        let bits: Vec<u8> = (0..8).map(|_| g.read8(0xDE_1000).0).collect();
        assert_eq!(bits, [0x80, 0x80, 0, 0x80, 0, 0, 0, 0]);
        g.write8(0xDE_1000, 0);
        assert_eq!(g.read8(0xDE_1000).0, 0x80);
    }
}

thread_local! {
    /// Diagnostic logging, enabled with the AMIGA_GAYLE_TRACE environment variable.
    static GAYLE_TRACE: bool = std::env::var_os("AMIGA_GAYLE_TRACE").is_some();
}

impl snap::Snap for Gayle {
    fn save(&self, w: &mut snap::Writer) {
        w.put(&[self.id_count, self.cs, self.irq, self.int_ena, self.cfg]);
        w.put(&self.drive.is_some());
        if let Some(d) = &self.drive {
            w.put(d);
        }
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut regs = [0u8; 5];
        r.get(&mut regs)?;
        [self.id_count, self.cs, self.irq, self.int_ena, self.cfg] = regs;
        let mut some = false;
        r.get(&mut some)?;
        if some {
            let d = self.drive.get_or_insert_with(|| AtaDrive::new(Vec::new(), 0, 0, 0));
            r.get(d)?;
        } else {
            self.drive = None;
        }
        Ok(())
    }
}
