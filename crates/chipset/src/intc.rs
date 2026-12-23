//! Paula interrupt controller: INTENA / INTREQ and the mapping to 68k IPL levels.

pub const INTEN: u16 = 1 << 14;
pub const SETCLR: u16 = 1 << 15;

pub mod bits {
    pub const TBE: u16 = 1 << 0;
    pub const DSKBLK: u16 = 1 << 1;
    pub const SOFT: u16 = 1 << 2;
    pub const PORTS: u16 = 1 << 3;
    pub const COPER: u16 = 1 << 4;
    pub const VERTB: u16 = 1 << 5;
    pub const BLIT: u16 = 1 << 6;
    pub const AUD0: u16 = 1 << 7;
    pub const AUD1: u16 = 1 << 8;
    pub const AUD2: u16 = 1 << 9;
    pub const AUD3: u16 = 1 << 10;
    pub const RBF: u16 = 1 << 11;
    pub const DSKSYN: u16 = 1 << 12;
    pub const EXTER: u16 = 1 << 13;
}

#[derive(Default, Clone, Debug)]
pub struct Intc {
    pub intena: u16,
    pub intreq: u16,
}

impl Intc {
    /// SET/CLR write semantics shared by INTENA and INTREQ.
    fn setclr(reg: &mut u16, v: u16) {
        if v & SETCLR != 0 {
            *reg |= v & 0x7FFF;
        } else {
            *reg &= !(v & 0x7FFF);
        }
    }
    pub fn write_intena(&mut self, v: u16) {
        Self::setclr(&mut self.intena, v);
    }
    pub fn write_intreq(&mut self, v: u16) {
        Self::setclr(&mut self.intreq, v);
    }
    pub fn request(&mut self, bits: u16) {
        self.intreq |= bits & 0x7FFF;
    }

    /// Both registers as one value, which `ipl` depends on (never u32::MAX).
    #[inline(always)]
    pub fn key(&self) -> u32 {
        (self.intena as u32 & 0x7FFF) << 16 | self.intreq as u32
    }

    /// Interrupt priority level presented to the CPU.
    pub fn ipl(&self) -> u8 {
        if self.intena & INTEN == 0 {
            return 0;
        }
        let active = self.intena & self.intreq & 0x3FFF;
        if active == 0 {
            return 0;
        }
        match 15 - active.leading_zeros() {
            13 => 6,
            11 | 12 => 5,
            7..=10 => 4,
            4..=6 => 3,
            3 => 2,
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn levels() {
        let mut i = Intc::default();
        i.write_intena(SETCLR | INTEN | bits::VERTB | bits::PORTS);
        assert_eq!(i.ipl(), 0);
        i.request(bits::PORTS);
        assert_eq!(i.ipl(), 2);
        i.request(bits::VERTB);
        assert_eq!(i.ipl(), 3);
        i.write_intreq(bits::VERTB);
        assert_eq!(i.ipl(), 2);
        i.write_intena(INTEN);
        assert_eq!(i.ipl(), 0);
    }
}

snap::fields!(Intc { intena, intreq });
