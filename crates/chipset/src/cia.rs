//! 8520 CIA.
//!
//! Timers count E-clock ticks (CCK / 5). They are evaluated lazily: the owner calls
//! [`Cia::advance`] with the current E-clock count before every register access and at
//! least once per scanline, so an underflow is seen within one line at worst.
//!
//! Timer period is latch + 1 ticks. Writing the high latch byte while a timer is stopped
//! loads the counter, and in one-shot mode also starts it (8520 behaviour).
//!
//! TOD: CIA-A counts vertical syncs, CIA-B counts horizontal syncs (the machine calls
//! [`Cia::tick_tod`]). Reading TODHI latches the value until TODLO is read; writing TODHI
//! stops the counter until TODLO is written. CRB bit 7 redirects TOD writes to the alarm.
//!
//! Not yet: serial port (keyboard, M2 keyboard work), CNT-pin counting modes, PB6/PB7 output.

pub const PRA: usize = 0;
pub const PRB: usize = 1;
pub const DDRA: usize = 2;
pub const DDRB: usize = 3;
pub const TALO: usize = 4;
pub const TAHI: usize = 5;
pub const TBLO: usize = 6;
pub const TBHI: usize = 7;
pub const TODLO: usize = 8;
pub const TODMID: usize = 9;
pub const TODHI: usize = 10;
pub const SDR: usize = 12;
pub const ICR: usize = 13;
pub const CRA: usize = 14;
pub const CRB: usize = 15;

pub const ICR_TA: u8 = 1 << 0;
pub const ICR_TB: u8 = 1 << 1;
pub const ICR_ALRM: u8 = 1 << 2;
pub const ICR_SP: u8 = 1 << 3;
pub const ICR_FLG: u8 = 1 << 4;

const CR_START: u8 = 1 << 0;
const CR_RUNMODE: u8 = 1 << 3;
const CR_LOAD: u8 = 1 << 4;

#[derive(Clone, Debug)]
pub struct Timer {
    pub counter: u16,
    pub latch: u16,
    pub cr: u8,
}

impl Default for Timer {
    fn default() -> Self {
        Timer { counter: 0xFFFF, latch: 0xFFFF, cr: 0 }
    }
}

impl Timer {
    fn running(&self) -> bool {
        self.cr & CR_START != 0
    }

    /// Count `ticks` and return the number of underflows.
    fn count(&mut self, ticks: u64) -> u64 {
        if !self.running() || ticks == 0 {
            return 0;
        }
        let c = self.counter as u64;
        if ticks <= c {
            self.counter = (c - ticks) as u16;
            return 0;
        }
        let rem = ticks - (c + 1);
        if self.cr & CR_RUNMODE != 0 {
            self.counter = self.latch;
            self.cr &= !CR_START;
            return 1;
        }
        let period = self.latch as u64 + 1;
        let left = rem % period;
        self.counter = (self.latch as u64 - left) as u16;
        1 + rem / period
    }

    fn write_hi(&mut self, v: u8) {
        self.latch = (self.latch & 0x00FF) | (v as u16) << 8;
        if !self.running() {
            self.counter = self.latch;
            if self.cr & CR_RUNMODE != 0 {
                self.cr |= CR_START;
            }
        }
    }

    fn write_cr(&mut self, v: u8) {
        if v & CR_LOAD != 0 {
            self.counter = self.latch;
        }
        self.cr = v & !CR_LOAD;
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cia {
    pub pra: u8,
    pub prb: u8,
    pub ddra: u8,
    pub ddrb: u8,
    /// Levels on the port pins when they are inputs (active-low buttons: 1 = released).
    pub port_a_in: u8,
    pub port_b_in: u8,
    pub ta: Timer,
    pub tb: Timer,
    pub tod: u32,
    pub alarm: u32,
    tod_latch: Option<u32>,
    tod_stopped: bool,
    pub sdr: u8,
    pub icr_data: u8,
    pub icr_mask: u8,
    last_eclock: u64,
    /// Number of times software switched the serial port to output (CRA bit 6), which is
    /// how the keyboard handshake is signalled on CIA-A.
    pub sp_output_events: u32,
}

impl Cia {
    pub fn new() -> Self {
        let mut c = Cia::default();
        c.reset();
        c
    }

    pub fn reset(&mut self) {
        let last = self.last_eclock;
        *self = Cia { port_a_in: 0xFF, port_b_in: 0xFF, last_eclock: last, ..Default::default() };
    }

    pub fn port_a(&self) -> u8 {
        (self.pra & self.ddra) | (self.port_a_in & !self.ddra)
    }

    pub fn port_b(&self) -> u8 {
        (self.prb & self.ddrb) | (self.port_b_in & !self.ddrb)
    }

    /// CIA-A only: OVL (port A bit 0). Floats high after reset, so Kickstart is overlaid
    /// at address 0 until software drives it low.
    pub fn overlay(&self) -> bool {
        self.port_a() & 1 != 0
    }

    /// Bring the timers up to `eclock` (absolute E-clock count).
    pub fn advance(&mut self, eclock: u64) {
        if eclock <= self.last_eclock {
            return;
        }
        let ticks = eclock - self.last_eclock;
        self.last_eclock = eclock;
        let ta_under = self.ta.count(ticks);
        if ta_under > 0 {
            self.icr_data |= ICR_TA;
        }
        let tb_under = match (self.tb.cr >> 5) & 3 {
            0 => self.tb.count(ticks),
            2 => self.tb.count(ta_under),
            _ => 0,
        };
        if tb_under > 0 {
            self.icr_data |= ICR_TB;
        }
    }

    /// E-clock ticks until the next timer underflow, if any timer is running freely.
    pub fn ticks_to_next_underflow(&self) -> Option<u64> {
        let mut best = None;
        if self.ta.running() {
            best = Some(self.ta.counter as u64 + 1);
        }
        if self.tb.running() && (self.tb.cr >> 5) & 3 == 0 {
            let t = self.tb.counter as u64 + 1;
            best = Some(best.map_or(t, |b: u64| b.min(t)));
        }
        best
    }

    pub fn tick_tod(&mut self) {
        if self.tod_stopped {
            return;
        }
        self.tod = (self.tod + 1) & 0xFF_FFFF;
        if self.tod == self.alarm {
            self.icr_data |= ICR_ALRM;
        }
    }

    pub fn irq_active(&self) -> bool {
        self.icr_data & self.icr_mask & 0x1F != 0
    }

    /// Set ICR flags from outside (serial port, FLAG pin).
    pub fn raise(&mut self, bits: u8) {
        self.icr_data |= bits & 0x1F;
    }

    pub fn read(&mut self, reg: usize) -> u8 {
        match reg & 15 {
            PRA => self.port_a(),
            PRB => self.port_b(),
            DDRA => self.ddra,
            DDRB => self.ddrb,
            TALO => self.ta.counter as u8,
            TAHI => (self.ta.counter >> 8) as u8,
            TBLO => self.tb.counter as u8,
            TBHI => (self.tb.counter >> 8) as u8,
            TODLO => {
                let v = self.tod_latch.take().unwrap_or(self.tod);
                v as u8
            }
            TODMID => (self.tod_latch.unwrap_or(self.tod) >> 8) as u8,
            TODHI => {
                let v = *self.tod_latch.get_or_insert(self.tod);
                (v >> 16) as u8
            }
            SDR => self.sdr,
            ICR => {
                let v = self.icr_data | if self.irq_active() { 0x80 } else { 0 };
                self.icr_data = 0;
                v
            }
            CRA => self.ta.cr,
            CRB => self.tb.cr,
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, reg: usize, v: u8) {
        let alarm_mode = self.tb.cr & 0x80 != 0;
        match reg & 15 {
            PRA => self.pra = v,
            PRB => self.prb = v,
            DDRA => self.ddra = v,
            DDRB => self.ddrb = v,
            TALO => self.ta.latch = (self.ta.latch & 0xFF00) | v as u16,
            TAHI => self.ta.write_hi(v),
            TBLO => self.tb.latch = (self.tb.latch & 0xFF00) | v as u16,
            TBHI => self.tb.write_hi(v),
            TODLO => {
                if alarm_mode {
                    self.alarm = (self.alarm & 0xFF_FF00) | v as u32;
                } else {
                    self.tod = (self.tod & 0xFF_FF00) | v as u32;
                    self.tod_stopped = false;
                }
            }
            TODMID => {
                if alarm_mode {
                    self.alarm = (self.alarm & 0xFF_00FF) | (v as u32) << 8;
                } else {
                    self.tod = (self.tod & 0xFF_00FF) | (v as u32) << 8;
                }
            }
            TODHI => {
                if alarm_mode {
                    self.alarm = (self.alarm & 0x00_FFFF) | (v as u32) << 16;
                } else {
                    self.tod = (self.tod & 0x00_FFFF) | (v as u32) << 16;
                    self.tod_stopped = true;
                }
            }
            SDR => self.sdr = v,
            ICR => {
                if v & 0x80 != 0 {
                    self.icr_mask |= v & 0x1F;
                } else {
                    self.icr_mask &= !(v & 0x1F);
                }
            }
            CRA => {
                if v & 0x40 != 0 && self.ta.cr & 0x40 == 0 {
                    self.sp_output_events = self.sp_output_events.wrapping_add(1);
                }
                self.ta.write_cr(v)
            }
            CRB => self.tb.write_cr(v),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cia() -> Cia {
        Cia::new()
    }

    #[test]
    fn continuous_timer_period_is_latch_plus_one() {
        let mut c = cia();
        c.write(TALO, 9);
        c.write(TAHI, 0); // stopped: loads counter = 9
        c.write(CRA, CR_START);
        c.advance(9);
        assert_eq!(c.icr_data & ICR_TA, 0);
        c.advance(10);
        assert_ne!(c.icr_data & ICR_TA, 0);
        assert_eq!(c.ta.counter, 9);
        // 25 more ticks: underflows at 20 and 30, then 5 more ticks: 9 - 5 = 4.
        c.advance(35);
        assert_eq!(c.ta.counter, 4);
    }

    #[test]
    fn one_shot_starts_on_high_byte_write_and_stops() {
        let mut c = cia();
        c.write(CRA, CR_RUNMODE);
        c.write(TALO, 4);
        c.write(TAHI, 0);
        assert!(c.ta.running());
        c.advance(100);
        assert!(!c.ta.running());
        assert_eq!(c.ta.counter, 4);
        assert_ne!(c.read(ICR) & ICR_TA, 0);
        assert_eq!(c.read(ICR), 0, "reading ICR clears it");
    }

    #[test]
    fn timer_b_counts_timer_a_underflows() {
        let mut c = cia();
        c.write(TALO, 1);
        c.write(TAHI, 0); // period 2
        c.write(TBLO, 2);
        c.write(TBHI, 0); // underflows on the 3rd TA underflow
        c.write(CRB, CR_START | 0x40);
        c.write(CRA, CR_START);
        c.advance(5);
        assert_eq!(c.icr_data & ICR_TB, 0);
        c.advance(6);
        assert_ne!(c.icr_data & ICR_TB, 0);
    }

    #[test]
    fn icr_mask_and_irq() {
        let mut c = cia();
        c.raise(ICR_TA);
        assert!(!c.irq_active());
        c.write(ICR, 0x80 | ICR_TA);
        assert!(c.irq_active());
        assert_eq!(c.read(ICR), 0x80 | ICR_TA);
        assert!(!c.irq_active());
    }

    #[test]
    fn tod_latch_stop_and_alarm() {
        let mut c = cia();
        c.write(TODHI, 0x01);
        c.write(TODMID, 0x02);
        c.tick_tod(); // stopped until TODLO is written
        c.write(TODLO, 0xFE);
        assert_eq!(c.tod, 0x01_02FE);
        c.tick_tod();
        assert_eq!(c.read(TODHI), 0x01); // latches
        c.tick_tod();
        c.tick_tod();
        assert_eq!(c.read(TODMID), 0x02);
        assert_eq!(c.read(TODLO), 0xFF); // latched value, then released
        assert_eq!(c.read(TODLO), 0x01); // live value: $010301
        c.write(CRB, 0x80);
        c.write(TODHI, 0x01);
        c.write(TODMID, 0x03);
        c.write(TODLO, 0x02);
        c.tick_tod();
        assert_ne!(c.icr_data & ICR_ALRM, 0);
    }
}

snap::fields!(Timer { counter, latch, cr });
snap::fields!(Cia {
    pra, prb, ddra, ddrb, port_a_in, port_b_in, ta, tb, tod, alarm, tod_latch, tod_stopped, sdr,
    icr_data, icr_mask, last_eclock, sp_output_events,
});
