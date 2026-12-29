//! Custom chip register file (Alice, Lisa, Paula register interface).
//!
//! Implemented reads: DMACONR, VPOSR/VHPOSR (beam counter derived from the clock),
//! JOYxDAT, CLXDAT, ADKCONR, POTGOR, SERDATR, DSKBYTR, INTENAR, INTREQR, DENISEID.
//! Writes to every register are latched; DMACON, ADKCON, INTENA, INTREQ act immediately.
//! Blitter: a write to BLTSIZE or BLTSIZH returns the blit size; the bus then runs the
//! blit (see [`crate::blitter`]) and calls [`Custom::blit_done`].

use crate::intc::{bits, Intc};
use crate::timing::{CPU_PER_CCK, CPU_PER_LINE, LINES_PER_FRAME};

/// Alice PAL revision as reported in VPOSR bits 14..8.
pub const ALICE_ID_PAL: u16 = 0x23;
/// Lisa's DENISEID value.
pub const LISA_ID: u16 = 0x00F8;

pub mod reg {
    pub const DMACONR: u32 = 0x002;
    pub const VPOSR: u32 = 0x004;
    pub const VHPOSR: u32 = 0x006;
    pub const DSKDATR: u32 = 0x008;
    pub const JOY0DAT: u32 = 0x00A;
    pub const JOY1DAT: u32 = 0x00C;
    pub const CLXDAT: u32 = 0x00E;
    pub const ADKCONR: u32 = 0x010;
    pub const POT0DAT: u32 = 0x012;
    pub const POT1DAT: u32 = 0x014;
    pub const POTGOR: u32 = 0x016;
    pub const SERDATR: u32 = 0x018;
    pub const DSKBYTR: u32 = 0x01A;
    pub const INTENAR: u32 = 0x01C;
    pub const INTREQR: u32 = 0x01E;
    pub const BLTSIZE: u32 = 0x058;
    pub const BLTCON0L: u32 = 0x05A;
    pub const BLTSIZV: u32 = 0x05C;
    pub const BLTSIZH: u32 = 0x05E;
    pub const DENISEID: u32 = 0x07C;
    pub const DMACON: u32 = 0x096;
    pub const INTENA: u32 = 0x09A;
    pub const INTREQ: u32 = 0x09C;
    pub const ADKCON: u32 = 0x09E;
}

#[derive(Clone, Debug)]
pub struct Custom {
    pub intc: Intc,
    pub dmacon: u16,
    pub adkcon: u16,
    /// Last value written to each register (index = offset / 2).
    pub regs: [u16; 256],
    /// BZERO: the last blit produced only zero words.
    pub blit_zero: bool,
    /// CPU clock at which the blit in progress finishes (BBUSY until then).
    pub blit_end: u64,
    /// The finished-blit interrupt is still to be raised.
    blit_irq_pending: bool,
    /// AGA palette, 0x00RRGGBB.
    pub palette: [u32; 256],
    /// DIWHIGH written since the last DIWSTRT/DIWSTOP write.
    pub diwhigh_valid: bool,
    /// Mouse/joystick counters for port 1 (JOY0DAT) and port 2 (JOY1DAT).
    pub joy0dat: u16,
    /// The mouse counters as last read: the mouse moves them at most 127 away from it.
    joy0_seen: u16,
    pub joy1dat: u16,
    /// Second/third button lines read through POTGOR (1 = released).
    pub pot_lines: u16,
    /// Pot counters [port 1 X, port 1 Y, port 2 X, port 2 Y] (POT0DAT, POT1DAT), and
    /// the lines left of the capacitor discharge after POTGO START.
    pub pot_count: [u8; 4],
    pub pot_dump: u8,
    /// Collision latch; cleared when CLXDAT is read.
    pub clxdat: u16,
    /// AUDxDAT written by the CPU (bit per channel), consumed by Paula.
    pub aud_dat_written: u8,
    /// Long frame (VPOSR bit 15). Alternates every frame while BPLCON0 LACE is on (long
    /// field = the upper lines of each pair); without interlace it holds whatever it was
    /// last set to (set at power-on, or as a program writes VPOSW).
    pub lof: bool,
    /// CPU line count (clock / CPU_PER_LINE) at which this frame's line 0 began: frames
    /// are 313 lines long or 312 (short frames), so the beam position is counted from
    /// here rather than from the clock alone. Not saved: the machine sets it again from
    /// its own line count when a snapshot is loaded.
    pub frame_line0: u64,
}

impl Default for Custom {
    fn default() -> Self {
        let mut regs = [0u16; 256];
        regs[0x10C >> 1] = 0x0011; // BPLCON4 reset value: sprite colours from 16
        Custom {
            intc: Intc::default(),
            dmacon: 0,
            adkcon: 0,
            regs,
            blit_zero: true,
            blit_end: 0,
            blit_irq_pending: false,
            palette: [0; 256],
            diwhigh_valid: false,
            joy0dat: 0,
            joy0_seen: 0,
            joy1dat: 0,
            pot_lines: 0xFF00,
            pot_count: [0; 4],
            pot_dump: 0,
            clxdat: 0,
            aud_dat_written: 0,
            lof: true,
            frame_line0: 0,
        }
    }
}

/// A blit started by a register write: width in words, height in rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlitStart {
    pub width: u32,
    pub height: u32,
}

fn setclr(r: &mut u16, v: u16) {
    if v & 0x8000 != 0 {
        *r |= v & 0x7FFF;
    } else {
        *r &= !(v & 0x7FFF);
    }
}

/// Beam position at CPU clock `clock` in a frame whose line 0 began at line count
/// `line0` (clock / CPU_PER_LINE): (line, colour clock within the line).
pub fn beam_from(line0: u64, clock: u64) -> (u16, u16) {
    let line = (clock / CPU_PER_LINE).saturating_sub(line0) % LINES_PER_FRAME;
    let h = (clock % CPU_PER_LINE) / CPU_PER_CCK;
    (line as u16, h as u16)
}

impl Custom {
    pub fn reset(&mut self) {
        *self = Custom::default();
    }

    /// Interlace is on (BPLCON0 LACE).
    pub fn laced(&self) -> bool {
        self.regs[0x100 >> 1] & 4 != 0
    }

    /// Lines in the current frame: 313 for a long frame, 312 for a short one.
    pub fn frame_lines(&self) -> u64 {
        LINES_PER_FRAME - !self.lof as u64
    }

    /// Beam position at CPU clock `clock`: (line, colour clock within the line).
    pub fn beam(&self, clock: u64) -> (u16, u16) {
        beam_from(self.frame_line0, clock)
    }

    /// Start of a frame: the field alternates while interlace is on, and otherwise keeps
    /// its value. Programs pick their first field by writing LOF through VPOSW before
    /// turning interlace on: Banshee clears it a frame early, so the next (non-interlaced)
    /// boundary keeps it short and the first interlaced frame is long. Forcing it long
    /// there put every field of its title picture on the other row.
    pub fn new_frame(&mut self) {
        if self.laced() {
            self.lof = !self.lof;
        }
    }

    /// Returns None for registers that are not readable yet (stub).
    pub fn read(&mut self, off: u32, clock: u64) -> Option<u16> {
        use reg::*;
        let (line, h) = self.beam(clock);
        Some(match off & 0x1FE {
            DMACONR => {
                self.poll_blit(clock);
                self.dmacon & 0x07FF | if self.blit_zero { 0x2000 } else { 0 } | if clock < self.blit_end { 0x4000 } else { 0 }
            }
            VPOSR => (self.lof as u16) << 15 | ALICE_ID_PAL << 8 | (line >> 8) & 1,
            VHPOSR => (line & 0xFF) << 8 | h,
            JOY0DAT => {
                self.joy0_seen = self.joy0dat;
                self.joy0dat
            }
            JOY1DAT => self.joy1dat,
            POT0DAT => (self.pot_count[1] as u16) << 8 | self.pot_count[0] as u16,
            POT1DAT => (self.pot_count[3] as u16) << 8 | self.pot_count[2] as u16,
            DSKDATR | DSKBYTR => 0,
            CLXDAT => 0x8000 | std::mem::take(&mut self.clxdat),
            ADKCONR => self.adkcon,
            POTGOR => self.pot_lines,
            SERDATR => 0x3000, // transmit buffer and shift register empty
            INTENAR => self.intc.intena,
            INTREQR => {
                self.poll_blit(clock);
                self.intc.intreq
            }
            DENISEID => LISA_ID,
            _ => return None,
        })
    }

    /// Returns Some when the write starts a blit.
    pub fn write(&mut self, off: u32, v: u16) -> Option<BlitStart> {
        use reg::*;
        let off = off & 0x1FE;
        self.regs[(off >> 1) as usize] = v;
        match off {
            DMACON => setclr(&mut self.dmacon, v),
            ADKCON => setclr(&mut self.adkcon, v),
            INTENA => self.intc.write_intena(v),
            INTREQ => self.intc.write_intreq(v),
            0x180..=0x1BE => {
                let bplcon3 = self.regs[0x106 >> 1];
                crate::display::write_color(&mut self.palette, bplcon3, ((off - 0x180) >> 1) as usize, v);
            }
            0x0AA | 0x0BA | 0x0CA | 0x0DA => self.aud_dat_written |= 1 << ((off - 0xAA) >> 4),
            0x08E | 0x090 => self.diwhigh_valid = false,
            // VPOSW: games set or clear LOF to choose the field.
            0x02A => self.lof = v & 0x8000 != 0,
            // POTGO START: discharge the pot capacitors and restart the counters.
            0x034 if v & 1 != 0 => {
                self.pot_count = [0; 4];
                self.pot_dump = 8;
            }
            0x1E4 => self.diwhigh_valid = true,
            0x036 => {
                // JOYTEST: preload the upper six bits of every counter.
                self.joy0dat = (self.joy0dat & 0x0303) | (v & 0xFCFC);
                self.joy1dat = (self.joy1dat & 0x0303) | (v & 0xFCFC);
            }
            BLTCON0L => {
                let c0 = &mut self.regs[(crate::blitter::BLTCON0 >> 1) as usize];
                *c0 = (*c0 & 0xFF00) | (v & 0xFF);
            }
            BLTSIZE => {
                let h = (v >> 6) as u32;
                let w = (v & 0x3F) as u32;
                return Some(BlitStart { width: if w == 0 { 64 } else { w }, height: if h == 0 { 1024 } else { h } });
            }
            BLTSIZH => {
                let w = (v & 0x7FF) as u32;
                let h = (self.regs[(BLTSIZV >> 1) as usize] & 0x7FFF) as u32;
                return Some(BlitStart { width: if w == 0 { 2048 } else { w }, height: if h == 0 { 32768 } else { h } });
            }
            _ => {}
        }
        None
    }

    /// Move the port-1 mouse counters (each wraps at 8 bits). Games take the difference
    /// from their last read as a signed byte, so each counter stays within 127 of what
    /// was last read: a faster mouse between two reads moves at that top speed instead
    /// of wrapping round into a jump the other way (Alien Breed 3D, reading every other
    /// frame, turned back on itself when the mouse was whipped round).
    pub fn mouse_move(&mut self, dx: i32, dy: i32) {
        let step = |cur: u16, seen: u16, d: i32| {
            let (cur, seen) = (cur as u8, seen as u8);
            let off = cur.wrapping_sub(seen) as i8 as i32;
            seen.wrapping_add((off + d).clamp(-127, 127) as u8) as u16
        };
        let x = step(self.joy0dat, self.joy0_seen, dx);
        let y = step(self.joy0dat >> 8, self.joy0_seen >> 8, dy);
        self.joy0dat = y << 8 | x;
    }

    /// Digital joystick in port 2.
    pub fn joystick(&mut self, up: bool, down: bool, left: bool, right: bool) {
        self.joy1dat = Self::directions(up, down, left, right);
    }

    /// Digital joystick in port 1, in place of the mouse (whose counters show the stick).
    pub fn joystick_port1(&mut self, up: bool, down: bool, left: bool, right: bool) {
        self.joy0dat = Self::directions(up, down, left, right);
        self.joy0_seen = self.joy0dat;
    }

    /// What a joystick held so makes a port's counters read.
    fn directions(up: bool, down: bool, left: bool, right: bool) -> u16 {
        let mut v = 0u16;
        if right {
            v |= 0x0002;
        }
        if left {
            v |= 0x0200;
        }
        if down ^ right {
            v |= 0x0001;
        }
        if up ^ left {
            v |= 0x0100;
        }
        v
    }

    /// Right mouse button (port 1, pin 9: DATLY) and port 2's second button (DATRY).
    pub fn pot_buttons(&mut self, port1_right: bool, port2_second: bool) {
        let mut v = 0xFF00u16;
        if port1_right {
            v &= !0x0400;
        }
        if port2_second {
            v &= !0x4000;
        }
        self.pot_lines = v;
    }

    /// Once per line: each pot counter counts while its line is low, i.e. while the
    /// capacitors are being discharged after START, or while a button holds the line to
    /// ground (the right mouse button on port 1's Y line, the second fire button on port
    /// 2's). A released line charges at once and its counter stops. Some games read the
    /// right mouse button this way: the count still changing means it is held.
    pub fn pot_line(&mut self) {
        let dumping = self.pot_dump > 0;
        self.pot_dump = self.pot_dump.saturating_sub(1);
        // POTGOR data bits: X0 = bit 8, Y0 = bit 10, X1 = bit 12, Y1 = bit 14.
        for (i, bit) in [8u16, 10, 12, 14].into_iter().enumerate() {
            if dumping || self.pot_lines & (1 << bit) == 0 {
                self.pot_count[i] = self.pot_count[i].wrapping_add(1);
            }
        }
    }

    /// Called by the bus when a blit has finished.
    pub fn blit_done(&mut self, zero: bool) {
        self.blit_zero = zero;
        self.intc.request(bits::BLIT);
    }

    /// A blit was started at CPU clock `now` and takes `cpu_clocks`. Its memory work is
    /// already done; BBUSY stays set and the interrupt follows when the time is up.
    pub fn blit_started(&mut self, now: u64, cpu_clocks: u64, zero: bool) {
        self.blit_zero = zero;
        self.blit_end = now.max(self.blit_end) + cpu_clocks;
        self.blit_irq_pending = true;
    }

    /// When the blitter next changes what DMACONR/INTREQR show, if it still will.
    pub fn blit_change_at(&self, clock: u64) -> Option<u64> {
        (self.blit_irq_pending || clock < self.blit_end).then_some(self.blit_end)
    }

    /// Raise the finished-blit interrupt once its time has come.
    pub fn poll_blit(&mut self, clock: u64) {
        if self.blit_irq_pending && clock >= self.blit_end {
            self.blit_irq_pending = false;
            self.intc.request(bits::BLIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn beam_and_ids() {
        let mut c = Custom::default();
        // Line 300, colour clock 100.
        let clock = 300 * CPU_PER_LINE + 100 * CPU_PER_CCK + 3;
        assert_eq!(c.read(reg::VHPOSR, clock), Some((300 & 0xFF) << 8 | 100));
        assert_eq!(c.read(reg::VPOSR, clock), Some(0x8000 | 0x2300 | 1));
        assert_eq!(c.read(reg::DENISEID, 0), Some(0x00F8));
        // Next frame wraps to line 0.
        assert_eq!(c.read(reg::VHPOSR, LINES_PER_FRAME * CPU_PER_LINE).map(|v| v >> 8), Some(0));
        c.write(reg::DMACON, 0x8000 | 0x0200 | 0x0040);
        c.write(reg::DMACON, 0x0040);
        assert_eq!(c.read(reg::DMACONR, 0), Some(0x2200));
        assert_eq!(c.write(reg::BLTSIZE, 0x0000), Some(BlitStart { width: 64, height: 1024 }));
        assert_eq!(c.write(reg::BLTSIZE, 2 << 6 | 3), Some(BlitStart { width: 3, height: 2 }));
        assert_eq!(c.read(0x100, 0), None);
    }
}

#[cfg(test)]
mod pot_tests {
    use super::reg::POT0DAT;
    use super::*;

    /// A held right mouse button keeps port 1's Y pot counter running; released, it
    /// stops. POTGO START clears the counters and lets them count for the discharge.
    #[test]
    fn right_button_keeps_the_pot_counter_running() {
        let mut c = Custom::default();
        let pot0 = |c: &mut Custom| c.read(POT0DAT, 0).unwrap() >> 8;
        for _ in 0..10 {
            c.pot_line();
        }
        assert_eq!(pot0(&mut c), 0, "released: nothing counts");
        c.pot_buttons(true, false);
        let a = pot0(&mut c);
        for _ in 0..5 {
            c.pot_line();
        }
        assert_eq!(pot0(&mut c), a + 5, "held: counts every line");
        c.pot_buttons(false, false);
        let b = pot0(&mut c);
        c.pot_line();
        assert_eq!(pot0(&mut c), b, "released again: stops");
        c.write(0x034, 0x0001);
        assert_eq!(c.read(POT0DAT, 0), Some(0));
        for _ in 0..20 {
            c.pot_line();
        }
        assert_eq!(c.read(POT0DAT, 0), Some(0x0808), "counts during the discharge only");
    }

    #[test]
    fn mouse_counters_stay_within_a_byte_of_the_last_read() {
        let mut c = Custom::default();
        c.mouse_move(100, -5);
        c.mouse_move(100, -5); // 200 would wrap to -56: held at 127
        assert_eq!(c.read(reg::JOY0DAT, 0), Some(0xF67F));
        c.mouse_move(-300, 0); // from the value read: -127
        assert_eq!(c.read(reg::JOY0DAT, 0), Some(0xF600));
    }
}

snap::fields!(Custom {
    intc, dmacon, adkcon, regs, blit_zero, blit_end, blit_irq_pending, palette, diwhigh_valid,
    joy0dat, joy1dat, pot_lines, pot_count, pot_dump, clxdat, aud_dat_written, lof,
});

#[cfg(test)]
mod field_tests {
    use super::*;

    /// LOF toggles only while interlace is on; without it, a value written through VPOSW
    /// holds, so the first interlaced frame is the opposite of the one written.
    #[test]
    fn long_frame_holds_until_interlace_starts() {
        let mut c = Custom::default();
        let lof = |c: &mut Custom| c.read(0x004, 0).unwrap() & 0x8000 != 0;
        assert!(lof(&mut c), "power-on: long frames");
        c.new_frame();
        assert!(lof(&mut c), "no interlace: unchanged");
        c.write(0x02A, 0x0000);
        assert!(!lof(&mut c));
        c.new_frame();
        assert!(!lof(&mut c), "no interlace: a short frame stays short");
        c.write(0x100, 0x0004);
        c.new_frame();
        assert!(lof(&mut c), "interlace: the fields alternate");
        c.new_frame();
        assert!(!lof(&mut c));
    }

    /// A short frame has 312 lines; the beam is counted from the frame's first line.
    #[test]
    fn short_frames_and_the_beam() {
        let mut c = Custom::default();
        assert_eq!(c.frame_lines(), 313);
        c.write(0x02A, 0x0000);
        assert_eq!(c.frame_lines(), 312);
        // A frame starting at line count 1000: 5 lines in is line 5, whatever 1000 is
        // modulo 313.
        c.frame_line0 = 1000;
        let clock = 1005 * CPU_PER_LINE + 7 * CPU_PER_CCK;
        assert_eq!(c.beam(clock), (5, 7));
        assert_eq!(c.read(reg::VHPOSR, clock), Some(5 << 8 | 7));
    }

    #[test]
    fn a_joystick_works_in_either_port() {
        let mut c = Custom::default();
        c.mouse_move(37, -5);
        // Port 1: up and right, in place of the mouse's counters; port 2 stays as it is.
        c.joystick(false, true, false, false);
        c.joystick_port1(true, false, false, true);
        assert_eq!((c.joy0dat, c.joy1dat), (0x0103, 0x0001));
        c.joystick_port1(false, false, false, false);
        assert_eq!(c.joy0dat, 0, "let go: nothing held");
        // The mouse again, counting on from there.
        c.mouse_move(3, 2);
        assert_eq!(c.joy0dat, 0x0203);
    }
}
