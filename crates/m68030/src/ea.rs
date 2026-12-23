//! Effective address calculation, including the 68020+ brief and full extension formats.

use crate::{Bus, Cpu, Size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ea {
    D(usize),
    A(usize),
    Mem(u32),
    Imm(u32),
}

impl Cpu {
    /// Decode the effective address in the low six bits of `field` (mode in bits 5..3,
    /// register in bits 2..0). Post-increment and pre-decrement are applied here.
    #[inline(always)]
    pub(crate) fn ea<B: Bus>(&mut self, bus: &mut B, field: u16, size: Size) -> Ea {
        let mode = (field >> 3) & 7;
        let reg = (field & 7) as usize;
        match mode {
            0 => Ea::D(reg),
            1 => Ea::A(reg),
            2 => Ea::Mem(self.a[reg]),
            3 => {
                let addr = self.a[reg];
                self.a[reg] = addr.wrapping_add(Self::step_size(reg, size));
                Ea::Mem(addr)
            }
            4 => {
                self.cycles += 1;
                self.a[reg] = self.a[reg].wrapping_sub(Self::step_size(reg, size));
                Ea::Mem(self.a[reg])
            }
            5 => {
                let disp = self.fetch16(bus) as i16 as i32 as u32;
                Ea::Mem(self.a[reg].wrapping_add(disp))
            }
            6 => {
                let base = self.a[reg];
                Ea::Mem(self.ea_indexed(bus, base))
            }
            _ => match reg {
                0 => Ea::Mem(self.fetch16(bus) as i16 as i32 as u32),
                1 => Ea::Mem(self.fetch32(bus)),
                2 => {
                    let base = self.pc;
                    let disp = self.fetch16(bus) as i16 as i32 as u32;
                    Ea::Mem(base.wrapping_add(disp))
                }
                3 => {
                    let base = self.pc;
                    Ea::Mem(self.ea_indexed(bus, base))
                }
                4 => Ea::Imm(match size {
                    Size::Byte => self.fetch16(bus) as u32 & 0xFF,
                    Size::Word => self.fetch16(bus) as u32,
                    Size::Long => self.fetch32(bus),
                }),
                _ => unreachable!("invalid EA should have been rejected by the decoder"),
            },
        }
    }

    #[inline(always)]
    fn step_size(reg: usize, size: Size) -> u32 {
        if reg == 7 && size == Size::Byte { 2 } else { size.bytes() }
    }

    #[inline(always)]
    fn ea_indexed<B: Bus>(&mut self, bus: &mut B, base: u32) -> u32 {
        let ext = self.fetch16(bus);
        let r = ((ext >> 12) & 15) as usize;
        let reg_val = if r < 8 { self.d[r] } else { self.a[r - 8] };
        let idx = if ext & 0x800 != 0 { reg_val } else { reg_val as u16 as i16 as i32 as u32 };
        let idx = idx.wrapping_shl(((ext >> 9) & 3) as u32);
        if ext & 0x100 == 0 {
            // Brief format.
            self.cycles += 1;
            return base.wrapping_add(ext as u8 as i8 as i32 as u32).wrapping_add(idx);
        }
        self.ea_full(bus, base, ext, idx)
    }

    /// The 68020's full extension word format.
    #[inline(never)]
    fn ea_full<B: Bus>(&mut self, bus: &mut B, base: u32, ext: u16, idx: u32) -> u32 {
        self.cycles += 3;
        let base = if ext & 0x80 != 0 { 0 } else { base };
        let idx = if ext & 0x40 != 0 { 0 } else { idx };
        let bd = match (ext >> 4) & 3 {
            2 => self.fetch16(bus) as i16 as i32 as u32,
            3 => self.fetch32(bus),
            _ => 0,
        };
        let iis = ext & 7;
        let od = match iis & 3 {
            2 => self.fetch16(bus) as i16 as i32 as u32,
            3 => self.fetch32(bus),
            _ => 0,
        };
        if iis == 0 {
            base.wrapping_add(bd).wrapping_add(idx)
        } else if iis & 4 == 0 {
            // Pre-indexed memory indirect.
            let ia = self.read32(bus, base.wrapping_add(bd).wrapping_add(idx));
            ia.wrapping_add(od)
        } else {
            // Post-indexed memory indirect.
            let ia = self.read32(bus, base.wrapping_add(bd));
            ia.wrapping_add(idx).wrapping_add(od)
        }
    }

    #[inline(always)]
    pub(crate) fn read_ea<B: Bus>(&mut self, bus: &mut B, ea: Ea, size: Size) -> u32 {
        match ea {
            Ea::D(r) => self.d[r] & size.mask(),
            Ea::A(r) => self.a[r] & size.mask(),
            Ea::Imm(v) => v & size.mask(),
            Ea::Mem(addr) => match size {
                Size::Byte => self.read8(bus, addr) as u32,
                Size::Word => self.read16(bus, addr) as u32,
                Size::Long => self.read32(bus, addr),
            },
        }
    }

    #[inline(always)]
    pub(crate) fn write_ea<B: Bus>(&mut self, bus: &mut B, ea: Ea, size: Size, v: u32) {
        match ea {
            Ea::D(r) => self.d[r] = (self.d[r] & !size.mask()) | (v & size.mask()),
            Ea::A(r) => self.a[r] = size.sext(v),
            Ea::Imm(_) => {}
            Ea::Mem(addr) => match size {
                Size::Byte => self.write8(bus, addr, v as u8),
                Size::Word => self.write16(bus, addr, v as u16),
                Size::Long => self.write32(bus, addr, v),
            },
        }
    }

    /// Address of a control-mode EA (JMP, JSR, LEA, PEA, MOVEM, bitfields, ...).
    #[inline(always)]
    pub(crate) fn ea_addr<B: Bus>(&mut self, bus: &mut B, field: u16) -> u32 {
        match self.ea(bus, field, Size::Long) {
            Ea::Mem(a) => a,
            _ => unreachable!("control EA expected"),
        }
    }
}
