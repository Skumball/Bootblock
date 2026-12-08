//! Blitter (functional model): area mode with shifts, masks, minterms, ascending and
//! descending operation, modulos and fill; line mode with all octants, SING and texture.
//!
//! A blit runs to completion when it is started (BLTSIZE or BLTSIZH write); cycle timing
//! and DMA slot use come later. Channel pointers and the zero flag are updated as the real
//! blitter leaves them.

/// Chip RAM as the blitter sees it (word addresses wrap within the chip RAM size).
pub struct ChipMem<'a> {
    pub ram: &'a mut [u8],
    /// When set, every write is also recorded as (address, old value, new value).
    pub log: Option<&'a mut Vec<(u32, u16, u16)>>,
}

impl ChipMem<'_> {
    #[inline]
    fn idx(&self, addr: u32) -> usize {
        (addr as usize & !1) & (self.ram.len() - 1)
    }
    #[inline]
    pub fn read(&self, addr: u32) -> u16 {
        let i = self.idx(addr);
        u16::from_be_bytes([self.ram[i], self.ram[i + 1]])
    }
    #[inline]
    pub fn write(&mut self, addr: u32, v: u16) {
        let i = self.idx(addr);
        if let Some(log) = self.log.as_mut() {
            log.push((i as u32, u16::from_be_bytes([self.ram[i], self.ram[i + 1]]), v));
        }
        self.ram[i..i + 2].copy_from_slice(&v.to_be_bytes());
    }
}

#[inline]
pub fn minterm(lf: u8, a: u16, b: u16, c: u16) -> u16 {
    let mut d = 0u16;
    if lf & 0x80 != 0 { d |= a & b & c; }
    if lf & 0x40 != 0 { d |= a & b & !c; }
    if lf & 0x20 != 0 { d |= a & !b & c; }
    if lf & 0x10 != 0 { d |= a & !b & !c; }
    if lf & 0x08 != 0 { d |= !a & b & c; }
    if lf & 0x04 != 0 { d |= !a & b & !c; }
    if lf & 0x02 != 0 { d |= !a & !b & c; }
    if lf & 0x01 != 0 { d |= !a & !b & !c; }
    d
}

fn r(regs: &[u16; 256], off: u32) -> u16 {
    regs[(off >> 1) as usize]
}

fn ptr(regs: &[u16; 256], hi: u32) -> u32 {
    ((r(regs, hi) as u32) << 16 | r(regs, hi + 2) as u32) & 0x001F_FFFE
}

fn set_ptr(regs: &mut [u16; 256], hi: u32, v: u32) {
    regs[(hi >> 1) as usize] = (v >> 16) as u16 & 0x001F;
    regs[((hi + 2) >> 1) as usize] = v as u16 & 0xFFFE;
}

pub const BLTCON0: u32 = 0x040;
pub const BLTCON1: u32 = 0x042;
pub const BLTAFWM: u32 = 0x044;
pub const BLTALWM: u32 = 0x046;
pub const BLTCPT: u32 = 0x048;
pub const BLTBPT: u32 = 0x04C;
pub const BLTAPT: u32 = 0x050;
pub const BLTDPT: u32 = 0x054;
pub const BLTCMOD: u32 = 0x060;
pub const BLTBMOD: u32 = 0x062;
pub const BLTAMOD: u32 = 0x064;
pub const BLTDMOD: u32 = 0x066;
pub const BLTCDAT: u32 = 0x070;
pub const BLTBDAT: u32 = 0x072;
pub const BLTADAT: u32 = 0x074;

/// Run a blit of `width` words by `height` rows. Returns true if every D word was zero.
/// How long a blit takes, in colour clocks, with the whole bus to itself: the Hardware
/// Reference Manual's cycles per word for the channels in use (2 to 4), or about 4 per
/// pixel in line mode, plus a short start-up.
pub fn duration_cck(regs: &[u16; 256], width: u32, height: u32) -> u64 {
    let con0 = regs[0x40 >> 1];
    let con1 = regs[0x42 >> 1];
    if con1 & 1 != 0 {
        return 4 * height as u64 + 4;
    }
    // Indexed by the USEA/B/C/D bits (BLTCON0 bits 11-8).
    const PER_WORD: [u64; 16] = [2, 2, 3, 3, 3, 3, 4, 4, 2, 2, 3, 3, 3, 3, 4, 4];
    let per = PER_WORD[((con0 >> 8) & 15) as usize];
    per * width as u64 * height as u64 + 4
}

pub fn run(regs: &mut [u16; 256], mem: &mut ChipMem, width: u32, height: u32) -> bool {
    if r(regs, BLTCON1) & 1 != 0 {
        line(regs, mem, height)
    } else {
        area(regs, mem, width, height)
    }
}

fn area(regs: &mut [u16; 256], mem: &mut ChipMem, width: u32, height: u32) -> bool {
    let con0 = r(regs, BLTCON0);
    let con1 = r(regs, BLTCON1);
    let (use_a, use_b, use_c, use_d) = (con0 & 0x800 != 0, con0 & 0x400 != 0, con0 & 0x200 != 0, con0 & 0x100 != 0);
    let lf = con0 as u8;
    let ash = (con0 >> 12) as u32;
    let bsh = (con1 >> 12) as u32;
    let desc = con1 & 2 != 0;
    let fci = con1 & 4 != 0;
    let ife = con1 & 8 != 0;
    let efe = con1 & 16 != 0;
    let fill = ife || efe;
    let afwm = r(regs, BLTAFWM);
    let alwm = r(regs, BLTALWM);
    let mods = |off| (r(regs, off) as i16 as i32 & !1) as u32;
    let (amod, bmod, cmod, dmod) = (mods(BLTAMOD), mods(BLTBMOD), mods(BLTCMOD), mods(BLTDMOD));
    let (mut apt, mut bpt, mut cpt, mut dpt) = (ptr(regs, BLTAPT), ptr(regs, BLTBPT), ptr(regs, BLTCPT), ptr(regs, BLTDPT));
    let mut adat = r(regs, BLTADAT);
    let mut bdat = r(regs, BLTBDAT);
    let mut cdat = r(regs, BLTCDAT);
    let step: u32 = if desc { (-2i32) as u32 } else { 2 };
    let mut zero = true;

    // The shifters' "previous word" carries over from the end of one row to the start of
    // the next (it is only cleared when the blit starts), as on the real chip. One-word-
    // wide blits with a shift depend on this.
    let mut a_prev: u16 = 0;
    let mut b_prev: u16 = 0;
    // D is written a word behind the reads, as the real blitter's pipeline does, across
    // row ends too: a blit that reads and writes the same memory sees the old word it is
    // about to overwrite. Obsession's scroller moves its text left in place a row at a
    // time with a -2 modulo, re-reading each row's last word as the next row's first;
    // writing straight away fed the already scrolled word back in, wiping the text.
    let mut pending: Option<(u32, u16)> = None;
    for _row in 0..height {
        let mut carry = fci;
        for w in 0..width {
            if use_a {
                adat = mem.read(apt);
                apt = apt.wrapping_add(step);
            }
            if use_b {
                bdat = mem.read(bpt);
                bpt = bpt.wrapping_add(step);
            }
            if use_c {
                cdat = mem.read(cpt);
                cpt = cpt.wrapping_add(step);
            }
            if let Some((at, v)) = pending.take() {
                mem.write(at, v);
            }
            let mut am = adat;
            if w == 0 {
                am &= afwm;
            }
            if w == width - 1 {
                am &= alwm;
            }
            let (a_s, b_s) = if desc {
                (
                    ((am as u32) << ash | (a_prev as u32) >> (16 - ash)) as u16,
                    ((bdat as u32) << bsh | (b_prev as u32) >> (16 - bsh)) as u16,
                )
            } else {
                (
                    (((a_prev as u32) << 16 | am as u32) >> ash) as u16,
                    (((b_prev as u32) << 16 | bdat as u32) >> bsh) as u16,
                )
            };
            a_prev = am;
            b_prev = bdat;
            let mut d = minterm(lf, a_s, b_s, cdat);
            if fill {
                let mut out = 0u16;
                for i in 0..16 {
                    let bit = d & (1 << i) != 0;
                    let o = if efe { carry ^ bit } else { carry | bit };
                    if o {
                        out |= 1 << i;
                    }
                    carry ^= bit;
                }
                d = out;
            }
            if d != 0 {
                zero = false;
            }
            if use_d {
                pending = Some((dpt, d));
                dpt = dpt.wrapping_add(step);
            }
        }
        let m = |p: u32, md: u32| if desc { p.wrapping_sub(md) } else { p.wrapping_add(md) };
        if use_a {
            apt = m(apt, amod);
        }
        if use_b {
            bpt = m(bpt, bmod);
        }
        if use_c {
            cpt = m(cpt, cmod);
        }
        if use_d {
            dpt = m(dpt, dmod);
        }
    }
    if let Some((at, v)) = pending {
        mem.write(at, v);
    }
    set_ptr(regs, BLTAPT, apt);
    set_ptr(regs, BLTBPT, bpt);
    set_ptr(regs, BLTCPT, cpt);
    set_ptr(regs, BLTDPT, dpt);
    regs[(BLTADAT >> 1) as usize] = adat;
    regs[(BLTBDAT >> 1) as usize] = bdat;
    regs[(BLTCDAT >> 1) as usize] = cdat;
    zero
}

/// Line mode (Hardware Reference Manual algorithm). BLTAPTL holds the error term,
/// BLTAMOD/BLTBMOD its two increments, BLTCPT/BLTDPT the current word, ASH the bit.
fn line(regs: &mut [u16; 256], mem: &mut ChipMem, length: u32) -> bool {
    let con0 = r(regs, BLTCON0);
    let con1 = r(regs, BLTCON1);
    let lf = con0 as u8;
    let mut shift = (con0 >> 12) as u32;
    let mut tshift = (con1 >> 12) as u32;
    let sud = con1 & 0x10 != 0;
    let sul = con1 & 0x08 != 0;
    let aul = con1 & 0x04 != 0;
    let sing = con1 & 0x02 != 0;
    let mut sign = con1 & 0x40 != 0;
    let mut err = r(regs, BLTAPT + 2) as i16;
    let amod = r(regs, BLTAMOD) as i16;
    let bmod = r(regs, BLTBMOD) as i16;
    let cmod = (r(regs, BLTCMOD) as i16 as i32) as u32;
    let mut cpt = ptr(regs, BLTCPT);
    let mut dpt = ptr(regs, BLTDPT);
    let adat = r(regs, BLTADAT);
    let bdat = r(regs, BLTBDAT);
    let mut zero = true;
    let mut dot_this_row = false;

    for _ in 0..length {
        let a = adat >> shift;
        let tex = bdat.rotate_left(tshift) & 0x8000 != 0;
        let b = if tex { 0xFFFF } else { 0 };
        let c = mem.read(cpt);
        let d = minterm(lf, a, b, c);
        if d != 0 {
            zero = false;
        }
        if !(sing && dot_this_row) {
            mem.write(dpt, d);
            dot_this_row = true;
        }
        tshift = (tshift + 1) & 15;

        let inc_x = |shift: &mut u32, cpt: &mut u32| {
            *shift += 1;
            if *shift == 16 {
                *shift = 0;
                *cpt = cpt.wrapping_add(2);
            }
        };
        let dec_x = |shift: &mut u32, cpt: &mut u32| {
            if *shift == 0 {
                *shift = 15;
                *cpt = cpt.wrapping_sub(2);
            } else {
                *shift -= 1;
            }
        };
        // SUD set: the "sometimes" (minor) step is vertical and the "always" (major)
        // step horizontal; SUD clear: the reverse. SUL/AUL choose up/left.
        let mut moved_y = false;
        let use_a = con0 & 0x800 != 0;
        if !sign {
            if use_a {
                err = err.wrapping_add(amod);
            }
            if sud {
                cpt = if sul { cpt.wrapping_sub(cmod) } else { cpt.wrapping_add(cmod) };
                moved_y = true;
            } else if sul {
                dec_x(&mut shift, &mut cpt);
            } else {
                inc_x(&mut shift, &mut cpt);
            }
        } else if use_a {
            err = err.wrapping_add(bmod);
        }
        if sud {
            if aul { dec_x(&mut shift, &mut cpt) } else { inc_x(&mut shift, &mut cpt) }
        } else {
            cpt = if aul { cpt.wrapping_sub(cmod) } else { cpt.wrapping_add(cmod) };
            moved_y = true;
        }
        if moved_y {
            dot_this_row = false;
        }
        sign = err < 0;
        dpt = cpt;
    }
    regs[(BLTCON0 >> 1) as usize] = (con0 & 0x0FFF) | (shift as u16) << 12;
    regs[(BLTCON1 >> 1) as usize] = (con1 & 0x0FBF) | (tshift as u16) << 12 | if sign { 0x40 } else { 0 };
    regs[((BLTAPT + 2) >> 1) as usize] = err as u16;
    set_ptr(regs, BLTCPT, cpt);
    set_ptr(regs, BLTDPT, dpt);
    zero
}

#[cfg(test)]
mod shift_tests {
    use super::*;

    /// A one-word-wide A->D copy shifted right by 4: each row's top 4 bits come from the
    /// row above (the shifter keeps its previous word across rows).
    #[test]
    fn shifter_carries_across_rows() {
        let mut ram = vec![0u8; 0x1000];
        for (i, v) in [0x1234u16, 0x5678, 0x9ABC].iter().enumerate() {
            ram[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        let mut regs = [0u16; 256];
        regs[(BLTCON0 >> 1) as usize] = 0x49F0; // shift 4, use A and D, D = A
        regs[(BLTAFWM >> 1) as usize] = 0xFFFF;
        regs[(BLTALWM >> 1) as usize] = 0xFFFF;
        regs[(BLTAPT >> 1) as usize + 1] = 0x100;
        regs[(BLTDPT >> 1) as usize + 1] = 0x200;
        let mut mem = ChipMem { ram: &mut ram, log: None };
        run(&mut regs, &mut mem, 1, 3);
        let out: Vec<u16> = (0..3).map(|i| u16::from_be_bytes([ram[0x200 + 2 * i], ram[0x201 + 2 * i]])).collect();
        assert_eq!(out, [0x0123, 0x4567, 0x89AB]);
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn blit_durations() {
        let mut regs = [0u16; 256];
        regs[0x40 >> 1] = 0x0F00; // A B C D
        assert_eq!(duration_cck(&regs, 10, 10), 404);
        regs[0x40 >> 1] = 0x0100; // D only (clear)
        assert_eq!(duration_cck(&regs, 10, 10), 204);
        regs[0x40 >> 1] = 0x0900; // A D (copy)
        assert_eq!(duration_cck(&regs, 10, 10), 204);
        regs[0x42 >> 1] = 1; // line mode
        assert_eq!(duration_cck(&regs, 2, 100), 404);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regs() -> [u16; 256] {
        let mut r = [0u16; 256];
        r[(BLTAFWM >> 1) as usize] = 0xFFFF;
        r[(BLTALWM >> 1) as usize] = 0xFFFF;
        r
    }
    fn set(r: &mut [u16; 256], off: u32, v: u16) {
        r[(off >> 1) as usize] = v;
    }

    #[test]
    fn clear_with_d_only() {
        let mut ram = vec![0xAAu8; 0x1000];
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = regs();
        set(&mut r, BLTCON0, 0x0100); // D only, minterm 0
        set_ptr(&mut r, BLTDPT, 0x100);
        let zero = run(&mut r, &mut m, 4, 2);
        assert!(zero);
        assert!(ram[0x100..0x110].iter().all(|&b| b == 0));
        assert_eq!(ram[0x110], 0xAA);
        assert_eq!(ptr(&r, BLTDPT), 0x110);
    }

    #[test]
    fn copy_with_shift_and_masks() {
        let mut ram = vec![0u8; 0x1000];
        ram[0x200..0x204].copy_from_slice(&[0xFF, 0xFF, 0x00, 0x0F]);
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = regs();
        set(&mut r, BLTCON0, 0x49F0); // ASH 4, A and D, D = A
        set(&mut r, BLTALWM, 0xFFF0);
        set_ptr(&mut r, BLTAPT, 0x200);
        set_ptr(&mut r, BLTDPT, 0x300);
        let zero = run(&mut r, &mut m, 2, 1);
        assert!(!zero);
        // Words FFFF, 000F; last word masked to 0000; shifted right by 4.
        assert_eq!(m.read(0x300), 0x0FFF);
        assert_eq!(m.read(0x302), 0xF000);
    }

    #[test]
    fn descending_copy_shifts_left() {
        let mut ram = vec![0u8; 0x1000];
        ram[0x200..0x202].copy_from_slice(&[0x0F, 0x00]);
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = regs();
        set(&mut r, BLTCON0, 0x49F0);
        set(&mut r, BLTCON1, 0x0002);
        set_ptr(&mut r, BLTAPT, 0x200);
        set_ptr(&mut r, BLTDPT, 0x300);
        run(&mut r, &mut m, 1, 1);
        assert_eq!(m.read(0x300), 0xF000);
    }

    /// D is written a word behind the reads: copying a word to the next address reads
    /// the old next word, not the one just written (as an in-place scroll relies on).
    #[test]
    fn d_writes_lag_the_reads() {
        let mut ram = vec![0u8; 0x1000];
        ram[0x200..0x206].copy_from_slice(&[0x11, 0x11, 0x22, 0x22, 0x33, 0x33]);
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = regs();
        set(&mut r, BLTCON0, 0x09F0);
        set_ptr(&mut r, BLTAPT, 0x200);
        set_ptr(&mut r, BLTDPT, 0x202);
        run(&mut r, &mut m, 2, 1);
        assert_eq!([m.read(0x200), m.read(0x202), m.read(0x204)], [0x1111, 0x1111, 0x2222]);
    }

    #[test]
    fn inclusive_and_exclusive_fill() {
        for (con1, want) in [(0x000A, 0b0111_1100u16), (0x0012, 0b0011_1100u16)] {
            let mut ram = vec![0u8; 0x1000];
            ram[0x200..0x202].copy_from_slice(&0b0100_0100u16.to_be_bytes());
            let mut m = ChipMem { ram: &mut ram, log: None };
            let mut r = regs();
            set(&mut r, BLTCON0, 0x09F0);
            set(&mut r, BLTCON1, con1);
            set_ptr(&mut r, BLTAPT, 0x200);
            set_ptr(&mut r, BLTDPT, 0x300);
            run(&mut r, &mut m, 1, 1);
            assert_eq!(m.read(0x300), want, "BLTCON1 {con1:04X}");
        }
    }

    #[test]
    fn horizontal_line() {
        // 20-pixel line from (0,0) right, octant: dx >= dy, x increasing, y increasing.
        let mut ram = vec![0u8; 0x1000];
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = regs();
        let (dx, dy) = (19i16, 0i16);
        set(&mut r, BLTCON0, 0x0BCA);
        set(&mut r, BLTCON1, 0x0011 | if 2 * dy - dx < 0 { 0x40 } else { 0 }); // SUD: x major
        set(&mut r, BLTAPT + 2, (2 * dy - dx) as u16);
        set(&mut r, BLTAMOD, (2 * (dy - dx)) as u16);
        set(&mut r, BLTBMOD, (2 * dy) as u16);
        set(&mut r, BLTCMOD, 40);
        set(&mut r, BLTDMOD, 40);
        set(&mut r, BLTADAT, 0x8000);
        set(&mut r, BLTBDAT, 0xFFFF);
        set_ptr(&mut r, BLTCPT, 0x100);
        set_ptr(&mut r, BLTDPT, 0x100);
        run(&mut r, &mut m, 2, (dx + 1) as u32);
        assert_eq!(m.read(0x100), 0xFFFF);
        assert_eq!(m.read(0x102), 0xF000);
        assert_eq!(m.read(0x100 + 40), 0);
    }

    #[test]
    fn vertical_line() {
        let mut ram = vec![0u8; 0x1000];
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = regs();
        let (dx, dy) = (9i16, 0i16); // major axis length 10, along Y (SUD clear)
        set(&mut r, BLTCON0, 0x0BCA);
        set(&mut r, BLTCON1, 0x0001 | 0x40);
        set(&mut r, BLTAPT + 2, (2 * dy - dx) as u16);
        set(&mut r, BLTAMOD, (2 * (dy - dx)) as u16);
        set(&mut r, BLTBMOD, (2 * dy) as u16);
        set(&mut r, BLTCMOD, 40);
        set(&mut r, BLTADAT, 0x8000);
        set(&mut r, BLTBDAT, 0xFFFF);
        set_ptr(&mut r, BLTCPT, 0x100);
        set_ptr(&mut r, BLTDPT, 0x100);
        run(&mut r, &mut m, 2, (dx + 1) as u32);
        for row in 0..10 {
            assert_eq!(m.read(0x100 + 40 * row), 0x8000, "row {row}");
        }
        assert_eq!(m.read(0x100 + 400), 0);
    }
}

#[cfg(test)]
mod line_tests {
    use super::*;

    fn set(r: &mut [u16; 256], off: u32, v: u16) {
        r[(off >> 1) as usize] = v;
    }

    /// Draw a line with the textbook Amiga setup and return the set pixels.
    fn draw(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
        const ROW: i32 = 40;
        let mut ram = vec![0u8; 0x4000];
        let mut m = ChipMem { ram: &mut ram, log: None };
        let mut r = [0u16; 256];
        let (mut dx, mut dy) = (x1 - x0, y1 - y0);
        // Octant code from the Hardware Reference Manual: SUD SUL AUL.
        let (sud, sul, aul) = if dx.abs() >= dy.abs() {
            (true, dy < 0, dx < 0) // x major
        } else {
            (false, dx < 0, dy < 0)
        };
        dx = dx.abs();
        dy = dy.abs();
        let (dmax, dmin) = if dx >= dy { (dx, dy) } else { (dy, dx) };
        let err = 2 * dmin - dmax;
        let con1 = 1 | (sud as u16) << 4 | (sul as u16) << 3 | (aul as u16) << 2 | if err < 0 { 0x40 } else { 0 };
        let start = 0x1000 + (y0 * ROW + (x0 >> 4) * 2) as u32;
        set(&mut r, BLTCON0, ((x0 & 15) as u16) << 12 | 0x0BCA);
        set(&mut r, BLTCON1, con1);
        set(&mut r, BLTAPT + 2, err as u16);
        set(&mut r, BLTAMOD, (2 * (dmin - dmax)) as u16);
        set(&mut r, BLTBMOD, (2 * dmin) as u16);
        set(&mut r, BLTCMOD, ROW as u16);
        set(&mut r, BLTDMOD, ROW as u16);
        set(&mut r, BLTADAT, 0x8000);
        set(&mut r, BLTBDAT, 0xFFFF);
        set(&mut r, BLTAFWM, 0xFFFF);
        set(&mut r, BLTALWM, 0xFFFF);
        set_ptr(&mut r, BLTCPT, start);
        set_ptr(&mut r, BLTDPT, start);
        run(&mut r, &mut m, 2, (dmax + 1) as u32);
        let mut pts = Vec::new();
        for y in 0..64 {
            for x in 0..320 {
                let a = 0x1000 + (y * ROW + (x >> 4) * 2) as u32;
                if m.read(a) & (0x8000 >> (x & 15)) != 0 {
                    pts.push((x, y));
                }
            }
        }
        pts
    }

    #[test]
    fn lines_in_all_octants_hit_both_ends() {
        let c = (100, 30);
        for &(ex, ey) in &[(120, 35), (120, 25), (80, 35), (80, 25), (105, 50), (105, 10), (95, 50), (95, 10)] {
            let pts = draw(c.0, c.1, ex, ey);
            assert!(pts.contains(&c), "start missing for line to ({ex},{ey}): {pts:?}");
            assert!(pts.contains(&(ex, ey)), "end missing for line to ({ex},{ey}): {pts:?}");
            let len = (ex - c.0).abs().max((ey - c.1).abs()) + 1;
            assert_eq!(pts.len() as i32, len, "pixel count for line to ({ex},{ey})");
        }
    }
}
