//! Copper and bitplane display (line-granular model).
//!
//! The copper runs once per scanline, before the line is drawn: every instruction whose
//! WAIT position is reached by the end of the line takes effect for the whole line. The
//! bitplane renderer then fetches the line's data (advancing BPLxPT as DMA would) and
//! draws it. That is accurate for ordinary screens; mid-line colour changes and exact
//! fetch timing come with the cycle-exact Alice model later.

/// Output frame: lores horizontal positions FB_HSTART.. (two output pixels per lores pixel),
/// lines FB_VSTART.. (one output row per line).
pub const FB_HSTART: u32 = 0x50;
pub const FB_LORES_W: u32 = 384;
pub const FB_W: usize = (FB_LORES_W * 2) as usize;
pub const FB_VSTART: u32 = 0x1A;
pub const FB_H: usize = 312 - 0x1A;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopState {
    Run,
    /// `blit`: also wait for the blitter to finish (BFD bit clear).
    Wait { vp: u8, hp: u8, ve: u8, he: u8, blit: bool },
    Stop,
    /// Restarted (at the frame's start or by COPJMP1/2) while copper DMA was off: the
    /// copper reads its new address from COP1LC/COP2LC (the list given) only when it
    /// next gets the bus, so a pointer written before DMA comes back on is the one used.
    Strobed(u8),
}

#[derive(Clone, Debug)]
pub struct Copper {
    pub pc: u32,
    state: CopState,
    /// Chip-bus slots (colour clocks) the copper read on the last line it ran.
    pub used: Vec<bool>,
}

impl Default for Copper {
    fn default() -> Self {
        Copper { pc: 0, state: CopState::Stop, used: vec![false; 0x100] }
    }
}

fn chip_word(chip: &[u8], addr: u32) -> u16 {
    let i = (addr as usize & !1) & (chip.len() - 1);
    u16::from_be_bytes([chip[i], chip[i + 1]])
}

/// Beam position comparison as the copper sees it: (vertical, horizontal) masked by the
/// enable bits; vertical bit 7 is always compared.
fn reached(v: u8, h: u8, vp: u8, hp: u8, ve: u8, he: u8) -> bool {
    let vm = ve | 0x80;
    let (cv, tv) = (v & vm, vp & vm);
    if cv != tv {
        return cv > tv;
    }
    (h & he) >= (hp & he)
}

/// What the copper needs from the machine.
pub trait CopperBus {
    fn copper_read(&self, addr: u32) -> u16;
    /// A MOVE taking effect at horizontal position `hpos` (colour clocks) of the line.
    /// Returns Some(address) if the write restarts the copper there (COPJMPx).
    fn copper_write(&mut self, reg: u32, value: u16, hpos: u32) -> Option<u32>;
    /// Position on this line at which the blitter is (or was) finished: 0 when idle,
    /// beyond the line when it is still busy at the end.
    fn blitter_done_h(&self) -> u32 {
        0
    }
    /// The copper has just changed a register that decides the bitplane fetch (BPLCON0,
    /// DDFSTRT/STOP, FMODE, DMACON, the display window): rework `busy` from position
    /// `from_h` on, so slots the bitplanes give up (or take) count for the rest of the line.
    fn refresh_busy(&self, _line: u32, _from_h: u32, _busy: &mut [bool]) {}
}

/// Registers whose change alters which slots the bitplane fetch takes.
pub fn affects_fetch_slots(reg: u32) -> bool {
    matches!(reg, 0x08E | 0x090 | 0x092 | 0x094 | 0x096 | 0x100 | 0x1E4 | 0x1FC)
}

impl Copper {
    pub fn jump(&mut self, addr: u32) {
        self.pc = addr & 0x1F_FFFE;
        self.state = CopState::Run;
    }

    /// A restart from COPnLC (`list` 1 or 2) while copper DMA is off: the address is
    /// read when the copper next runs (see `strobed`).
    pub fn strobe(&mut self, list: u8) {
        self.state = CopState::Strobed(list);
    }

    /// The list a restart made while copper DMA was off is waiting to load from.
    pub fn strobed(&self) -> Option<u8> {
        match self.state {
            CopState::Strobed(n) => Some(n),
            _ => None,
        }
    }

    /// Run the copper for `line`. Returns once it waits for a later position or stops.
    /// Run the copper through one line. It keeps track of its horizontal position: each
    /// instruction takes 4 colour clocks, a WAIT resumes at the position it waits for, and
    /// the line ends at position $E2 (the copper carries on from there next line).
    pub fn run_line(&mut self, line: u32, danger: bool, bus: &mut dyn CopperBus, busy: &mut [bool]) {
        self.used.fill(false);
        let v = (line & 0xFF) as u8;
        let mut h: u32 = 0;
        // A newly read WAIT needs another cycle before it starts comparing. `real`
        // follows the copper with that cycle (and its wake two clocks later), only to
        // decide whether a WAIT read at the very end of a line is compared on that line
        // or the next.
        let mut real: u32 = 0;
        // The copper reads on even colour clocks; slots the bitplanes take are skipped.
        // `h` runs two clocks behind the bus: the copper's cycle at h is bus slot h - 2
        // (its writes are timed and placed on screen from h, see copper_write_x).
        let free = |busy: &[bool], mut x: u32| {
            x += x & 1;
            while x >= 2 && busy.get(x as usize - 2).copied().unwrap_or(false) {
                x += 2;
            }
            x
        };
        // `real`'s slots, as it was calibrated (Superfrog).
        let slot = |busy: &[bool], mut x: u32| {
            x += x & 1;
            while busy.get(x as usize).copied().unwrap_or(false) {
                x += 2;
            }
            x
        };
        while h < H_END {
            match self.state {
                CopState::Stop | CopState::Strobed(_) => return,
                CopState::Wait { vp, hp, ve, he, blit } => {
                    // The first position from here on at which the wait is satisfied (the
                    // beam position, and the blitter finished if asked).
                    let Some(mut at) = (h..=H_END).step_by(2).find(|&x| reached(v, x as u8, vp, hp, ve, he)) else {
                        return;
                    };
                    if blit {
                        let done = bus.blitter_done_h();
                        if done > H_END {
                            return;
                        }
                        at = at.max(done + (done & 1));
                    }
                    self.state = CopState::Run;
                    // A wait for the end of this line (from $D8, where the display has
                    // ended) releases the copper so late that its next instruction is
                    // fetched and compared on the next line: this is what makes WAIT
                    // $FFDF, and the $FFD9 some games use, reach line 256.
                    let vm = ve | 0x80;
                    if hp & he >= 0xD8 && v & vm == vp & vm {
                        return;
                    }
                    // Waking takes a cycle of its own, which has to be a free one: under
                    // bitplane DMA the wake waits for a slot, then each read for another.
                    // (Lionheart times its colour splits to the display window's edges
                    // with WAITs 4 clocks earlier on its 6-plane lines than on its 5-plane
                    // ones: both line up only when the wake needs a slot too.)
                    h = free(busy, at) + 2;
                    real = at + 4;
                }
                CopState::Run => {
                    let ir1 = bus.copper_read(self.pc);
                    let ir2 = bus.copper_read(self.pc.wrapping_add(2));
                    self.pc = self.pc.wrapping_add(4) & 0x1F_FFFE;
                    // Two reads, each on the next free even slot.
                    let a1 = free(busy, h);
                    let a2 = free(busy, a1 + 2);
                    real = slot(busy, slot(busy, real.max(h)) + 2) + 2;
                    for a in [a1, a2].into_iter().filter_map(|a| a.checked_sub(2)) {
                        if let Some(u) = self.used.get_mut(a as usize) {
                            *u = true;
                        }
                    }
                    h = a2 + 2;
                    if ir1 & 1 == 0 {
                        let reg = (ir1 & 0x1FE) as u32;
                        // Registers below $40 are protected; $40-$7E need the danger bit.
                        if reg < 0x40 || (reg < 0x80 && !danger) {
                            self.state = CopState::Stop;
                            return;
                        }
                        if let Some(addr) = bus.copper_write(reg, ir2, h) {
                            self.jump(addr);
                        }
                        if affects_fetch_slots(reg) {
                            bus.refresh_busy(line, h, busy);
                        }
                    } else {
                        let vp = (ir1 >> 8) as u8;
                        let hp = (ir1 & 0xFE) as u8;
                        let ve = ((ir2 >> 8) & 0x7F) as u8;
                        let he = (ir2 & 0xFE) as u8;
                        if ir2 & 1 == 0 {
                            if ir1 == 0xFFFF && ir2 == 0xFFFE {
                                self.state = CopState::Stop;
                                return;
                            }
                            self.state = CopState::Wait { vp, hp, ve, he, blit: ir2 & 0x8000 == 0 };
                            // Read so late that it only starts comparing once the line has
                            // ended: it is compared against the next line (Superfrog's
                            // WAIT $FFDF, read at the end of line 255 after a run of
                            // sprite moves, must not fire on line 255).
                            if real + 2 > H_END {
                                return;
                            }
                        } else if reached(v, h.min(H_END) as u8, vp, hp, ve, he) && (ir2 & 0x8000 != 0 || bus.blitter_done_h() <= h) {
                            // SKIP: jump over the next instruction.
                            self.pc = self.pc.wrapping_add(4) & 0x1F_FFFE;
                        }
                    }
                }
            }
        }
    }
}

/// Last horizontal position of a line the copper can use.
pub const H_END: u32 = 0xE2;

/// Update an AGA palette entry for a write to COLORxx, honouring BPLCON3 BANK and LOCT.
pub fn write_color(palette: &mut [u32; 256], bplcon3: u16, n: usize, v: u16) {
    let idx = ((bplcon3 >> 13) as usize) * 32 + n;
    let (r, g, b) = (((v >> 8) & 15) as u32, ((v >> 4) & 15) as u32, (v & 15) as u32);
    if bplcon3 & 0x200 != 0 {
        palette[idx] = (palette[idx] & 0xF0F0F0) | r << 16 | g << 8 | b;
    } else {
        palette[idx] = (r * 0x11) << 16 | (g * 0x11) << 8 | b * 0x11;
    }
}

pub struct LineSetup<'a> {
    pub regs: &'a mut [u16; 256],
    pub palette: &'a [u32; 256],
    pub chip: &'a [u8],
    pub dmacon: u16,
    /// DIWHIGH has been written since the last DIWSTRT/DIWSTOP write.
    pub diwhigh_valid: bool,
}

fn rr(regs: &[u16; 256], off: u32) -> u16 {
    regs[(off >> 1) as usize]
}

/// Display window as (vstart, vstop, hstart, hstop): lines and lores positions.
pub fn display_window(regs: &[u16; 256], diwhigh_valid: bool) -> (u32, u32, u32, u32) {
    let diwstrt = rr(regs, 0x08E);
    let diwstop = rr(regs, 0x090);
    let diwhigh = rr(regs, 0x1E4);
    if diwhigh_valid {
        (
            (diwstrt >> 8) as u32 | ((diwhigh & 7) as u32) << 8,
            (diwstop >> 8) as u32 | (((diwhigh >> 8) & 7) as u32) << 8,
            (diwstrt & 0xFF) as u32 | (((diwhigh >> 5) & 1) as u32) << 8,
            (diwstop & 0xFF) as u32 | (((diwhigh >> 13) & 1) as u32) << 8,
        )
    } else {
        (
            (diwstrt >> 8) as u32,
            (diwstop >> 8) as u32 | if diwstop & 0x8000 == 0 { 0x100 } else { 0 },
            (diwstrt & 0xFF) as u32,
            (diwstop & 0xFF) as u32 | 0x100,
        )
    }
}

/// Framebuffer columns [x0, x1) that show the playfield on `line`, or None when the line
/// shows only border (no bitplanes, or outside the display window).
pub fn active_columns(line: u32, regs: &[u16; 256], dmacon: u16, diwhigh_valid: bool) -> Option<(u32, u32)> {
    if dmacon & 0x300 != 0x300 {
        return None;
    }
    let bplcon0 = rr(regs, 0x100);
    if (bplcon0 >> 12) & 7 == 0 && bplcon0 & 0x10 == 0 {
        return None;
    }
    let (vstart, vstop, hstart, hstop) = display_window(regs, diwhigh_valid);
    if line < vstart || line >= vstop {
        return None;
    }
    let x0 = hstart.max(FB_HSTART).saturating_sub(FB_HSTART) * 2;
    let x1 = (hstop.max(FB_HSTART).saturating_sub(FB_HSTART) * 2).min(FB_W as u32);
    (x1 > x0).then_some((x0, x1))
}

/// Clocks from a plane's place in the fetch group (counted from DDFSTRT) to its DMA slot
/// (see LineFetch::repoint).
const FETCH_LAG: u32 = 2;

/// For each byte value, a u64 whose bytes (lowest first) are its bits from the top:
/// byte j = bit 7 - j, as 0 or 1.
static SPREAD: [u64; 256] = {
    let mut t = [0u64; 256];
    let mut b = 0;
    while b < 256 {
        let mut j = 0;
        while j < 8 {
            if b >> (7 - j) & 1 != 0 {
                t[b] |= 1 << (8 * j);
            }
            j += 1;
        }
        b += 1;
    }
    t
};

/// Bitplane data fetched for (part of) one line.
pub struct LineFetch {
    data: [[u16; 128]; 8],
    nplanes: usize,
    /// shres units per bitplane pixel: 4 lores, 2 hires, 1 super-hires.
    res: u32,
    npix: u32,
    /// Lores position of the first fetched pixel.
    start: u32,
    /// Fetch timing, for stopping it part-way: first unit's position, unit length and
    /// words per unit, words fetched, and the modulos added at the end.
    from_h: u32,
    unit: u32,
    per_unit: usize,
    words: usize,
    mods: [i32; 2],
    /// Wide fetch modes: how far DDFSTRT lies past the fetch grid (colour clocks). The
    /// shifter's scroll counts from DDFSTRT, so it wraps that much earlier.
    skew: u32,
    /// Largest scroll delay the shifter holds, in shres units (see draw_piece).
    delay_mask: u32,
    /// Colour index bits per bitplane pixel, built on first use: [odd planes 1, 3, 5, 7
    /// (bits 0, 2, 4, 6), even planes 2, 4, 6, 8 (bits 1, 3, 5, 7)]. The two halves are
    /// separate because they scroll separately. Cleared when the data changes.
    chunky: std::cell::OnceCell<[Vec<u8>; 2]>,
}

/// How the current registers fetch bitplanes on a line: (res, planes, ddfstrt, ddfstop,
/// fetch mode, unit, first unit position, units).
fn fetch_plan(line: u32, regs: &[u16; 256], dmacon: u16, diwhigh_valid: bool) -> Option<(u32, usize, u32, u32, u32, u32, u32, u32)> {
    if dmacon & 0x300 != 0x300 {
        return None;
    }
    let bplcon0 = rr(regs, 0x100);
    let mut nplanes = ((bplcon0 >> 12) & 7) as usize;
    if bplcon0 & 0x10 != 0 {
        nplanes = 8;
    }
    if nplanes == 0 {
        return None;
    }
    // Resolution: shres units (1/4 lores pixel) per bitplane pixel.
    let res: u32 = if bplcon0 & 0x40 != 0 {
        1 // super-hires
    } else if bplcon0 & 0x8000 != 0 {
        2 // hires
    } else {
        4 // lores
    };
    let (vstart, vstop, _, _) = display_window(regs, diwhigh_valid);
    if line < vstart || line >= vstop {
        return None;
    }
    let ddfstrt = (rr(regs, 0x092) & 0xFC) as u32;
    let ddfstop = (rr(regs, 0x094) & 0xFC) as u32;
    if ddfstop < ddfstrt {
        return None;
    }
    let fetch = match rr(regs, 0x1FC) & 3 {
        0 => 1,
        3 => 4,
        _ => 2,
    };
    // Bitplane data is fetched in units of 8 colour clocks (longer for wide AGA fetches of
    // the slower resolutions). Normal fetch mode: units are counted from DDFSTRT and the
    // fetch ends with the unit that starts at or after DDFSTOP, so a DDFSTOP part-way into
    // a unit costs one more unit. (Checked against standard lores $38-$D0 = 20 words,
    // hires $3C-$D4 = 40, and games using $64-$A0 hires = 18 and $30-$D4 lores = 22.)
    let unit: u32 = match (res, fetch) {
        (4, 1) => 8,
        (4, 2) => 16,
        (4, _) => 32,
        (2, 4) => 16,
        _ => 8,
    };
    // Every mode fetches as many units as fit from DDFSTRT to DDFSTOP, rounded up, plus
    // one (the unit that starts at or after DDFSTOP). Wide modes place them on their own
    // aligned grid. ($38-$B8 at 4x: 5 units = 20 lores words; James Pond 2's $30-$C8 at
    // 2x: 11 units = 22 words, which its modulo of -4 expects.)
    // Lores at 1x starts on an 8-clock boundary: DDFSTRT's bit 2 is ignored there ($2C
    // fetches as $28), as hires ignores bits 0-1. (It still moves the picture: see
    // fetch_units.)
    let ddfstrt = if res == 4 && fetch == 1 { ddfstrt & !7 } else { ddfstrt };
    let units = (ddfstop - ddfstrt).div_ceil(unit) + 1;
    let first = if fetch == 1 { ddfstrt } else { ddfstrt & !(unit - 1) };
    Some((res, nplanes, ddfstrt, ddfstop, fetch, unit, first, units))
}

/// Colour clocks of `line` whose chip-bus slot the bitplane DMA takes from the copper:
/// `busy[h]` for each even position h. Each fetch unit fetches its words in compact
/// groups (8 slots in lores in the order 8 4 6 2 7 3 5 1, 4 in hires, 2 in super-hires)
/// at the start of the unit; only the planes on even slots compete with the copper
/// (planes 5-8 in lores, 3-4 in hires, 2 in super-hires).
pub fn bitplane_busy(line: u32, regs: &[u16; 256], dmacon: u16, diwhigh_valid: bool, busy: &mut [bool]) {
    busy.fill(false);
    mark_bitplane_slots(line, regs, dmacon, diwhigh_valid, busy, false);
}

/// Mark the slots bitplane fetches take on `line` (`all`: odd ones too, as the CPU sees
/// them; otherwise only the even ones the copper competes for).
pub fn mark_bitplane_slots(line: u32, regs: &[u16; 256], dmacon: u16, diwhigh_valid: bool, busy: &mut [bool], all: bool) {
    let Some((res, nplanes, _, _, fetch, unit, first, units)) = fetch_plan(line, regs, dmacon, diwhigh_valid) else { return };
    const LORES: [u32; 8] = [7, 3, 5, 1, 6, 2, 4, 0];
    const HIRES: [u32; 4] = [3, 1, 2, 0];
    const SHRES: [u32; 2] = [1, 0];
    // The group that fetches one word for every plane: the resolution's own, or the lores
    // 8-slot group when there are more planes than it holds (wide AGA fetches).
    let (group, base): (u32, &[u32]) = match res {
        2 if nplanes <= 4 => (4, &HIRES),
        1 if nplanes <= 2 => (2, &SHRES),
        1 if nplanes <= 4 => (4, &HIRES),
        _ => (8, &LORES),
    };
    // Words fetched per plane in a unit: the unit's pixels / the fetch width.
    let rounds = (unit * (8 / res) / (16 * fetch)).max(1);
    for u in 0..units {
        let start = first + u * unit;
        for r in 0..rounds {
            for &slot in &base[..nplanes] {
                let pos = start + r * group + slot;
                if all || pos % 2 == 0 {
                    if let Some(b) = busy.get_mut(pos as usize) {
                        *b = true;
                    }
                }
            }
        }
    }
}

/// Fetch the units from `skip_units` on, advancing the pointers (and adding the modulos).
fn fetch_units(line: u32, regs: &mut [u16; 256], chip: &[u8], dmacon: u16, diwhigh_valid: bool, after_h: Option<u32>) -> Option<LineFetch> {
    let (res, nplanes, ddfstrt, _ddfstop, fetch, unit, first, units) = fetch_plan(line, regs, dmacon, diwhigh_valid)?;
    // Restarting part-way along the line: the next unit at or after `after_h`.
    let skip = after_h.map_or(0, |h| h.saturating_sub(first).div_ceil(unit));
    if skip >= units {
        return None;
    }
    let from_h = first + skip * unit;
    let per_unit = (unit * (8 / res) / 16) as usize;
    let words = (((units - skip) as usize) * per_unit).min(128);
    let mods = [rr(regs, 0x108) as i16 as i32, rr(regs, 0x10A) as i16 as i32];
    let mut data = [[0u16; 128]; 8];
    for (p, plane) in data.iter_mut().enumerate().take(nplanes) {
        let hi = 0x0E0 + 4 * p as u32;
        let mut ptr = ((rr(regs, hi) as u32) << 16 | rr(regs, hi + 2) as u32) & 0x1F_FFFE;
        for w in plane.iter_mut().take(words) {
            *w = chip_word(chip, ptr);
            ptr = ptr.wrapping_add(2);
        }
        ptr = ptr.wrapping_add(mods[p & 1] as u32) & 0x1F_FFFE;
        regs[(hi >> 1) as usize] = (ptr >> 16) as u16;
        regs[((hi + 2) >> 1) as usize] = ptr as u16;
    }
    // Lores, every fetch mode: the picture's no-delay position is DDFSTRT's, and the
    // delay turns within the shifter's 16, 32 or 64 pixels, offset by how far DDFSTRT
    // sits past the fetch unit grid counted from $18 (the earliest DDFSTRT). The shifter
    // takes each word in when its own count reaches the delay, and that count runs on
    // the grid, so a DDFSTRT off it moves where the delay wraps. On the grid ($38) the
    // delay just moves the picture right from DDFSTRT. Half a unit past it the delay's
    // second half lands left of the first: Settlers' panel and Bubble and Squeak ($2C /
    // $34 at 1x: units fetched from $28 / $30, the delay wrapping between 7 and 8, where
    // Bubble and Squeak steps its pointers as it scrolls), Soccer Kid and James Pond 2
    // ($30 at 2x, window at $91 / $90, scrolling 0-31 with a panel unscrolled from $81)
    // and Banshee ($48 at 4x, a 256-pixel window at $C1, delay 32.5) all show their
    // whole window this way. (In the shifter's terms: base `start` less `skew`, and the
    // delay plus `skew` wrapped.)
    // Hires and super-hires at 1x: DDFSTRT's ignored low bits keep it on their grid.
    let (start, skew) = if res == 4 {
        let ddf = (rr(regs, 0x092) & 0xFC) as u32;
        let past_grid = ddf.wrapping_sub(0x18) & (unit - 1);
        let skew = unit - past_grid;
        ((from_h + ddf - first) * 2 + 17 + 2 * skew, skew)
    } else if fetch == 1 {
        (from_h * 2 + 9, 0)
    } else {
        ((from_h + unit) * 2 + 1, ddfstrt - first)
    };
    // The shifter holds 16 pixels per fetch-mode width (16, 32 or 64) at the screen's
    // own resolution: as delay, 16 lores pixels at 1x, but 8 in hires and 4 in super-hires.
    let delay_mask = (16 * fetch / (4 / res)) * 4 - 1;
    Some(LineFetch { data, nplanes, res, npix: (words * 16) as u32, start, from_h, unit, per_unit, words, mods, skew, delay_mask, chunky: Default::default() })
}

/// Fetch one line of bitplane data (advancing the bitplane pointers by the line and the
/// modulos), or None when the line shows no bitplanes.
pub fn fetch_line(line: u32, s: LineSetup) -> Option<LineFetch> {
    fetch_units(line, s.regs, s.chip, s.dmacon, s.diwhigh_valid, None)
}

impl LineFetch {
    /// Debug description: position, resolution, planes, and plane bits (OR of planes).
    pub fn describe(&self) -> String {
        let mut bits = String::new();
        for p in 0..self.nplanes {
            bits.push_str(&format!("\n  plane {}: ", p + 1));
            for w in 0..(self.npix as usize / 16) {
                for b in (0..16).rev() {
                    bits.push(if self.data[p][w] >> b & 1 != 0 { '#' } else { '.' });
                }
            }
        }
        format!("from ${:02X} start ${:03X} res {} planes {} words {}{bits}", self.from_h, self.start, self.res, self.nplanes, self.npix / 16)
    }

    /// True until this fetch's last unit is done: its planes' modulos are added then,
    /// so a modulo written before `h` passes that point still counts for this line.
    pub fn adds_modulo_after(&self, h: u32) -> bool {
        h < self.from_h + (self.words / self.per_unit.max(1)) as u32 * self.unit
    }

    /// BPL1MOD (`even` false: odd planes 1, 3, 5, 7) or BPL2MOD (`even`: planes 2, 4,
    /// 6, 8) rewritten before this fetch ended: its planes' pointers, already moved on
    /// by the old modulo, take the new one instead.
    pub fn remodulo(&mut self, even: bool, new: i32, regs: &mut [u16; 256]) {
        let k = even as usize;
        let delta = new.wrapping_sub(self.mods[k]);
        self.mods[k] = new;
        if delta == 0 {
            return;
        }
        for p in (k..self.nplanes).step_by(2) {
            let hi = 0x0E0 + 4 * p as u32;
            let ptr = ((rr(regs, hi) as u32) << 16 | rr(regs, hi + 2) as u32).wrapping_add(delta as u32) & 0x1F_FFFE;
            regs[(hi >> 1) as usize] = (ptr >> 16) as u16;
            regs[((hi + 2) >> 1) as usize] = ptr as u16;
        }
    }

    /// True while position `h` is inside this fetch (a change there affects it).
    pub fn active_at(&self, h: u32) -> bool {
        let end = self.from_h + (self.words / self.per_unit.max(1)) as u32 * self.unit;
        h >= self.from_h && h < end
    }

    /// Colour clock (within a fetch group, from DDFSTRT) of plane `p`'s (0-based) place in
    /// the fetch order; its DMA slot is FETCH_LAG clocks later. A group
    /// is the run of slots that brings one word for every plane: 8 colour clocks in lores
    /// (order 8 4 6 2 7 3 5 1), 4 in hires (4 2 3 1), 2 in super-hires (2 1).
    fn slot(&self, p: usize) -> u32 {
        const LORES: [u32; 8] = [7, 3, 5, 1, 6, 2, 4, 0];
        const HIRES: [u32; 8] = [3, 1, 2, 0, 3, 1, 2, 0];
        const SHRES: [u32; 8] = [1, 0, 1, 0, 1, 0, 1, 0];
        let group = self.unit / self.per_unit.max(1) as u32;
        let base = match self.res {
            4 => LORES[p],
            2 => HIRES[p],
            _ => SHRES[p],
        };
        // Wide fetch modes stretch the group; keep the same order within it.
        base * group / match self.res {
            4 => 8,
            2 => 4,
            _ => 2,
        }
    }

    /// Plane `p`'s pointer was written at position `h` (as the copper's writes are timed)
    /// while this line is being fetched: the plane's words not yet fetched at that moment
    /// come from the new address. Reads
    /// the new pointer from `regs` and leaves it advanced past the line (plus the modulo).
    pub fn repoint(&mut self, p: usize, h: u32, regs: &mut [u16; 256], chip: &[u8]) {
        if p >= self.nplanes {
            return;
        }
        let group = self.unit / self.per_unit.max(1) as u32;
        let slot = self.slot(p);
        let fetched_at = |w: usize| self.from_h + (w / self.per_unit) as u32 * self.unit + (w % self.per_unit) as u32 * group + slot;
        // The write lands on the bus two clocks before `h` (the copper's MOVE is timed two
        // clocks behind its bus cycle, see Copper::run_line), and a plane's DMA slot comes
        // two clocks after its place in the group counted from DDFSTRT (Agnus starts the
        // fetch that much behind its comparison). A fetch after the write reads the new
        // pointer. Pang's and Second Samurai's status panels set plane 4's pointer just
        // as the first group of the line starts; taking that word from the old pointer
        // left the plane a word behind the others on every line below.
        let bus = h.saturating_sub(2);
        let first = (0..self.words).find(|&w| fetched_at(w) + FETCH_LAG > bus).unwrap_or(self.words);
        let hi = 0x0E0 + 4 * p as u32;
        let mut ptr = ((rr(regs, hi) as u32) << 16 | rr(regs, hi + 2) as u32) & 0x1F_FFFE;
        for w in first..self.words {
            self.data[p][w] = chip_word(chip, ptr);
            ptr = ptr.wrapping_add(2);
        }
        ptr = ptr.wrapping_add(self.mods[p & 1] as u32) & 0x1F_FFFE;
        self.chunky = Default::default();
        regs[(hi >> 1) as usize] = (ptr >> 16) as u16;
        regs[((hi + 2) >> 1) as usize] = ptr as u16;
    }

    /// The fetch stops at position `h` (bitplane settings or pointers are about to change):
    /// keep what was fetched so far and put the pointers back to where the fetch got to,
    /// without the modulo. Call before the register write.
    pub fn stop(&mut self, h: u32, regs: &mut [u16; 256]) {
        let done = (h.saturating_sub(self.from_h).div_ceil(self.unit) as usize * self.per_unit).min(self.words);
        let undo = ((self.words - done) * 2) as u32;
        for p in 0..self.nplanes {
            let hi = 0x0E0 + 4 * p as u32;
            let ptr = (rr(regs, hi) as u32) << 16 | rr(regs, hi + 2) as u32;
            let fixed = ptr.wrapping_sub(undo).wrapping_sub(self.mods[p & 1] as u32) & 0x1F_FFFE;
            regs[(hi >> 1) as usize] = (fixed >> 16) as u16;
            regs[((hi + 2) >> 1) as usize] = fixed as u16;
        }
        self.words = done;
        self.npix = (done * 16) as u32;
        self.chunky = Default::default();
    }

    /// The colour index bits of every bitplane pixel (see `chunky`).
    fn chunky(&self) -> &[Vec<u8>; 2] {
        self.chunky.get_or_init(|| {
            let n = self.npix as usize;
            let mut out = [vec![0u8; n], vec![0u8; n]];
            for p in 0..self.nplanes {
                let half = &mut out[p & 1];
                for (w, &word) in self.data[p].iter().take(n.div_ceil(16)).enumerate() {
                    if word == 0 {
                        continue;
                    }
                    // Eight pixels at a time: each byte of SPREAD[b] is one bit of b,
                    // leftmost pixel first, times this plane's bit.
                    for (k, byte) in [(word >> 8) as u8, word as u8].into_iter().enumerate() {
                        let i = w * 16 + k * 8;
                        let bits = (SPREAD[byte as usize] << p).to_le_bytes();
                        for (j, &v) in bits.iter().enumerate().take(n.saturating_sub(i).min(8)) {
                            half[i + j] |= v;
                        }
                    }
                }
            }
            out
        })
    }
}

/// After a fetch was stopped at `h` and the register written: fetch the rest of the line
/// with the registers as they are now. Planes of the stopped fetch that are no longer
/// fetched still get their modulo added at the end of the line.
pub fn resume_fetch(line: u32, h: u32, stopped: Option<&LineFetch>, s: LineSetup) -> Option<LineFetch> {
    let new = fetch_units(line, s.regs, s.chip, s.dmacon, s.diwhigh_valid, Some(h));
    let Some(stopped) = stopped else { return new };
    let kept = new.as_ref().map_or(0, |n| n.nplanes);
    for p in kept..stopped.nplanes {
        let hi = 0x0E0 + 4 * p as u32;
        let ptr = ((rr(s.regs, hi) as u32) << 16 | rr(s.regs, hi + 2) as u32).wrapping_add(stopped.mods[p & 1] as u32) & 0x1F_FFFE;
        s.regs[(hi >> 1) as usize] = (ptr >> 16) as u16;
        s.regs[((hi + 2) >> 1) as usize] = ptr as u16;
    }
    new
}

/// Draw the part of a line between lores positions `x0` and `x1` with the registers and
/// palette as they are now. A line is drawn in segments when the copper changes display
/// registers part-way along it. `ham` carries the HAM colour from segment to segment;
/// `pf` receives the raw bitplane value of each pixel (for sprite priority/collisions).
#[allow(clippy::too_many_arguments)]
pub fn draw_range(
    fetches: &[LineFetch],
    regs: &[u16; 256],
    palette: &[u32; 256],
    dmacon: u16,
    diwhigh_valid: bool,
    x0: u32,
    x1: u32,
    ham: &mut u32,
    out: &mut [u32],
    pf: &mut [u8],
) {
    // Background for this stretch (framebuffer x = (lores - FB_HSTART) * 2).
    let fb = |lores: u32| (lores.saturating_sub(FB_HSTART) * 2) as usize;
    let (a, b) = (fb(x0.max(FB_HSTART)).min(out.len()), fb(x1.max(FB_HSTART)).min(out.len()));
    if a < b {
        out[a..b].fill(palette[0]);
        pf[a..b].fill(0);
    }
    if dmacon & 0x300 != 0x300 {
        return;
    }
    // Later pieces (fetched after a mid-line change) are drawn over earlier ones.
    for (k, f) in fetches.iter().enumerate() {
        draw_piece(f, regs, palette, diwhigh_valid, x0, x1, ham, out, pf, k > 0);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_piece(
    f: &LineFetch,
    regs: &[u16; 256],
    palette: &[u32; 256],
    diwhigh_valid: bool,
    x0: u32,
    x1: u32,
    ham: &mut u32,
    out: &mut [u32],
    pf: &mut [u8],
    resumed: bool,
) {
    let bplcon0 = rr(regs, 0x100);
    let bplcon1 = rr(regs, 0x102);
    let bplcon2 = rr(regs, 0x104);
    let bplcon3 = rr(regs, 0x106);
    let bplcon4 = rr(regs, 0x10C);
    let mut planes_now = ((bplcon0 >> 12) & 7) as usize;
    if bplcon0 & 0x10 != 0 {
        planes_now = 8;
    }
    let nplanes = f.nplanes.min(planes_now);
    if nplanes == 0 {
        return;
    }
    let (_, _, hstart, hstop) = display_window(regs, diwhigh_valid);
    let res = f.res;
    let npix = f.npix;

    // Scroll delays in shres units. Odd planes (1, 3, 5, 7) use PF1's delay and even
    // planes PF2's, in single- and dual-playfield mode alike. AGA adds two fine bits
    // (8-9 / 12-13) and two coarse bits (10-11 / 14-15). The delay can't exceed what
    // the shifter holds: 16 pixels of the screen's resolution per fetch-mode width (16
    // lores pixels at 1x, 32 at 2x, 64 at 4x; half that in hires, a quarter in
    // super-hires): the higher bits only count in the wider fetch modes. Games that
    // scroll by up to 63 pixels in every mode rely on this to stay put, and Apidya's
    // hires panel, scrolled by 10, sits 8 lores pixels left of that (2) to line up its
    // sprites.
    // In the wide modes a DDFSTRT off the fetch grid moves where that range wraps (the
    // delay counts from DDFSTRT): the picture starts that much earlier and the delay
    // wraps that much sooner, so a game's fine scroll and its pointer steps meet.
    let delay_mask = f.delay_mask;
    let skew = f.skew * 8;
    let raw1 = (bplcon1 >> 8 & 3) as u32 | ((bplcon1 & 0xF) as u32) << 2 | ((bplcon1 >> 10 & 3) as u32) << 6;
    let raw2 = (bplcon1 >> 12 & 3) as u32 | ((bplcon1 >> 4 & 0xF) as u32) << 2 | ((bplcon1 >> 14 & 3) as u32) << 6;
    let d1 = (raw1 + skew) & delay_mask;
    let d2 = (raw2 + skew) & delay_mask;
    let delays = [d1, d2];
    let hamm = bplcon0 & 0x800 != 0;
    let dpf = bplcon0 & 0x400 != 0;
    let ehb = nplanes == 6 && !hamm && !dpf && bplcon2 & 0x200 == 0;
    let pf2pri = bplcon2 & 0x40 != 0;
    let pf2of = match (bplcon3 >> 10) & 7 {
        0 => 0,
        n => 1usize << n,
    };
    let xor = (bplcon4 >> 8) as usize;
    let span = npix * res + d1.max(d2);

    let color_of = |idx: usize, ham_color: &mut u32| -> u32 {
        if hamm && nplanes == 6 {
            let d = (idx & 15) as u32;
            *ham_color = match idx >> 4 {
                0 => palette[idx & 15],
                1 => (*ham_color & 0xFFFF00) | d * 0x11,
                2 => (*ham_color & 0x00FFFF) | (d * 0x11) << 16,
                _ => (*ham_color & 0xFF00FF) | (d * 0x11) << 8,
            };
            *ham_color
        } else if hamm && nplanes == 8 {
            let d = (idx >> 2) as u32;
            *ham_color = match idx & 3 {
                0 => palette[idx >> 2],
                1 => (*ham_color & 0xFFFF03) | d << 2,
                2 => (*ham_color & 0x03FFFF) | (d << 2) << 16,
                _ => (*ham_color & 0xFF03FF) | (d << 2) << 8,
            };
            *ham_color
        } else if dpf {
            let pf1 = (idx & 1) | (idx >> 1 & 2) | (idx >> 2 & 4) | (idx >> 3 & 8);
            let pf2 = (idx >> 1 & 1) | (idx >> 2 & 2) | (idx >> 3 & 4) | (idx >> 4 & 8);
            let c = if pf2pri {
                if pf2 != 0 { pf2 + pf2of } else { pf1 }
            } else if pf1 != 0 {
                pf1
            } else if pf2 != 0 {
                pf2 + pf2of
            } else {
                0
            };
            palette[c & 255]
        } else if ehb && idx >= 32 {
            (palette[idx - 32] >> 1) & 0x7F7F7F
        } else {
            palette[(idx ^ xor) & 255]
        }
    };
    let chunky = f.chunky();
    let shift = res.trailing_zeros();
    let mask = ((1u32 << nplanes) - 1) as usize;
    let index_at = |x: u32| -> usize {
        let mut idx = 0usize;
        for half in 0..2 {
            let d = delays[half];
            if x >= d {
                let i = ((x - d) >> shift) as usize;
                if let Some(&v) = chunky[half].get(i) {
                    idx |= v as usize;
                }
            }
        }
        idx & mask
    };

    // Walk in shres units (each framebuffer pixel is one hires pixel = 2 shres units),
    // over the part of the fetched line that falls between x0 and x1.
    let base = f.start * 4 - skew; // shres position of x = 0
    let mut first = (x0 * 4).saturating_sub(base) & !1;
    // A fetch resumed after a mid-line write (DMACON, BPLCON0, DDFSTOP...) carries on
    // the same shifter: until its first word comes out (the scroll delay), the earlier
    // fetch's last pixels still show, so nothing of its own is drawn there (drawing
    // colour 0 cut a gap as wide as the delay: Bubba 'n' Stix's sprite-reuse line).
    if resumed {
        first = first.max(d1.min(d2) & !1);
    }
    let last = (x1 * 4).saturating_sub(base).min(span);
    let general = |from: u32, to: u32, ham: &mut u32, out: &mut [u32], pf: &mut [u8]| {
        let mut x = from;
        while x < to {
            let x2 = (base + x) / 2; // hires position
            let lores = x2 / 2;
            let idx = index_at(x);
            let mut color = color_of(idx, ham);
            let mut pf_bits = idx as u8;
            if res == 1 {
                // Two super-hires pixels share one framebuffer pixel: average them.
                let idx2 = index_at(x + 1);
                let c2 = color_of(idx2, ham);
                color = ((color & 0xFEFEFE) >> 1) + ((c2 & 0xFEFEFE) >> 1);
                pf_bits |= idx2 as u8;
            }
            x += 2;
            if lores < hstart || lores >= hstop || lores < FB_HSTART {
                continue;
            }
            let ox = (x2 - FB_HSTART * 2) as usize;
            if ox < out.len() {
                out[ox] = color;
                pf[ox] = pf_bits;
            }
        }
    };
    if hamm || dpf || res == 1 {
        general(first, last, ham, out, pf);
        return;
    }
    // Plain colours at lores or hires (most screens): the stretch where every pixel is
    // inside the window and the frame and both halves have data is drawn by a tight
    // loop; its edges go through the general one above.
    let n = npix as i64 * res as i64;
    let b = base as i64;
    let lo = [
        first as i64,
        d1 as i64,
        d2 as i64,
        4 * hstart.max(FB_HSTART) as i64 - b,
    ]
    .into_iter()
    .max()
    .unwrap_or(0);
    let lo = (lo + 1) & !1; // the same parity as `first` (even)
    let hi = [
        last as i64,
        d1 as i64 + n,
        d2 as i64 + n,
        4 * hstop as i64 - b,
        (out.len() as i64 + 2 * FB_HSTART as i64) * 2 - b,
    ]
    .into_iter()
    .min()
    .unwrap_or(0);
    if lo >= hi {
        general(first, last, ham, out, pf);
        return;
    }
    let (lo, hi) = (lo as u32, hi as u32);
    general(first, lo, ham, out, pf);
    let (c0, c1) = (&chunky[0], &chunky[1]);
    let mut x = lo;
    while x < hi {
        let idx = (c0[((x - d1) >> shift) as usize] | c1[((x - d2) >> shift) as usize]) as usize & mask;
        let color = if ehb && idx >= 32 { (palette[idx - 32] >> 1) & 0x7F7F7F } else { palette[(idx ^ xor) & 255] };
        let ox = ((base + x) / 2 - FB_HSTART * 2) as usize;
        out[ox] = color;
        pf[ox] = idx as u8;
        x += 2;
    }
    general(x, last, ham, out, pf);
}

/// Draw one whole line with no mid-line register changes into `out` (FB_W pixels,
/// 0x00RRGGBB). `pf` receives the raw bitplane value of each pixel.
pub fn render_line(line: u32, s: LineSetup, out: &mut [u32], pf: &mut [u8]) {
    let (palette, dmacon, valid) = (s.palette, s.dmacon, s.diwhigh_valid);
    out.fill(palette[0]);
    pf.fill(0);
    let f = fetch_line(line, LineSetup { regs: s.regs, palette, chip: s.chip, dmacon, diwhigh_valid: valid });
    let mut ham = palette[0];
    let pieces: Vec<LineFetch> = f.into_iter().collect();
    draw_range(&pieces, s.regs, palette, dmacon, valid, 0, 0x400, &mut ham, out, pf);
}

#[cfg(test)]
mod tests {

    /// Words fetched per line in the wide AGA modes: units from DDFSTRT to DDFSTOP,
    /// rounded up, plus one.
    #[test]
    fn wide_fetch_unit_counts() {
        let mut regs = [0u16; 256];
        regs[0x08E >> 1] = 0x2C81;
        regs[0x090 >> 1] = 0x2CC1;
        regs[0x100 >> 1] = 0x4200;
        let units = |regs: &[u16; 256]| {
            let (_, _, _, _, _, unit, first, units) = super::fetch_plan(0x80, regs, 0x0300, false).unwrap();
            (unit, first, units)
        };
        // 4x, the recommended $38-$B8: 5 units of 64 pixels = 320.
        regs[0x092 >> 1] = 0x38;
        regs[0x094 >> 1] = 0xB8;
        regs[0x1FC >> 1] = 3;
        assert_eq!(units(&regs), (32, 0x20, 5));
        // 2x, James Pond 2's $30-$C8: 11 units of 32 pixels (its modulo of -4 makes the
        // 44 fetched bytes step 40 bytes down the bitmap).
        regs[0x092 >> 1] = 0x30;
        regs[0x094 >> 1] = 0xC8;
        regs[0x1FC >> 1] = 0xD;
        assert_eq!(units(&regs), (16, 0x30, 11));
    }

    /// A WAIT with the blitter-finished bit clear also waits for the blitter; with the
    /// bit set (BFD) it doesn't.
    #[test]
    fn copper_waits_for_the_blitter() {
        struct B {
            list: Vec<u16>,
            done: u32,
            writes: Vec<u32>,
        }
        impl CopperBus for B {
            fn copper_read(&self, addr: u32) -> u16 {
                self.list.get(addr as usize / 2).copied().unwrap_or(0xFFFF)
            }
            fn copper_write(&mut self, _: u32, _: u16, h: u32) -> Option<u32> {
                self.writes.push(h);
                None
            }
            fn blitter_done_h(&self) -> u32 {
                self.done
            }
        }
        for (second, expect_after) in [(0x7FFE, 0x60), (0xFFFE, 0x00)] {
            let mut b = B { list: vec![0x8001, second, 0x0180, 0x0000, 0xFFFF, 0xFFFE], done: 0x60, writes: Vec::new() };
            let mut c = Copper::default();
            c.jump(0);
            c.run_line(0x80, false, &mut b, &mut []);
            assert!(b.writes[0] >= expect_after && (expect_after > 0 || b.writes[0] < 0x20), "{second:04X}: {:?}", b.writes);
        }
        // Still busy at the end of the line: nothing happens on this line.
        let mut b = B { list: vec![0x8001, 0x7FFE, 0x0180, 0x0000], done: 0x200, writes: Vec::new() };
        let mut c = Copper::default();
        c.jump(0);
        c.run_line(0x80, false, &mut b, &mut []);
        assert!(b.writes.is_empty());
    }

    /// Lores bitplanes on the standard $38-$D0 fetch (20 units): planes 5-8 take even
    /// slots, so 4 planes leave the copper alone and 8 planes take 4 of every 8 colour
    /// clocks; AGA 4x fetch takes the same 4 slots per 32 colour clocks.
    #[test]
    fn bitplanes_take_copper_slots() {
        let mut regs = [0u16; 256];
        regs[0x092 >> 1] = 0x38;
        regs[0x094 >> 1] = 0xD0;
        regs[0x08E >> 1] = 0x2C81;
        regs[0x090 >> 1] = 0x2CC1;
        let mut busy = vec![false; 0x100];
        let count = |regs: &[u16; 256], busy: &mut Vec<bool>| {
            super::bitplane_busy(0x80, regs, 0x0300, false, busy);
            busy.iter().filter(|&&b| b).count()
        };
        regs[0x100 >> 1] = 0x4200;
        assert_eq!(count(&regs, &mut busy), 0);
        regs[0x100 >> 1] = 0x0210; // 8 planes
        assert_eq!(count(&regs, &mut busy), 20 * 4);
        regs[0x094 >> 1] = 0xB8;
        regs[0x1FC >> 1] = 3;
        assert_eq!(count(&regs, &mut busy), 5 * 4);
        // A copper MOVE run: 57 per line free, fewer with the slots taken.
        let mut c = Copper::default();
        struct B;
        impl CopperBus for B {
            fn copper_read(&self, _: u32) -> u16 {
                0x0180
            }
            fn copper_write(&mut self, _: u32, _: u16, _: u32) -> Option<u32> {
                None
            }
        }
        let moves = |c: &mut Copper, busy: &[bool]| {
            c.jump(0);
            c.run_line(0x80, false, &mut B, &mut busy.to_vec());
            c.pc / 4
        };
        assert_eq!(moves(&mut c, &[]), 57);
        regs[0x1FC >> 1] = 0;
        regs[0x094 >> 1] = 0xD0;
        super::bitplane_busy(0x80, &regs, 0x0300, false, &mut busy);
        // 8 lores planes take every even slot from $38 to $D7: the copper only runs
        // outside the fetch (14 MOVEs before it, 3 after).
        assert_eq!(moves(&mut c, &busy), 17);
    }
    use super::*;

    struct TestBus<'a> {
        chip: &'a [u8],
        line: u32,
        writes: Vec<(u32, u32, u16)>,
    }
    impl CopperBus for TestBus<'_> {
        fn copper_read(&self, addr: u32) -> u16 {
            chip_word(self.chip, addr)
        }
        fn copper_write(&mut self, reg: u32, value: u16, _hpos: u32) -> Option<u32> {
            self.writes.push((self.line, reg, value));
            None
        }
    }

    #[test]
    fn copper_wait_move_and_end() {
        let mut chip = vec![0u8; 0x1000];
        let list: [u16; 8] = [0x0180, 0x0F00, 0x2C07, 0xFFFE, 0x0180, 0x00F0, 0xFFFF, 0xFFFE];
        for (i, w) in list.iter().enumerate() {
            chip[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&w.to_be_bytes());
        }
        let mut c = Copper::default();
        c.jump(0x100);
        let mut bus = TestBus { chip: &chip, line: 0, writes: Vec::new() };
        for line in 0..0x30 {
            bus.line = line;
            c.run_line(line, false, &mut bus, &mut []);
        }
        assert_eq!(bus.writes, vec![(0, 0x180, 0x0F00), (0x2C, 0x180, 0x00F0)]);
    }

    /// A restart while copper DMA is off runs nothing and keeps which list it is for,
    /// so the address can be read when DMA is back.
    #[test]
    fn strobed_copper_waits_for_its_address() {
        let chip = vec![0u8; 0x1000];
        let mut c = Copper::default();
        c.jump(0x100);
        c.strobe(1);
        assert_eq!(c.strobed(), Some(1));
        let mut bus = TestBus { chip: &chip, line: 0, writes: Vec::new() };
        c.run_line(0, false, &mut bus, &mut []);
        assert!(bus.writes.is_empty());
        c.jump(0x200);
        assert_eq!(c.strobed(), None);
    }

    #[test]
    fn copper_pal_wrap_after_line_255() {
        // $FFDF, and $FFD9 (Alien Breed 2's split for its bottom panel at line $121).
        for first in [0xFFDF, 0xFFD9] {
            let mut chip = vec![0u8; 0x1000];
            let list: [u16; 6] = [first, 0xFFFE, 0x2C07, 0xFFFE, 0x0180, 0x0123];
            for (i, w) in list.iter().enumerate() {
                chip[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&w.to_be_bytes());
            }
            let mut c = Copper::default();
            c.jump(0x100);
            let mut bus = TestBus { chip: &chip, line: 0, writes: Vec::new() };
            for line in 0..313 {
                bus.line = line;
                c.run_line(line, false, &mut bus, &mut []);
            }
            assert_eq!(bus.writes.first().map(|w| w.0), Some(256 + 0x2C), "{first:04X}");
        }
    }

    #[test]
    fn copper_wait_mid_line_stays_on_its_line() {
        let mut chip = vec![0u8; 0x1000];
        let list: [u16; 6] = [0xFFC1, 0xFFFE, 0x2C07, 0xFFFE, 0x0180, 0x0123];
        for (i, w) in list.iter().enumerate() {
            chip[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&w.to_be_bytes());
        }
        let mut c = Copper::default();
        c.jump(0x100);
        let mut bus = TestBus { chip: &chip, line: 0, writes: Vec::new() };
        for line in 0..313 {
            bus.line = line;
            c.run_line(line, false, &mut bus, &mut []);
        }
        // Released on line 255 with time to spare: the next WAIT ($2C) is already
        // satisfied there.
        assert_eq!(bus.writes.first().map(|w| w.0), Some(255));
    }

    #[test]
    fn copper_wait_read_after_the_line_ended_is_compared_on_the_next() {
        // Superfrog: WAIT $FF7F, 17 MOVEs (sprite set-up) slowed by five lores planes,
        // then WAIT $FFDF and a MOVE that must not happen on line 255 or 256: the copper
        // only gets to that WAIT once line 255 is over, and line 0 never reaches $FF.
        let mut list: Vec<u16> = vec![0xFF7F, 0xFFFE];
        for _ in 0..17 {
            list.extend_from_slice(&[0x0182, 0x0111]);
        }
        list.extend_from_slice(&[0xFFDF, 0xFFFE, 0x0180, 0x0F00, 0xFFFF, 0xFFFE]);
        let mut chip = vec![0u8; 0x1000];
        for (i, w) in list.iter().enumerate() {
            chip[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&w.to_be_bytes());
        }
        let mut c = Copper::default();
        c.jump(0x100);
        let mut bus = TestBus { chip: &chip, line: 0, writes: Vec::new() };
        // Five lores planes from DDFSTRT $28: plane 5 takes offset 6 of each group of 8.
        let mut busy = vec![false; 0xE4];
        for x in (0x28..0xE0).filter(|x| (x - 0x28) % 8 == 6) {
            busy[x] = true;
        }
        for line in 0..=256 {
            bus.line = line;
            c.run_line(line, false, &mut bus, &mut busy);
        }
        assert_eq!(bus.writes.iter().filter(|w| w.1 == 0x182).count(), 17);
        assert!(!bus.writes.iter().any(|w| w.1 == 0x180), "{:?}", bus.writes.last());
    }

    /// Positions of the copper's writes on one line, for a list run under a lores
    /// fetch of `planes` planes from DDFSTRT $38 to $D0.
    fn write_positions(list: &[u16], planes: usize) -> Vec<u32> {
        struct PosBus<'a> {
            chip: &'a [u8],
            at: Vec<u32>,
        }
        impl CopperBus for PosBus<'_> {
            fn copper_read(&self, addr: u32) -> u16 {
                chip_word(self.chip, addr)
            }
            fn copper_write(&mut self, _reg: u32, _value: u16, hpos: u32) -> Option<u32> {
                self.at.push(hpos);
                None
            }
        }
        let mut chip = vec![0u8; 0x1000];
        for (i, w) in list.iter().enumerate() {
            chip[0x100 + 2 * i..0x102 + 2 * i].copy_from_slice(&w.to_be_bytes());
        }
        // Lores fetch order: plane n's word at this offset of each group of 8.
        const LORES: [u32; 8] = [7, 3, 5, 1, 6, 2, 4, 0];
        let mut busy = vec![false; 0xE4];
        for x in 0x38..0xD8u32 {
            if LORES[..planes].contains(&((x - 0x38) % 8)) {
                let x = x as usize;
                busy[x] = true;
            }
        }
        let mut c = Copper::default();
        c.jump(0x100);
        let mut bus = PosBus { chip: &chip, at: Vec::new() };
        c.run_line(0x40, false, &mut bus, &mut busy);
        bus.at
    }

    #[test]
    fn copper_wake_waits_for_a_free_slot() {
        // Lionheart splits COLOR00 at the display window's edges with WAITs at $48/$D4 on
        // its 5-plane lines and $44/$D0 on its 6-plane ones: the writes land together.
        let five = write_positions(&[0x4049, 0xFFFE, 0x0180, 0x0123, 0x40D5, 0xFFFE, 0x0180, 0, 0xFFFF, 0xFFFE], 5);
        let six = write_positions(&[0x4045, 0xFFFE, 0x0180, 0x0123, 0x40D1, 0xFFFE, 0x0180, 0, 0xFFFF, 0xFFFE], 6);
        assert_eq!(five, six);
        // With no bitplanes in the way the timing is unchanged: a write 6 clocks after
        // its WAIT.
        assert_eq!(write_positions(&[0x4049, 0xFFFE, 0x0180, 0x0123, 0xFFFF, 0xFFFE], 0), vec![0x4E]);
    }

    #[test]
    fn aga_palette_loct() {
        let mut p = [0u32; 256];
        write_color(&mut p, 0x2000, 1, 0x0F80); // bank 1, colour 33
        assert_eq!(p[33], 0xFF8800);
        write_color(&mut p, 0x2200, 1, 0x0123); // low nibbles
        assert_eq!(p[33], 0xF18203);
    }

    /// Render one lores line with plane 0 at $200 and plane 1 at $300 (first pixel set in
    /// each) and return the framebuffer x of the first pixel holding each plane's bit.
    fn first_pixels(bplcon0: u16, bplcon1: u16) -> (usize, usize) {
        first_pixels_fm(bplcon0, bplcon1, 0, 0x38)
    }

    fn first_pixels_fm(bplcon0: u16, bplcon1: u16, fmode: u16, ddfstrt: u16) -> (usize, usize) {
        let mut chip = vec![0u8; 0x1000];
        chip[0x200] = 0x80;
        chip[0x300] = 0x80;
        let mut regs = [0u16; 256];
        let set = |r: &mut [u16; 256], o: u32, v: u16| r[(o >> 1) as usize] = v;
        set(&mut regs, 0x100, bplcon0);
        set(&mut regs, 0x102, bplcon1);
        set(&mut regs, 0x1FC, fmode);
        set(&mut regs, 0x08E, 0x2C71);
        set(&mut regs, 0x090, 0x2CC1);
        set(&mut regs, 0x092, ddfstrt);
        set(&mut regs, 0x094, 0x00D0);
        set(&mut regs, 0x0E2, 0x0200);
        set(&mut regs, 0x0E6, 0x0300);
        let pal = [0u32; 256];
        let mut out = vec![0u32; FB_W];
        let mut pf = vec![0u8; FB_W];
        render_line(0x40, LineSetup { regs: &mut regs, palette: &pal, chip: &chip, dmacon: 0x0300, diwhigh_valid: false }, &mut out, &mut pf);
        let find = |bit: u8| pf.iter().position(|&m| m & bit != 0).unwrap();
        (find(1), find(2))
    }

    /// Plane 1's pointer after a lores fetch from $38 to $D0 (20 words, modulo 4) from
    /// $1000, with DDFSTOP rewritten as `stop` at copper position `h` along the way (as
    /// the machine does it: the fetch stopped there and resumed with the new value).
    fn pointer_after_ddfstop(h: u32, stop: u16) -> u32 {
        let chip = vec![0u8; 0x2000];
        let mut regs = [0u16; 256];
        let set = |r: &mut [u16; 256], o: u32, v: u16| r[(o >> 1) as usize] = v;
        set(&mut regs, 0x100, 0x1200);
        set(&mut regs, 0x08E, 0x2C81);
        set(&mut regs, 0x090, 0x2CC1);
        set(&mut regs, 0x092, 0x0038);
        set(&mut regs, 0x094, 0x00D0);
        set(&mut regs, 0x108, 4);
        set(&mut regs, 0x0E2, 0x1000);
        let pal = [0u32; 256];
        let mut f = fetch_line(0x40, LineSetup { regs: &mut regs, palette: &pal, chip: &chip, dmacon: 0x0300, diwhigh_valid: false }).unwrap();
        if f.active_at(h) {
            f.stop(h, &mut regs);
            set(&mut regs, 0x094, stop);
            resume_fetch(0x40, h, Some(&f), LineSetup { regs: &mut regs, palette: &pal, chip: &chip, dmacon: 0x0300, diwhigh_valid: false });
        }
        (regs[0x0E0 >> 1] as u32) << 16 | regs[0x0E2 >> 1] as u32
    }

    #[test]
    fn ddfstop_moved_inside_the_fetch() {
        assert_eq!(pointer_after_ddfstop(0xCE, 0xD0), 0x1000 + 40 + 4);
        // Lionheart's water: DDFSTOP $C8 just before the beam gets there, a word less;
        // $D8 a word more.
        assert_eq!(pointer_after_ddfstop(0xC6, 0xC8), 0x1000 + 38 + 4);
        assert_eq!(pointer_after_ddfstop(0xCC, 0xD8), 0x1000 + 42 + 4);
        // Back to $D0 once the shortened fetch is over: nothing more.
        assert_eq!(pointer_after_ddfstop(0xD2, 0xD0), 0x1000 + 40 + 4);
    }

    #[test]
    fn hires_scroll_wraps_at_8_lores_pixels() {
        // The shifter holds 16 hires pixels at 1x: a delay of 10 acts as 2 (Apidya's
        // panels), while lores keeps the whole 0-15.
        assert_eq!(first_pixels(0xA200, 0x00AA), first_pixels(0xA200, 0x0022));
        assert_ne!(first_pixels(0x2200, 0x00AA), first_pixels(0x2200, 0x0022));
    }

    #[test]
    fn odd_and_even_planes_scroll_independently() {
        let (a, b) = first_pixels(0x2200, 0x0000);
        assert_eq!(a, b);
        // PF2 (even planes) delayed by 3 lores pixels = 6 framebuffer pixels, in both
        // dual- and single-playfield mode.
        assert_eq!(first_pixels(0x2600, 0x0030), (a, a + 6));
        assert_eq!(first_pixels(0x2200, 0x0030), (a, a + 6));
        assert_eq!(first_pixels(0x2600, 0x0005), (a + 10, a));
        // AGA coarse bits: PF1 bit 10 = 16 lores pixels, beyond what a 1x fetch holds
        // (ignored there), counted from 2x fetch on; bit 11 (32) only at 4x.
        assert_eq!(first_pixels(0x2600, 0x0400), (a, a));
        let (a2, _) = first_pixels_fm(0x2600, 0x0000, 1, 0x30);
        // At 2x, $30 shows as $38 does (the same unit is fetched): 16 pixels of delay
        // wraps to 16 left of none, so 0-31 all fall before a window at $91 (Soccer Kid,
        // James Pond 2).
        assert_eq!(a2, first_pixels_fm(0x2600, 0x0000, 1, 0x38).0);
        assert_eq!(first_pixels_fm(0x2600, 0x000F, 1, 0x30).0, a2 + 30);
        assert_eq!(first_pixels_fm(0x2600, 0x0400, 1, 0x30).0, a2 - 32);
        assert_eq!(first_pixels_fm(0x2600, 0x0800, 1, 0x30).0, a2);
        // On the grid ($38, $18 + a whole unit) the delay just moves the picture right:
        // 16 at 2x, 48 at 4x (32 and 96 framebuffer pixels).
        let (s0, _) = first_pixels_fm(0x2600, 0x0000, 1, 0x38);
        assert_eq!(first_pixels_fm(0x2600, 0x0400, 1, 0x38).0, s0 + 32);
        let (q0, _) = first_pixels_fm(0x2600, 0x0000, 3, 0x38);
        assert_eq!(q0, s0, "no delay: $81 at every width");
        assert_eq!(first_pixels_fm(0x2600, 0x0C00, 3, 0x38).0, q0 + 96);
        // Half a 4x unit past it ($48, Banshee): no delay lands at $C1 (64 to the right
        // of $81: the delay's first half follows its second), and its 32.5 at $A1.5,
        // covering the window from $C1 with its 320 pixels.
        let (b0, _) = first_pixels_fm(0x2600, 0x0000, 3, 0x48);
        assert_eq!(b0, q0 + 128, "no delay: $C1, 32 lores pixels right of $A1");
        assert_eq!(first_pixels_fm(0x2600, 0x0A00, 3, 0x48).0, b0 - 63, "32.5: 31.5 left of no delay");
        // AGA fine bits: PF1 bits 8-9 = 2/4 lores pixel = 1 framebuffer pixel.
        assert_eq!(first_pixels(0x2600, 0x0200), (a + 1, a));
        // Half a unit past the grid at 1x ($34, Bubble and Squeak): the delay wraps
        // between 7 and 8, so 7 then 8 with the pointers a word back moves the picture
        // one pixel on (its 16 less 15), and no delay shows as at $38.
        let h0 = first_pixels_fm(0x2600, 0x0000, 0, 0x38).0;
        assert_eq!(first_pixels_fm(0x2600, 0x0000, 0, 0x34).0, h0);
        assert_eq!(first_pixels_fm(0x2600, 0x0007, 0, 0x34).0, h0 + 14);
        assert_eq!(first_pixels_fm(0x2600, 0x0008, 0, 0x34).0, h0 - 16, "8: DDFSTRT's own position");
        assert_eq!(first_pixels_fm(0x2600, 0x000F, 0, 0x34).0, h0 - 2);
    }

    #[test]
    fn lores_line_renders_at_diw() {
        let mut chip = vec![0u8; 0x1000];
        chip[0x200] = 0x80; // first pixel of plane 0 set
        let mut regs = [0u16; 256];
        let set = |r: &mut [u16; 256], o: u32, v: u16| r[(o >> 1) as usize] = v;
        set(&mut regs, 0x100, 0x1200); // 1 plane, colour
        set(&mut regs, 0x08E, 0x2C81);
        set(&mut regs, 0x090, 0x2CC1);
        set(&mut regs, 0x092, 0x0038);
        set(&mut regs, 0x094, 0x00D0);
        set(&mut regs, 0x0E2, 0x0200);
        let mut pal = [0u32; 256];
        pal[1] = 0xFFFFFF;
        let mut out = vec![0u32; FB_W];
        let mut pf = vec![0u8; FB_W];
        render_line(0x40, LineSetup { regs: &mut regs, palette: &pal, chip: &chip, dmacon: 0x0300, diwhigh_valid: false }, &mut out, &mut pf);
        assert_eq!(pf[((0x81 - FB_HSTART) * 2) as usize], 1);
        let x = ((0x81 - FB_HSTART) * 2) as usize;
        assert_eq!(&out[x..x + 2], &[0xFFFFFF, 0xFFFFFF]);
        assert_eq!(out[x + 2], 0);
        assert_eq!(out[x - 1], 0);
        // Pointer advanced by 20 words.
        assert_eq!(regs[0x0E2 >> 1], 0x0200 + 40);
    }
}

// ---------------------------------------------------------------------- sprites

/// First line on which sprite DMA fetches control words (end of vertical blank).
const SPRITE_DMA_START: u32 = 25;
/// Horizontal position (colour clocks) of sprite 0's DMA slot; sprite n's is 4n later.
pub const SPRITE_SLOT_HPOS: u32 = 0x15;

/// One sprite channel, modelled the way the hardware works: SPRxPOS/SPRxCTL/SPRxDATA/
/// SPRxDATB are registers that DMA, the copper or the CPU can write. Writing CTL disarms
/// the sprite, writing DATA arms it, and an armed sprite shows its DATA/DATB on every
/// line until it is disarmed. DMA simply writes those registers at the right lines.
#[derive(Clone, Copy, Debug, Default)]
struct Sprite {
    pos: u16,
    ctl: u16,
    data: u64,
    datb: u64,
    /// Width in pixels of `data`/`datb` (16, 32 or 64).
    width: u32,
    armed: bool,
    /// DMA is between VSTART and VSTOP, fetching data each line.
    dma_active: bool,
}

impl Sprite {
    fn vstart(&self) -> u32 {
        (self.pos >> 8) as u32 | ((self.ctl as u32 & 4) << 6) | ((self.ctl as u32 & 0x40) << 3)
    }
    fn vstop(&self) -> u32 {
        (self.ctl >> 8) as u32 | ((self.ctl as u32 & 2) << 7) | ((self.ctl as u32 & 0x20) << 4)
    }
    fn hstart(&self) -> u32 {
        ((self.pos & 0xFF) as u32) << 1 | (self.ctl & 1) as u32
    }
    /// AGA's finer position bits, in shres units (quarter lores pixels): SPRxCTL bit 4
    /// is SH1 (half a lores pixel), bit 3 SH0 (a quarter).
    fn hfine(&self) -> u32 {
        ((self.ctl >> 3) & 3) as u32
    }
}

/// Width of one sprite pixel in shres units (quarter lores pixels): BPLCON3 SPRES
/// picks lores, hires or super-hires; left at 0 it's lores, or hires on a super-hires
/// screen, as on ECS.
pub fn sprite_pixel(regs: &[u16; 256]) -> u32 {
    match (rr(regs, 0x106) >> 6) & 3 {
        2 => 2,
        3 => 1,
        1 => 4,
        _ if rr(regs, 0x100) & 0x40 != 0 => 2,
        _ => 4,
    }
}

/// One sprite's data for the current line.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpriteLine {
    pub visible: bool,
    /// Start position in lores pixels, and the finer part in quarters of one.
    pub hstart: u32,
    pub hfine: u32,
    /// Pixels (16, 32 or 64), plane A and plane B, most significant bit first.
    pub width: u32,
    pub a: u64,
    pub b: u64,
    pub attach: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Sprites {
    spr: [Sprite; 8],
    /// Control words still to be fetched for this frame (bit per sprite).
    need_control: u8,
    /// Sprite images shown on the current line: (sprite number, image). A sprite the
    /// copper moves along the line appears more than once.
    pub shots: Vec<(usize, SpriteLine)>,
    /// Scratch line for collision detection, kept between lines (all zero when idle).
    clx_buf: Vec<u8>,
}

fn read_wide(chip: &[u8], addr: u32, words: u32) -> u64 {
    let mut v = 0u64;
    for i in 0..words {
        v = v << 16 | chip_word(chip, addr + 2 * i) as u64;
    }
    v
}

impl Sprites {
    pub fn vblank(&mut self, dma_on: bool) {
        self.need_control = 0xFF;
        for s in self.spr.iter_mut() {
            s.dma_active = false;
            if dma_on {
                s.armed = false;
            }
        }
    }

    /// A write to SPRxPOS/CTL/DATA/DATB ($140-$17E) by the CPU or the copper.
    pub fn write(&mut self, off: u32, v: u16) {
        if !(0x140..0x180).contains(&off) {
            return;
        }
        let s = &mut self.spr[((off - 0x140) / 8) as usize];
        match off & 6 {
            0 => s.pos = v,
            2 => {
                s.ctl = v;
                s.armed = false;
            }
            4 => {
                s.data = v as u64;
                s.width = 16;
                s.armed = true;
            }
            _ => {
                s.datb = v as u64;
                s.width = 16;
            }
        }
    }

    /// Run sprite DMA for `line` (advancing SPRxPT in `regs`) and work out what each
    /// sprite shows on it.
    pub fn dma_line(&mut self, line: u32, regs: &mut [u16; 256], chip: &[u8], dmacon: u16) {
        for n in 0..8 {
            self.dma_sprite(n, line, regs, chip, dmacon);
        }
        self.new_line();
    }

    /// Start of a line's sprite images (after the DMA of all eight sprites).
    pub fn new_line(&mut self) {
        self.shots.clear();
    }

    /// Sprite `n`'s DMA slot on `line`: the hardware gives each sprite its own slot, at
    /// position SPRITE_SLOT_HPOS + 4n, so a copper write to a sprite pointer earlier on
    /// the same line (a list reloading sprites as it goes) is seen by the later sprites.
    pub fn dma_sprite(&mut self, n: usize, line: u32, regs: &mut [u16; 256], chip: &[u8], dmacon: u16) {
        if dmacon & 0x220 == 0x220 && line >= SPRITE_DMA_START {
            let fw = match (rr(regs, 0x1FC) >> 2) & 3 {
                0 => 1,
                3 => 4,
                _ => 2,
            };
            {
                let hi = 0x120 + 4 * n as u32;
                let mut ptr = ((rr(regs, hi) as u32) << 16 | rr(regs, hi + 2) as u32) & 0x1F_FFFE;
                let s = &mut self.spr[n];
                let fetch_control = |s: &mut Sprite, ptr: &mut u32| {
                    s.pos = chip_word(chip, *ptr);
                    s.ctl = chip_word(chip, *ptr + 2 * fw);
                    s.armed = false;
                    *ptr = ptr.wrapping_add(4 * fw) & 0x1F_FFFE;
                };
                if self.need_control & (1 << n) != 0 {
                    self.need_control &= !(1 << n);
                    fetch_control(s, &mut ptr);
                } else if s.dma_active && line == s.vstop() {
                    s.dma_active = false;
                    fetch_control(s, &mut ptr);
                }
                if !s.dma_active && line == s.vstart() && s.vstart() != s.vstop() {
                    s.dma_active = true;
                }
                if s.dma_active {
                    s.data = read_wide(chip, ptr, fw);
                    s.datb = read_wide(chip, ptr + 2 * fw, fw);
                    s.width = 16 * fw;
                    s.armed = true;
                    ptr = ptr.wrapping_add(4 * fw) & 0x1F_FFFE;
                }
                regs[(hi >> 1) as usize] = (ptr >> 16) as u16;
                regs[((hi + 2) >> 1) as usize] = ptr as u16;
            }
        }
    }

    /// The beam passes lores positions x0..x1 with the sprite registers as they are now:
    /// every armed sprite whose start position is in that stretch is shown.
    pub fn shots_in(&mut self, x0: u32, x1: u32) {
        for (n, s) in self.spr.iter().enumerate() {
            let h = s.hstart();
            if s.armed && h >= x0 && h < x1 {
                let l = SpriteLine { visible: true, hstart: h, hfine: s.hfine(), width: s.width.max(16), a: s.data, b: s.datb, attach: s.ctl & 0x80 != 0 };
                self.shots.push((n, l));
            }
        }
    }

    /// Draw this line's sprites over `out`, honouring playfield priority (`pf`: bit 0 set
    /// where playfield 1 / the single playfield has a non-zero pixel, bit 1 for playfield 2)
    /// and the horizontal display window. Returns the span of framebuffer pixels the
    /// sprites coloured, if any.
    pub fn draw(&self, regs: &[u16; 256], palette: &[u32; 256], diw_h: (u32, u32), out: &mut [u32], pf: &[u8]) -> Option<(u32, u32)> {
        let partner_of = |n: usize, h: u32| self.shots.iter().find(|(m, l)| *m == n && l.hstart == h).map(|(_, l)| *l);
        // Lower-numbered sprites have priority: draw them last (a stable order, as a
        // sprite the copper moves along the line keeps its images' order).
        let mut order: [usize; 32] = [0; 32];
        let count = self.shots.len().min(32);
        if self.shots.len() > 32 {
            let mut v: Vec<&(usize, SpriteLine)> = self.shots.iter().collect();
            v.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            return self.draw_shots(v.into_iter().copied(), regs, palette, diw_h, out, pf, partner_of);
        }
        for (i, o) in order.iter_mut().enumerate().take(count) {
            *o = i;
        }
        order[..count].sort_by_key(|&i| std::cmp::Reverse(self.shots[i].0));
        self.draw_shots(order[..count].iter().map(|&i| self.shots[i]), regs, palette, diw_h, out, pf, partner_of)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_shots(
        &self,
        order: impl Iterator<Item = (usize, SpriteLine)>,
        regs: &[u16; 256],
        palette: &[u32; 256],
        diw_h: (u32, u32),
        out: &mut [u32],
        pf: &[u8],
        partner_of: impl Fn(usize, u32) -> Option<SpriteLine>,
    ) -> Option<(u32, u32)> {
        let mut span: Option<(u32, u32)> = None;
        let bplcon0 = rr(regs, 0x100);
        let bplcon2 = rr(regs, 0x104);
        let bplcon4 = rr(regs, 0x10C);
        let dpf = bplcon0 & 0x400 != 0;
        let pf1p = (bplcon2 & 7) as usize;
        let pf2p = ((bplcon2 >> 3) & 7) as usize;
        let even_base = ((bplcon4 >> 4) & 0xF) as usize * 16;
        let odd_base = (bplcon4 & 0xF) as usize * 16;
        for (n, l) in order {
            // An odd sprite attached to its even partner is drawn together with it.
            if n & 1 == 1 && l.attach && partner_of(n - 1, l.hstart).is_some() {
                continue;
            }
            let partner = if n & 1 == 0 { partner_of(n + 1, l.hstart).filter(|p| p.attach) } else { None };
            let pair = n / 2;
            let px = sprite_pixel(regs);
            // Only pixels with a bit set in either sprite of the pair can show.
            let mut set = l.a | l.b | partner.map_or(0, |p| p.a | p.b);
            if l.width < 64 {
                set &= (1u64 << l.width) - 1;
            }
            while set != 0 {
                let shift = 63 - set.leading_zeros();
                set &= !(1u64 << shift);
                let i = l.width - 1 - shift;
                let bit = |v: u64| ((v >> (l.width - 1 - i)) & 1) as usize;
                let c = bit(l.a) | bit(l.b) << 1;
                let (color_idx, opaque) = match partner {
                    Some(p) => {
                        let idx = c | (bit(p.a) << 2) | (bit(p.b) << 3);
                        (odd_base + idx, idx != 0)
                    }
                    None => {
                        let base = if n & 1 == 0 { even_base } else { odd_base };
                        (base + 4 * pair + c, c != 0)
                    }
                };
                if !opaque {
                    continue;
                }
                for x in sprite_pixel_span(l, i, px, diw_h, out.len()) {
                    let raw = pf[x];
                    let m = if dpf {
                        (raw & 0x55 != 0) as u8 | ((raw & 0xAA != 0) as u8) << 1
                    } else {
                        (raw != 0) as u8
                    };
                    let hidden = if dpf {
                        (m & 1 != 0 && pair >= pf1p) || (m & 2 != 0 && pair >= pf2p)
                    } else {
                        m != 0 && pair >= pf2p
                    };
                    if !hidden {
                        out[x] = palette[color_idx & 255];
                        let x = x as u32;
                        span = Some(span.map_or((x, x + 1), |(a, b)| (a.min(x), b.max(x + 1))));
                    }
                }
            }
        }
        span
    }
}

impl Sprites {
    /// Collision bits (CLXDAT layout, without bit 15) produced by this line. `have` are
    /// the bits CLXDAT already holds: those can't change, so the work for them is skipped
    /// (a line usually adds nothing new, and most games never read CLXDAT at all).
    pub fn collisions(&mut self, regs: &[u16; 256], diw_h: (u32, u32), pf: &[u8], sprites_on: bool, have: u16) -> u16 {
        let clxcon = rr(regs, 0x098);
        let clxcon2 = rr(regs, 0x10E);
        // Plane enables/match values for planes 1..8 (bit p-1).
        let en = ((clxcon >> 6) & 0x3F) as u8 | ((clxcon2 >> 6) as u8 & 3) << 6;
        let mv = (clxcon & 0x3F) as u8 | (clxcon2 as u8 & 3) << 6;
        let odd_mask = en & 0x55;
        let even_mask = en & 0xAA;
        let (dl, dr) = (
            (diw_h.0.max(FB_HSTART) - FB_HSTART) as usize * 2,
            ((diw_h.1.max(FB_HSTART) - FB_HSTART) as usize * 2).min(pf.len()),
        );
        let mut bits = 0u16;
        // Playfield 1 against playfield 2: both match somewhere on the line.
        if have & 1 == 0 && dl < dr && pf[dl..dr].iter().any(|&raw| (raw ^ mv) & en == 0) {
            bits |= 1;
        }
        if !sprites_on || have & 0x7FFE == 0x7FFE || self.shots.is_empty() {
            return bits;
        }
        // Sprite pixel mask per output pixel; odd sprites only count when ENSPx is set.
        let mut spr = std::mem::take(&mut self.clx_buf);
        spr.resize(pf.len(), 0);
        let (mut lo, mut hi) = (usize::MAX, 0);
        let px = sprite_pixel(regs);
        for &(n, l) in &self.shots {
            if n & 1 == 1 && clxcon & (0x1000 << (n / 2)) == 0 {
                continue;
            }
            for i in 0..l.width {
                let shift = l.width - 1 - i;
                if (l.a | l.b) >> shift & 1 == 0 {
                    continue;
                }
                let span = sprite_pixel_span(l, i, px, diw_h, spr.len());
                if span.is_empty() {
                    continue;
                }
                lo = lo.min(span.start);
                hi = hi.max(span.end);
                for x in span {
                    spr[x] |= 1 << (n / 2);
                }
            }
        }
        if lo < hi {
            for x in lo.max(dl)..hi.min(dr) {
                let g = spr[x];
                if g == 0 {
                    continue;
                }
                let raw = pf[x];
                let odd = (raw ^ mv) & odd_mask == 0;
                let even = (raw ^ mv) & even_mask == 0;
                for grp in 0..4 {
                    if g >> grp & 1 != 0 {
                        if odd {
                            bits |= 2 << grp;
                        }
                        if even {
                            bits |= 0x20 << grp;
                        }
                    }
                }
                if g & 3 == 3 { bits |= 1 << 9; }
                if g & 5 == 5 { bits |= 1 << 10; }
                if g & 9 == 9 { bits |= 1 << 11; }
                if g & 6 == 6 { bits |= 1 << 12; }
                if g & 10 == 10 { bits |= 1 << 13; }
                if g & 12 == 12 { bits |= 1 << 14; }
            }
            spr[lo..hi].fill(0);
        }
        self.clx_buf = spr;
        bits
    }
}

/// Framebuffer pixels (hires) covered by pixel `i` of a sprite line whose pixels are
/// `px` shres units wide, inside the display window and the frame.
fn sprite_pixel_span(l: SpriteLine, i: u32, px: u32, diw_h: (u32, u32), len: usize) -> std::ops::Range<usize> {
    // Sprites appear one lores pixel after their position.
    let s0 = ((l.hstart + 1) * 4 + l.hfine + i * px).max(diw_h.0 * 4).max(FB_HSTART * 4);
    let s1 = ((l.hstart + 1) * 4 + l.hfine + (i + 1) * px).min(diw_h.1 * 4);
    if s1 <= s0 {
        return 0..0;
    }
    // A pixel narrower than a framebuffer pixel still lands on the one it starts in.
    let x0 = ((s0 - FB_HSTART * 4) / 2) as usize;
    let x1 = (((s1 - FB_HSTART * 4) + 1) / 2) as usize;
    x0.min(len)..x1.min(len)
}

/// Horizontal display window (lores positions), as the renderer uses it.
pub fn diw_horizontal(regs: &[u16; 256], diwhigh_valid: bool) -> (u32, u32) {
    let diwstrt = rr(regs, 0x08E);
    let diwstop = rr(regs, 0x090);
    let diwhigh = rr(regs, 0x1E4);
    if diwhigh_valid {
        (
            (diwstrt & 0xFF) as u32 | (((diwhigh >> 5) & 1) as u32) << 8,
            (diwstop & 0xFF) as u32 | (((diwhigh >> 13) & 1) as u32) << 8,
        )
    } else {
        ((diwstrt & 0xFF) as u32, (diwstop & 0xFF) as u32 | 0x100)
    }
}

#[cfg(test)]
mod sprite_tests {
    use super::*;

    /// Each sprite fetches in its own slot, so a pointer the copper changes partway
    /// through the slots is used by the sprites after that point on the same line.
    #[test]
    fn sprite_pointer_changed_between_slots() {
        let mut chip = vec![0u8; 0x1000];
        // Sprite 1's two possible lists: an empty one at $100, a real one at $200.
        chip[0x200..0x204].copy_from_slice(&[0x40, 0x60, 0x50, 0x00]);
        let mut regs = [0u16; 256];
        regs[0x124 >> 1] = 0;
        regs[0x126 >> 1] = 0x100;
        let mut s = Sprites::default();
        s.vblank(true);
        s.dma_sprite(0, 0x30, &mut regs, &chip, 0x8220);
        // The copper rewrites SPR1PT after sprite 0's slot, before sprite 1's.
        regs[0x126 >> 1] = 0x200;
        s.dma_sprite(1, 0x30, &mut regs, &chip, 0x8220);
        assert_eq!((s.spr[1].vstart(), s.spr[1].vstop()), (0x40, 0x50), "control words read from the new list");
    }

    /// BPLCON3 SPRES: hires and super-hires sprites are narrower; SPRxCTL's SH1/SH0 bits
    /// place them in quarter-pixel steps.
    #[test]
    fn sprite_resolution_and_fine_position() {
        let l = SpriteLine { visible: true, hstart: 0x90, hfine: 0, width: 16, a: 0xFFFF, b: 0, attach: false };
        let span = |l: SpriteLine, px: u32, i: u32| sprite_pixel_span(l, i, px, (0x81, 0x1C1), FB_W);
        let x0 = ((0x91 - FB_HSTART) * 2) as usize;
        assert_eq!(span(l, 4, 0), x0..x0 + 2, "lores: two framebuffer pixels each");
        assert_eq!(span(l, 2, 15), x0 + 15..x0 + 16, "hires: one each");
        assert_eq!(span(l, 1, 15), x0 + 7..x0 + 8, "super-hires: half each");
        assert_eq!(span(SpriteLine { hfine: 2, ..l }, 2, 0), x0 + 1..x0 + 2, "SH1 moves half a lores pixel");
        let mut regs = [0u16; 256];
        regs[0x106 >> 1] = 0x00C0;
        assert_eq!(sprite_pixel(&regs), 1);
        regs[0x106 >> 1] = 0x0080;
        assert_eq!(sprite_pixel(&regs), 2);
        regs[0x106 >> 1] = 0;
        assert_eq!(sprite_pixel(&regs), 4);
    }

    fn put(chip: &mut [u8], a: u32, v: u16) {
        chip[a as usize] = (v >> 8) as u8;
        chip[a as usize + 1] = v as u8;
    }

    #[test]
    fn sprite_fetch_draw_and_collide() {
        let mut chip = vec![0u8; 0x20_0000];
        // Sprite 0 at hstart $90, vstart $40, vstop $42, colour 1 then 3.
        put(&mut chip, 0x1000, 0x4048);
        put(&mut chip, 0x1002, 0x4200);
        put(&mut chip, 0x1004, 0x8000); // line $40: leftmost pixel colour 1
        put(&mut chip, 0x1006, 0x0000);
        put(&mut chip, 0x1008, 0x8000); // line $41: colour 3
        put(&mut chip, 0x100A, 0x8000);
        let mut regs = [0u16; 256];
        regs[0x120 >> 1] = 0;
        regs[0x122 >> 1] = 0x1000;
        regs[0x10C >> 1] = 0x0011;
        regs[0x08E >> 1] = 0x2C81;
        regs[0x090 >> 1] = 0x2CC1;
        let mut spr = Sprites::default();
        spr.vblank(true);
        let mut pal = [0u32; 256];
        pal[17] = 0x111111;
        pal[19] = 0x333333;
        let diw = diw_horizontal(&regs, false);
        for line in 25..0x40 {
            spr.dma_line(line, &mut regs, &chip, 0x0220);
        }
        spr.dma_line(0x40, &mut regs, &chip, 0x0220);
        spr.shots_in(0, 0x400);
        let mut out = vec![0u32; FB_W];
        let pf = vec![0u8; FB_W];
        spr.draw(&regs, &pal, diw, &mut out, &pf);
        let x = ((0x91 - FB_HSTART) * 2) as usize;
        assert_eq!(out[x], 0x111111);
        assert_eq!(out[x + 2], 0);
        spr.dma_line(0x41, &mut regs, &chip, 0x0220);
        spr.shots_in(0, 0x400);
        spr.draw(&regs, &pal, diw, &mut out, &pf);
        assert_eq!(out[x], 0x333333);
        // Collision with playfield 1 (no planes enabled in CLXCON: always matches).
        let c = spr.collisions(&regs, diw, &pf, true, 0);
        assert_ne!(c & 0x2, 0);
        spr.dma_line(0x42, &mut regs, &chip, 0x0220);
        spr.shots_in(0, 0x400);
        assert!(spr.shots.is_empty());

        // Manual mode: the CPU/copper writes the registers directly; the sprite then shows
        // on every line until SPRxCTL is written.
        let mut m = Sprites::default();
        m.write(0x140, 0x0048);
        m.write(0x142, 0x0000);
        m.write(0x146, 0x0000);
        m.write(0x144, 0x8000);
        for line in [0x30, 0x80, 0x100] {
            m.dma_line(line, &mut regs.clone(), &chip, 0x0000);
            m.shots_in(0, 0x400);
            assert!(m.shots.len() == 1 && m.shots[0].1.hstart == 0x90, "line {line:X}");
        }
        m.write(0x142, 0x0000);
        m.dma_line(0x101, &mut regs.clone(), &chip, 0x0000);
        m.shots_in(0, 0x400);
        assert!(m.shots.is_empty());

        // Reused along the line: shown at $90, then moved to $C0 by a mid-line write.
        m.write(0x144, 0x8000);
        m.dma_line(0x102, &mut regs.clone(), &chip, 0x0000);
        m.shots_in(0, 0xA0);
        m.write(0x140, 0x0060);
        m.shots_in(0xA0, 0x400);
        let starts: Vec<u32> = m.shots.iter().map(|(_, l)| l.hstart).collect();
        assert_eq!(starts, [0x90, 0xC0]);
        // Pointer advanced past data to the next control words.
        assert_eq!(regs[0x122 >> 1], 0x1010);
    }
}

impl snap::Snap for CopState {
    fn save(&self, w: &mut snap::Writer) {
        match *self {
            CopState::Run => w.put(&0u8),
            CopState::Wait { vp, hp, ve, he, blit } => {
                w.put(&1u8);
                w.put(&(vp, hp, ve, he));
                w.put(&blit);
            }
            CopState::Stop => w.put(&2u8),
            CopState::Strobed(n) => {
                w.put(&3u8);
                w.put(&n);
            }
        }
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut k = 0u8;
        r.get(&mut k)?;
        *self = match k {
            0 => CopState::Run,
            1 => {
                let (mut p, mut blit) = ((0u8, 0u8, 0u8, 0u8), false);
                r.get(&mut p)?;
                r.get(&mut blit)?;
                CopState::Wait { vp: p.0, hp: p.1, ve: p.2, he: p.3, blit }
            }
            2 => CopState::Stop,
            3 => {
                let mut n = 1u8;
                r.get(&mut n)?;
                CopState::Strobed(n)
            }
            _ => return Err(snap::Error("snapshot is damaged (copper)".into())),
        };
        Ok(())
    }
}

snap::fields!(Copper { pc, state, used });
snap::fields!(Sprite { pos, ctl, data, datb, width, armed, dma_active });
snap::fields!(SpriteLine { visible, hstart, hfine, width, a, b, attach });
// clx_buf is scratch (all zero between lines).
snap::fields!(Sprites { spr, need_control, shots });
