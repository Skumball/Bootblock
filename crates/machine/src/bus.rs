//! A1200 with a generic 68030 memory map.
//!
//! | Range                     | Device                                             |
//! |---------------------------|----------------------------------------------------|
//! | $00000000-$001FFFFF       | 2 MB chip RAM (Kickstart overlaid at 0 while OVL=1) |
//! | $00200000-$009FFFFF       | 8 MB fast RAM (Zorro II Autoconfig, 32-bit timing) |
//! | $00BF0000-$00BFFFFF       | CIA-A (odd bytes, A12=0) / CIA-B (even bytes, A13=0)|
//! | $00DA0000, $00DE0000      | Gayle (ID and status registers; IDE port stub)     |
//! | $00DFF000-$00DFFFFF       | custom chip registers                              |
//! | $00E80000                 | Autoconfig space                                   |
//! | $00F80000-$00FFFFFF       | 512 KB Kickstart ROM                               |
//!
//! Timing: costs are in CPU clocks (8 per colour clock). Chip-bus accesses align to a
//! colour-clock boundary and take two colour clocks; the DMA slot table replaces this
//! placeholder in M2. CIA accesses synchronise to the E clock.

use std::collections::BTreeMap;

use chipset::cia::Cia;
use chipset::custom::Custom;
use chipset::gayle::{Access, Gayle};
use chipset::intc::bits;
use chipset::timing::{CPU_PER_CCK, CPU_PER_ECLOCK};
use m68030::Bus;

use crate::autoconfig::{Autoconfig, BoardKind, WriteResult};

pub const CHIP_SIZE: usize = 2 * 1024 * 1024;
pub const Z2_SIZE: usize = 8 * 1024 * 1024;
/// Where a copper write shows on screen, as lores position 2 * h + offset, h being the
/// position just after the MOVE's second read (two clocks behind the bus, see
/// Copper::run_line). A colour register is looked up at the display's very last stage,
/// so a new colour shows straight away, from 2 * (h - 4): games time colour splits to
/// the display window's edges this way (Shadow of the Beast's sky bands, Lionheart's on
/// both its 5- and 6-plane lines, start and end exactly on them). Other display
/// registers (BPLCON0's planes, scroll, priorities) act further up the pixel pipeline,
/// so their change reaches the screen later (Disposable Hero ends its title picture
/// mid-line by switching the planes off just after the last letters of its menu).
/// Registers that set up the bitplane fetch: pointers, BPLCON0/1, modulos, DDFSTRT/STOP.
fn bitplane_reg(reg: u32) -> bool {
    (0x0E0..0x100).contains(&reg) || matches!(reg, 0x092 | 0x094 | 0x100 | 0x102 | 0x108 | 0x10A)
}

fn copper_write_x(h: u32, reg: u32) -> u32 {
    if (0x180..0x1C0).contains(&reg) {
        (2 * h).saturating_sub(8)
    } else {
        2 * h + 4
    }
}

/// Marks a queued colour write that carries its BPLCON3 (see AmigaBus::apply_event).
const BANKED: u32 = 1 << 28;

/// Distinct addresses kept in the stub log.
pub const STUB_LOG_MAX: usize = 2000;

#[derive(Clone, Copy, Debug, Default)]
pub struct StubStat {
    pub count: u64,
    /// Last byte read or written.
    pub last: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Region {
    Unmapped,
    Chip,
    /// Reads from Kickstart, writes go to chip RAM.
    ChipOverlay,
    Kick,
    Cia,
    Custom,
    Gayle,
    Autoconfig,
    Z2Ram,
}

pub struct AmigaBus {
    pub chip: Vec<u8>,
    pub kick: Vec<u8>,
    pub z2: Vec<u8>,
    pub cia_a: Cia,
    pub cia_b: Cia,
    pub custom: Custom,
    pub gayle: Gayle,
    pub autoconfig: Autoconfig,
    /// When enabled, counts accesses to registers that are still stubs, keyed by
    /// ('R' or 'W', address). At most STUB_LOG_MAX distinct addresses are kept.
    pub stub_log: Option<BTreeMap<(char, u32), StubStat>>,
    /// Accesses not recorded because the stub log was full.
    pub stub_overflow: u64,
    /// Set when the guest's EmuQuit program runs (WHDLoad has exited back to AmigaOS).
    pub guest_exit: bool,
    /// Write watchpoint: [start, end). Hits are (address, byte, PC of the instruction).
    pub watch: Option<(u32, u32)>,
    pub watch_hits: Vec<(u32, u8, u32)>,
    /// Blits that changed the watch range: (PC of the starting write, BLTCON0, BLTCON1,
    /// D pointer at start, width, height, D modulo).
    pub watch_blits: Vec<(u32, u16, u16, u32, u32, u32, i16)>,
    /// PC of the instruction being executed (set by the machine for diagnostics).
    pub cur_pc: u32,
    /// Writes of the running blit not made yet: (address, value, when). The blit is
    /// worked out at once, but its writes reach chip RAM over its run, as the real
    /// blitter's do, so the display shows memory as it is at each line (a blit started
    /// while the beam is on its area doesn't show half done on the planes drawn so far).
    blit_pending: std::collections::VecDeque<(u32, u16, u64)>,
    /// Lowest and highest address among `blit_pending`.
    blit_span: (u32, u32),
    blit_log: Vec<(u32, u16, u16)>,
    /// Since the machine last cleared it, the CPU wrote somewhere or read something that
    /// can change between scheduler events (beam counters, CIAs, IDE). See `Machine::idle`.
    pub poll_dirty: bool,
    /// The last line drawn showed bitplane pixels that aren't black (sprites aside).
    pub line_content: bool,
    /// CPU clocks spent on chip RAM, custom register, CIA and Gayle accesses: real time
    /// even when the CPU runs faster than a 28 MHz 68030.
    pub bus_wait: u64,
    /// (frame, line) for traces.
    pub trace_pos: (u64, u32),
    pub copper: chipset::display::Copper,
    pub sprites: chipset::display::Sprites,
    /// CPU clock of the custom register write being handled.
    write_clock: u64,
    /// Copper writes of the current line: (horizontal position, register, value).
    copper_events: Vec<(u32, u32, u16)>,
    pub paula: chipset::paula::Paula,
    /// CPU clock at which the current line started, and colour clocks of it already
    /// given to Paula.
    line_start: u64,
    audio_done: u32,
    pub floppy: crate::floppy::Floppy,
    pf_mask: Vec<u8>,
    cop_busy: Vec<bool>,
    /// Chip-bus slots of the current line taken by DMA (see `begin_line`).
    cpu_busy: Vec<bool>,
    z2_base: Option<u32>,
    /// Stock A1200 timing (see Machine::set_stock).
    stock: bool,
    /// Where fast RAM starts and how many addresses a long access may start at in it, when
    /// it's on the CPU's own bus (0 when there's none, or with stock timing): the quick
    /// way to it.
    fast_base: u32,
    fast_len: u32,
    /// See `Machine::set_quick_bus`.
    pub quick: bool,
    /// When the chip bus is done with the CPU's last write to chip RAM (`quick`).
    posted: u64,
    overlay: bool,
    map: Vec<Region>,
}

impl AmigaBus {
    pub fn new(kick: Vec<u8>) -> Self {
        let mut b = AmigaBus {
            chip: vec![0; CHIP_SIZE],
            kick,
            z2: vec![0; Z2_SIZE],
            cia_a: Cia::new(),
            cia_b: Cia::new(),
            custom: Custom::default(),
            gayle: Gayle::default(),
            autoconfig: Autoconfig::new(),
            stub_log: None,
            stub_overflow: 0,
            guest_exit: false,
            watch: None,
            watch_hits: Vec::new(),
            watch_blits: Vec::new(),
            cur_pc: 0,
            bus_wait: 0,
            trace_pos: (0, 0),
            copper: Default::default(),
            sprites: Default::default(),
            write_clock: 0,
            copper_events: Vec::new(),
            paula: Default::default(),
            line_start: 0,
            audio_done: 0,
            floppy: Default::default(),
            poll_dirty: true,
            blit_pending: Default::default(),
            blit_span: (0, 0),
            blit_log: Vec::new(),
            line_content: false,
            pf_mask: vec![0; chipset::display::FB_W],
            cop_busy: vec![false; 0x100],
            cpu_busy: vec![false; 0x100],
            z2_base: None,
            stock: false,
            fast_base: 0,
            fast_len: 0,
            quick: false,
            posted: 0,
            overlay: true,
            map: vec![Region::Unmapped; 0x10000],
        };
        b.reset();
        b
    }

    /// Power-on / RESET line: CIAs, interrupts and Autoconfig return to their reset state.
    pub fn reset(&mut self) {
        self.cia_a.reset();
        self.cia_b.reset();
        self.floppy.reset();
        self.custom.reset();
        self.gayle.reset();
        // Keep queued output so the frontend's audio stream doesn't glitch on reset.
        let out = std::mem::take(&mut self.paula.out);
        self.paula.reset();
        self.paula.out = out;
        self.autoconfig.reset();
        self.z2_base = None;
        self.overlay = self.cia_a.overlay();
        self.rebuild_map();
    }

    pub fn region(&self, addr: u32) -> Region {
        self.map[(addr >> 16) as usize]
    }

    fn rebuild_map(&mut self) {
        let m = &mut self.map;
        m.fill(Region::Unmapped);
        for p in 0x00..0x20 {
            m[p] = Region::Chip;
        }
        if self.overlay {
            for p in 0x00..0x08 {
                m[p] = Region::ChipOverlay;
            }
        }
        m[0xBF] = Region::Cia;
        m[0xDA] = Region::Gayle;
        m[0xDE] = Region::Gayle;
        m[0xDF] = Region::Custom;
        if self.autoconfig.current().is_some() {
            m[0xE8] = Region::Autoconfig;
        }
        for p in 0xF8..=0xFF {
            m[p] = Region::Kick;
        }
        if let Some(base) = self.z2_base {
            let first = (base >> 16) as usize;
            for p in first..(first + Z2_SIZE / 0x10000).min(0xA0) {
                m[p] = Region::Z2Ram;
            }
        }
        self.find_fast();
    }

    pub fn stock(&self) -> bool {
        self.stock
    }

    pub fn set_stock(&mut self, on: bool) {
        self.stock = on;
        self.find_fast();
    }

    fn find_fast(&mut self) {
        self.fast_base = self.z2_base.unwrap_or(0);
        // (The last three addresses take the long way, which looks at what follows.)
        let whole = self.z2_base == Some(0x20_0000);
        self.fast_len = if whole && !self.stock { Z2_SIZE as u32 - 3 } else { 0 };
    }

    /// `N` bytes (at most 4) of fast RAM on the CPU's own bus: None for anything else.
    #[inline(always)]
    fn fast<const N: usize>(&mut self, addr: u32, clock: &mut u64) -> Option<&mut [u8; N]> {
        let o = addr.wrapping_sub(self.fast_base);
        if o >= self.fast_len {
            return None;
        }
        *clock += 4;
        self.z2.get_mut(o as usize..o as usize + N)?.try_into().ok()
    }

    // ------------------------------------------------------------ timing

    /// Time a CPU access. Chip RAM and the custom registers are on the chip bus: the
    /// access waits for a colour clock no DMA channel uses (see `begin_line`).
    #[inline]
    fn charge(&mut self, region: Region, clock: &mut u64) {
        let before = *clock;
        self.charge_time(region, clock);
        if !matches!(region, Region::Kick | Region::Unmapped) && (region != Region::Z2Ram || self.stock) {
            self.bus_wait += *clock - before;
        }
    }

    /// `charge` for a write: with `quick`, one to chip RAM is left for the chip bus to
    /// finish, and the CPU waits only for its last one to have gone.
    #[inline]
    fn charge_write(&mut self, region: Region, clock: &mut u64) {
        if self.quick && region == Region::Chip {
            let before = *clock;
            let mut done = before;
            self.charge_time(region, &mut done);
            *clock = before.max(self.posted) + 4;
            self.posted = done;
            self.bus_wait += *clock - before;
        } else {
            self.charge(region, clock);
        }
    }

    #[inline]
    fn charge_time(&self, region: Region, clock: &mut u64) {
        if self.quick && region != Region::Kick {
            *clock = (*clock).max(self.posted);
        }
        match region {
            // Fast RAM on the 32-bit CPU bus.
            Region::Z2Ram if !self.stock => *clock += 4,
            // Stock timing: fast RAM as slow as chip RAM, waiting for the same free slots
            // (so the memory is there, but the CPU runs as a stock A1200's).
            Region::Chip | Region::ChipOverlay | Region::Custom | Region::Z2Ram => {
                // The next colour clock of the line whose slot no DMA has taken.
                let line_cck = self.line_start / CPU_PER_CCK;
                let mut c = clock.div_ceil(CPU_PER_CCK);
                while c >= line_cck && self.cpu_busy.get((c - line_cck) as usize).copied().unwrap_or(false) {
                    c += 1;
                }
                // A stock A1200's 68020, on the motherboard, takes one memory cycle for
                // a chip RAM access; an accelerator's CPU, going through the trapdoor
                // slot, two (SysInfo's chip speed: 10.8 x an A600 on a stock A1200,
                // about 6 with accelerators; `quick` keeps to that too: at one
                // cycle some games outrun their own drawing, and Ruff 'n' Tumble loses
                // its hero).
                let n = if self.stock && region != Region::Custom { 1 } else { 2 };
                *clock = c * CPU_PER_CCK + n * CPU_PER_CCK;
            }
            Region::Gayle | Region::Autoconfig => {
                *clock = clock.div_ceil(CPU_PER_CCK) * CPU_PER_CCK + 2 * CPU_PER_CCK;
            }
            Region::Cia => {
                *clock = clock.div_ceil(CPU_PER_ECLOCK) * CPU_PER_ECLOCK + CPU_PER_ECLOCK;
            }
            Region::Kick => *clock += 8,
            Region::Unmapped => *clock += 8,
        }
    }

    // ------------------------------------------------------------ CIAs and interrupts

    /// Bring both CIAs up to the current time.
    pub fn sync_cias(&mut self, clock: u64) {
        let e = clock / CPU_PER_ECLOCK;
        self.cia_a.advance(e);
        self.cia_b.advance(e);
        self.rethink_interrupts();
    }

    /// CIA interrupt lines are level-triggered into Paula: CIA-A on PORTS (level 2),
    /// CIA-B on EXTER (level 6).
    /// The end of a line for the floppy drive: the disk turns, a disk transfer finishes
    /// (turbo: within the line it was started on), the index pulse reaches CIA-B.
    pub fn floppy_line(&mut self) {
        let dma_on = self.custom.dmacon & 0x0210 == 0x0210;
        let r = self.floppy.end_line(dma_on, &mut self.chip);
        if r.done {
            self.custom.intc.request(bits::DSKBLK);
        }
        if r.sync {
            self.custom.intc.request(bits::DSKSYN);
        }
        if r.index {
            self.cia_b.raise(chipset::cia::ICR_FLG);
        }
        self.cia_a.port_a_in = self.floppy.port_a_in(self.cia_a.port_a_in);
    }

    pub fn rethink_interrupts(&mut self) {
        if self.gayle.irq_pending() {
            self.custom.intc.request(bits::PORTS);
        }
        if self.cia_a.irq_active() {
            self.custom.intc.request(bits::PORTS);
        }
        if self.cia_b.irq_active() {
            self.custom.intc.request(bits::EXTER);
        }
    }

    fn log_stub(&mut self, kind: char, addr: u32, value: u8) {
        if let Some(log) = self.stub_log.as_mut() {
            if let Some(e) = log.get_mut(&(kind, addr)) {
                e.count += 1;
                e.last = value;
            } else if log.len() < STUB_LOG_MAX {
                log.insert((kind, addr), StubStat { count: 1, last: value });
            } else {
                self.stub_overflow += 1;
            }
        }
    }

    // ------------------------------------------------------------ byte-level device access

    fn read_byte(&mut self, addr: u32, clock: u64) -> u8 {
        match self.region(addr) {
            Region::Chip => self.chip[(addr as usize) & (CHIP_SIZE - 1)],
            Region::ChipOverlay | Region::Kick => self.kick[(addr as usize) & (self.kick.len() - 1)],
            Region::Z2Ram => self.z2[(addr - self.z2_base.unwrap_or(0)) as usize],
            Region::Cia => {
                self.poll_dirty = true;
                self.cia_read(addr, clock)
            }
            Region::Custom => {
                let w = self.custom_read(addr & 0x1FE, clock);
                if addr & 1 == 0 { (w >> 8) as u8 } else { w as u8 }
            }
            Region::Autoconfig => {
                self.poll_dirty = true;
                self.autoconfig.read8(addr & 0xFFFF)
            }
            Region::Gayle => {
                self.poll_dirty = true;
                let (v, acc) = self.gayle.read8(addr);
                if matches!(acc, Access::Stub) {
                    self.log_stub('R', addr, v);
                }
                self.rethink_interrupts();
                v
            }
            Region::Unmapped => {
                self.poll_dirty = true;
                if addr >= 0x0100_0000 {
                    self.log_stub('R', addr, 0);
                }
                0
            }
        }
    }

    /// Record a CPU write of `len` bytes (big-endian `v`) that touches the watch range.
    #[inline]
    fn watch_write(&mut self, addr: u32, len: u32, v: u32) {
        if let Some((a, b)) = self.watch {
            for i in 0..len {
                let x = addr.wrapping_add(i);
                if x >= a && x < b {
                    // Keep the most recent 1000.
                    if self.watch_hits.len() >= 1000 {
                        self.watch_hits.remove(0);
                    }
                    let byte = (v >> (8 * (len - 1 - i))) as u8;
                    self.watch_hits.push((x, byte, self.cur_pc));
                    if debug_flag("AMIGA_WATCH_LOG") {
                        let (l, h) = self.custom.beam(self.write_clock);
                        eprintln!("WATCHCPU frame {} line {l:03X} h {h:02X} pc {:08X} {x:08X} at {:03X}", self.trace_pos.0, self.cur_pc, self.trace_pos.1);
                    }
                }
            }
        }
    }

    fn write_byte(&mut self, addr: u32, v: u8, clock: u64) {
        match self.region(addr) {
            Region::Chip | Region::ChipOverlay => self.chip[(addr as usize) & (CHIP_SIZE - 1)] = v,
            Region::Z2Ram => {
                let off = (addr - self.z2_base.unwrap_or(0)) as usize;
                self.z2[off] = v;
            }
            Region::Cia => self.cia_write(addr, v, clock),
            // Byte writes to custom registers put the byte on both halves of the data bus.
            Region::Custom => self.custom_write_at(addr & 0x1FE, (v as u16) << 8 | v as u16, Some(clock)),
            Region::Autoconfig => self.autoconfig_write(addr & 0xFFFF, v),
            Region::Gayle => {
                if matches!(self.gayle.write8(addr, v), Access::Stub) {
                    self.log_stub('W', addr, v);
                }
                self.rethink_interrupts();
            }
            Region::Unmapped => {
                if addr & !3 == crate::whdload::EXIT_SIGNAL_ADDR {
                    self.guest_exit = true;
                } else if addr >= 0x0100_0000 {
                    self.log_stub('W', addr, v);
                }
            }
            Region::Kick => {}
        }
    }

    fn cia_read(&mut self, addr: u32, clock: u64) -> u8 {
        self.sync_cias(clock);
        let reg = ((addr >> 8) & 15) as usize;
        let v = if addr & 1 != 0 {
            if addr & 0x1000 == 0 { self.cia_a.read(reg) } else { 0xFF }
        } else if addr & 0x2000 == 0 {
            self.cia_b.read(reg)
        } else {
            0xFF
        };
        if reg == 11 {
            self.log_stub('R', addr, v);
        }
        v
    }

    fn cia_write(&mut self, addr: u32, v: u8, clock: u64) {
        self.sync_cias(clock);
        let reg = ((addr >> 8) & 15) as usize;
        if addr & 1 != 0 {
            if addr & 0x1000 == 0 {
                self.cia_a.write(reg, v);
                let ovl = self.cia_a.overlay();
                if ovl != self.overlay {
                    self.overlay = ovl;
                    self.rebuild_map();
                }
            }
        } else if addr & 0x2000 == 0 {
            self.cia_b.write(reg, v);
            if reg == 1 || reg == 3 {
                self.floppy.port_b(self.cia_b.port_b());
                self.cia_a.port_a_in = self.floppy.port_a_in(self.cia_a.port_a_in);
            }
        }
        self.rethink_interrupts();
    }

    fn custom_read(&mut self, off: u32, clock: u64) -> u16 {
        if debug_flag("AMIGA_INPUT_TRACE") && matches!(off & 0x1FE, 0x00A | 0x00C | 0x016) {
            let n = INPUT_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n % 500 == 0 {
                eprintln!("input read #{n}: {:03X} by {:08X} (joy0 {:04X} joy1 {:04X})", off & 0x1FE, self.cur_pc, self.custom.joy0dat, self.custom.joy1dat);
            }
        }
        // Only these keep their value between scheduler events (interrupt and DMA state,
        // the blitter's (bounded by its finish time), the controllers').
        if !matches!(off & 0x1FE, 0x002 | 0x00A | 0x00C | 0x010 | 0x016 | 0x01C | 0x01E | 0x07C) {
            self.poll_dirty = true;
        }
        // Strobe registers act on any access: reading COPJMP1/2 restarts the copper too
        // (some games set COP1LC and then read COPJMP1).
        match off & 0x1FE {
            0x088 => self.copper_restart(1),
            0x08A => self.copper_restart(2),
            _ => {}
        }
        if off & 0x1FE == chipset::custom::reg::DSKBYTR {
            return self.floppy.dskbytr();
        }
        match self.custom.read(off, clock) {
            Some(v) => v,
            None if matches!(off & 0x1FE, 0x088 | 0x08A) => 0xFFFF,
            None => {
                self.log_stub('R', 0xDF_F000 | off, 0xFF);
                0xFFFF
            }
        }
    }

    /// A new line starts: work out which chip-bus slots the CPU can't have on it. Like
    /// the copper, the CPU uses the even colour clocks (memory refresh, disk, audio and
    /// sprites have the odd ones); the bitplanes take even ones in the fetch window once
    /// there are more than 4 lores (2 hires) planes, and the copper is assumed to use the
    /// slots it used on the line before.
    pub fn begin_line(&mut self, line: u32) {
        let busy = &mut self.cpu_busy;
        busy.clear();
        busy.resize(0x100, false);
        let dmacon = self.custom.dmacon;
        chipset::display::mark_bitplane_slots(line, &self.custom.regs, dmacon, self.custom.diwhigh_valid, busy, false);
        if dmacon & 0x280 == 0x280 {
            for (b, &u) in busy.iter_mut().zip(&self.copper.used) {
                *b |= u;
            }
        }
    }

    /// Copper: restart from COP1LC (vertical blank).
    pub fn copper_vblank(&mut self) {
        self.copper_restart(1);
        self.sprites.vblank(self.custom.dmacon & 0x220 == 0x220);
    }

    /// Restart the copper from COP1LC or COP2LC (`list`): at once with copper DMA on;
    /// with it off, the copper takes the address when DMA comes back (it reads the
    /// pointer in its own bus slots). A program that turns the copper off, points COP1LC
    /// at a new list and turns it back on mid-frame gets the new list straight away, not
    /// the old one it was restarted with at the frame's start (Bubba 'n' Stix's menu:
    /// its old list turns copper DMA off again further down the screen).
    fn copper_restart(&mut self, list: u8) {
        if self.custom.dmacon & 0x280 == 0x280 {
            let a = self.cop_lc(list as u32);
            self.copper.jump(a);
        } else {
            self.copper.strobe(list);
        }
    }

    /// Run the copper for one line (if copper DMA is on).
    pub fn copper_line(&mut self, line: u32) {
        if self.custom.dmacon & 0x280 != 0x280 {
            return;
        }
        if let Some(list) = self.copper.strobed() {
            let a = self.cop_lc(list as u32);
            self.copper.jump(a);
        }
        let danger = self.custom.regs[0x02E >> 1] & 2 != 0;
        // Bus slots the bitplane DMA takes from the copper on this line.
        let mut busy = std::mem::take(&mut self.cop_busy);
        busy.resize(0x100, false);
        chipset::display::bitplane_busy(line, &self.custom.regs, self.custom.dmacon, self.custom.diwhigh_valid, &mut busy);
        // The CPU's display writes queued on this line change the slots from where they land.
        let cpu_changes: Vec<u32> =
            self.copper_events.iter().filter(|e| chipset::display::affects_fetch_slots(e.1)).map(|e| e.0).collect();
        for h in cpu_changes {
            chipset::display::CopperBus::refresh_busy(self, line, h, &mut busy);
        }
        let mut copper = std::mem::take(&mut self.copper);
        copper.run_line(line, danger, self, &mut busy);
        self.cop_busy = busy;
        // A COPJMP from the CPU during the run would have targeted self.copper; the
        // copper's own state wins here.
        self.copper = copper;
    }

    fn cop_lc(&self, n: u32) -> u32 {
        let r = &self.custom.regs;
        let base = if n == 1 { 0x080 } else { 0x084 };
        ((r[base >> 1] as u32) << 16 | r[(base + 2) >> 1] as u32) & 0x1F_FFFE
    }

    /// Share of chip-bus slots the display takes (bitplane fetch), averaged over a frame,
    /// for the current screen mode. The blitter only gets the rest.
    fn display_dma_share(&self) -> f64 {
        let r = &self.custom.regs;
        if self.custom.dmacon & 0x300 != 0x300 {
            return 0.0;
        }
        let bplcon0 = r[0x100 >> 1];
        let planes = if bplcon0 & 0x10 != 0 { 8.0 } else { ((bplcon0 >> 12) & 7) as f64 };
        let words_per_8 = if bplcon0 & 0x40 != 0 {
            4.0
        } else if bplcon0 & 0x8000 != 0 {
            2.0
        } else {
            1.0
        };
        let fetch = match r[0x1FC >> 1] & 3 {
            0 => 1.0,
            3 => 4.0,
            _ => 2.0,
        };
        let in_window = (planes * words_per_8 / fetch / 8.0).min(1.0);
        let (ddfstrt, ddfstop) = ((r[0x092 >> 1] & 0xFC) as f64, (r[0x094 >> 1] & 0xFC) as f64);
        let window = ((ddfstop - ddfstrt + 8.0).max(0.0) / 227.0).min(1.0);
        let (vstart, vstop, _, _) = chipset::display::display_window(r, self.custom.diwhigh_valid);
        let lines = (vstop.saturating_sub(vstart) as f64 / 313.0).min(1.0);
        (in_window * window * lines).min(0.9)
    }

    /// End of a line: raise the finished-blit interrupt if a blit ended during it.
    pub fn blit_line(&mut self, now: u64) {
        self.custom.poll_blit(now);
    }

    fn audio_run(&mut self, ccks: u32) {
        self.paula.dat_written |= std::mem::take(&mut self.custom.aud_dat_written);
        // /LED is CIA-A PA1: driven low = LED bright = filter on.
        let led = self.cia_a.ddra & 2 != 0 && self.cia_a.pra & 2 == 0;
        self.paula.run(ccks, &self.custom.regs, self.custom.dmacon, &self.chip, &mut self.custom.intc, led);
        self.rethink_interrupts();
    }

    /// Bring audio up to CPU clock `clock` within the current line.
    fn audio_sync(&mut self, clock: u64) {
        let target = (clock.saturating_sub(self.line_start) / chipset::timing::CPU_PER_CCK).min(chipset::timing::CCK_PER_LINE) as u32;
        if target > self.audio_done {
            let n = target - self.audio_done;
            self.audio_done = target;
            self.audio_run(n);
        }
    }

    /// Finish the line's audio; `next_line_start` is the CPU clock the next line begins.
    pub fn audio_line(&mut self, next_line_start: u64) {
        let rest = (chipset::timing::CCK_PER_LINE as u32).saturating_sub(self.audio_done);
        self.audio_run(rest);
        self.audio_done = 0;
        self.line_start = next_line_start;
    }

    /// Process one line of display: the copper's writes take effect at their positions
    /// along the line, sprite DMA and the bitplane fetch happen at theirs, and (when `out`
    /// is given) the line is drawn in segments between the writes, so mid-line changes of
    /// colours, bitplane settings and sprite positions show where they happen. Returns the
    /// framebuffer columns that show the playfield, if any.
    pub fn process_line(&mut self, line: u32, mut out: Option<&mut [u32]>) -> Option<(u32, u32)> {
        use chipset::display::{draw_range, fetch_line, LineSetup};
        let mut events = std::mem::take(&mut self.copper_events);
        // In the order the display sees them (a colour change shows sooner than one
        // further up the pipeline, see copper_write_x); the CPU's writes were queued
        // while the line ran, before the copper's.
        // A colour write goes to the palette bank BPLCON3 selects when it is made, so
        // that is settled in the order of the writes first (a colour write carries its
        // BPLCON3 along, see apply_event).
        events.sort_by_key(|e| e.0);
        let mut bplcon3 = self.custom.regs[0x106 >> 1];
        for e in events.iter_mut() {
            match e.1 {
                0x106 => bplcon3 = e.2,
                0x180..0x1C0 => e.1 |= BANKED | (bplcon3 as u32) << 12,
                _ => {}
            }
        }
        events.sort_by_key(|e| copper_write_x(e.0, e.1 & 0x1FE));
        if copper_trace_line() == Some(line) {
            let list: Vec<String> = events.iter().map(|(h, r, v)| format!("{h:02X}:{:03X}={v:04X}", r & 0x1FE)).collect();
            eprintln!("COPPER line {line:03X}: {}", list.join(" "));
        }
        let mut i = 0;
        // Copper writes before each sprite's DMA slot, then before the bitplane fetch.
        // A bitplane write made after DDFSTRT waits for the line's own handling below
        // even when it comes before a sprite slot: an early DDFSTRT starts the fetch among
        // the sprite slots, and the write then changes only the words still to come.
        // Exile ($18) wraps its scrolling planes' pointers there, mid-fetch; set before
        // the fetch, those planes landed two words out from the others.
        for n in 0..8 {
            let slot = chipset::display::SPRITE_SLOT_HPOS + 4 * n as u32;
            let mut j = i;
            while j < events.len() && events[j].0 < slot {
                let (h, reg, v) = events[j];
                let ddfstrt = (self.custom.regs[0x092 >> 1] & 0xFC) as u32;
                if h >= ddfstrt && bitplane_reg(reg & 0x1FE) {
                    j += 1;
                    continue;
                }
                self.apply_event(reg, v);
                events.remove(j);
            }
            self.sprites.dma_sprite(n, line, &mut self.custom.regs, &self.chip, self.custom.dmacon);
        }
        self.sprites.new_line();
        let ddfstrt = (self.custom.regs[0x092 >> 1] & 0xFC) as u32;
        while i < events.len() && events[i].0 < ddfstrt {
            self.apply_event(events[i].1, events[i].2);
            i += 1;
        }
        // A colour write is shown a little before its position (copper_write_x), so one
        // made just after DDFSTRT sorts ahead of other writes made just before it. Those
        // still come before the fetch starts: Bill's Tomato Game points its panel's fifth
        // plane two clocks before DDFSTRT, after a colour; set after the fetch, the plane
        // stayed a row behind the others and fringed every outline in the panel.
        let mut j = i;
        while j < events.len() {
            let (h, reg, v) = events[j];
            let ddfstrt = (self.custom.regs[0x092 >> 1] & 0xFC) as u32;
            if h < ddfstrt && !(0x180..0x1C0).contains(&(reg & 0x1FE)) {
                self.apply_event(reg, v);
                events.remove(j);
            } else {
                j += 1;
            }
        }
        let (dmacon, valid) = (self.custom.dmacon, self.custom.diwhigh_valid);
        if copper_trace_line() == Some(line) {
            let r = &self.custom.regs;
            let ptrs: Vec<String> = (0..8).map(|p| format!("{:04X}{:04X}", r[(0xE0 >> 1) + 2 * p], r[(0xE2 >> 1) + 2 * p])).collect();
            eprintln!("POINTERS line {line:03X}: {} BPLCON1={:04X} DDF={:04X}", ptrs.join(" "), r[0x102 >> 1], r[0x092 >> 1]);
        }
        let mut pieces: Vec<chipset::display::LineFetch> = Vec::new();
        if let Some(f) = fetch_line(
            line,
            LineSetup { regs: &mut self.custom.regs, palette: &self.custom.palette, chip: &self.chip, dmacon, diwhigh_valid: valid },
        ) {
            pieces.push(f);
        }
        let mut area = if pieces.is_empty() {
            None
        } else {
            chipset::display::active_columns(line, &self.custom.regs, self.custom.dmacon, self.custom.diwhigh_valid)
        };
        let mut pf = std::mem::take(&mut self.pf_mask);
        let mut ham = self.custom.palette[0];
        let mut x = 0u32;
        loop {
            // The beam reaches the next write's effect (see copper_write_x).
            let end = events.get(i).map_or(0x400, |e| copper_write_x(e.0, e.1 & 0x1FE).max(x));
            if let Some(o) = out.as_deref_mut() {
                let c = &self.custom;
                draw_range(&pieces, &c.regs, &c.palette, c.dmacon, c.diwhigh_valid, x, end, &mut ham, o, &mut pf);
            }
            self.sprites.shots_in(x, end);
            x = end;
            let Some(&(h, reg, v)) = events.get(i) else { break };
            // Bitplane settings or pointers changing inside the fetch window: stop the
            // running fetch there and fetch the rest of the line with the new values.
            // A bitplane pointer written while the line is being fetched only changes that
            // plane's words still to come.
            if (0x0E0..0x100).contains(&reg) && pieces.last().is_some_and(|f| f.active_at(h)) {
                self.custom_write(reg, v);
                let plane = ((reg - 0x0E0) / 4) as usize;
                if let Some(f) = pieces.last_mut() {
                    f.repoint(plane, h, &mut self.custom.regs, &self.chip);
                }
                i += 1;
                continue;
            }
            // A modulo written before the line's fetch has ended is the one added at its
            // end (the hardware adds it after the last fetch): Myth's playfield sets its
            // modulo at the start of its first line, after that line's fetch had been
            // set up with the panel's, which put every line below 3 words out.
            if matches!(reg, 0x108 | 0x10A) && pieces.last().is_some_and(|f| f.adds_modulo_after(h)) {
                self.custom_write(reg, v);
                if let Some(f) = pieces.last_mut() {
                    f.remodulo(reg == 0x10A, v as i16 as i32, &mut self.custom.regs);
                }
                i += 1;
                continue;
            }
            // DDFSTOP moved inside the running fetch: it may end sooner.
            // DDFSTOP too: moved while the fetch runs, the line fetches up to the new stop
            // (games cut a line short by a word, or add one, so everything below moves
            // 16 pixels: Lionheart sways its underwater layer this way).
            let affects_fetch = matches!(reg, 0x094 | 0x100 | 0x1FC | 0x096) || (0x0E0..0x100).contains(&reg);
            let ddfstop = (self.custom.regs[0x094 >> 1] & 0xFC) as u32;
            let ddfstrt = (self.custom.regs[0x092 >> 1] & 0xFC) as u32;
            let in_window = pieces.last().is_some_and(|f| f.active_at(h)) || (h >= ddfstrt && h <= ddfstop);
            if affects_fetch && in_window {
                let mut stopped_idx = None;
                if let Some(f) = pieces.last_mut() {
                    if f.active_at(h) {
                        f.stop(h, &mut self.custom.regs);
                        stopped_idx = Some(pieces.len() - 1);
                    }
                }
                self.custom_write(reg, v);
                let (dmacon, valid) = (self.custom.dmacon, self.custom.diwhigh_valid);
                let s = LineSetup { regs: &mut self.custom.regs, palette: &self.custom.palette, chip: &self.chip, dmacon, diwhigh_valid: valid };
                let resumed = chipset::display::resume_fetch(line, h, stopped_idx.map(|k| &pieces[k]), s);
                pieces.extend(resumed);
            } else {
                self.apply_event(reg, v);
            }
            i += 1;
        }
        if copper_trace_line() == Some(line) {
            for f in &pieces {
                eprintln!("FETCH {}", f.describe());
            }
        }
        if let Some(o) = out {
            self.line_content = pf.iter().any(|&p| p != 0) && pf.iter().zip(o.iter()).any(|(&p, &c)| p != 0 && c & 0xFF_FFFF != 0);
            // Sprites show only inside the display window, and only on lines that show
            // bitplanes: Denise/Lisa open the display for sprites with the line's first
            // bitplane data, so a line with no bitplane DMA (none enabled, or outside the
            // window) is border, sprites included. BPLCON3's BRDSPRT (border sprites,
            // ECS/AGA) lets them into the border.
            let border_sprites = self.custom.regs[0x106 >> 1] & 0x2 != 0;
            let (vstart, vstop, _, _) = chipset::display::display_window(&self.custom.regs, self.custom.diwhigh_valid);
            let in_window = line >= vstart && line < vstop && !pieces.is_empty();
            let diw = if border_sprites { (0, 0x400) } else { chipset::display::diw_horizontal(&self.custom.regs, self.custom.diwhigh_valid) };
            let sprites_on = self.custom.dmacon & 0x300 == 0x300 && (in_window || border_sprites);
            if sprites_on && !debug_flag("AMIGA_NO_SPRITES") {
                let span = self.sprites.draw(&self.custom.regs, &self.custom.palette, diw, o, &pf);
                // Border sprites drawn beside the picture are part of it (Banshee's
                // panel at the left): the area shown widens to take them in, on the
                // window's lines (a pointer roaming the border above or below doesn't).
                if let (true, true, Some((x0, x1)), Some((a0, a1))) = (border_sprites, in_window, span, area) {
                    area = Some((a0.min(x0), a1.max(x1)));
                }
            }
            let have = self.custom.clxdat;
            self.custom.clxdat |= self.sprites.collisions(&self.custom.regs, diw, &pf, sprites_on, have);
        }
        self.pf_mask = pf;
        area
    }

    /// A write from the line's queue: a colour write made with BANKED carries the BPLCON3
    /// it was made under (bits 12-27), which picks its palette entry.
    fn apply_event(&mut self, reg: u32, v: u16) {
        if reg & BANKED != 0 {
            let r = 0x106 >> 1;
            let now = self.custom.regs[r];
            self.custom.regs[r] = (reg >> 12) as u16;
            self.custom_write(reg & 0x1FE, v);
            self.custom.regs[r] = now;
        } else {
            self.custom_write(reg, v);
        }
    }

    /// A custom register write from the copper (at the start of its line).
    fn custom_write(&mut self, off: u32, v: u16) {
        self.custom_write_at(off, v, None)
    }

    /// A custom register write; `clock` is the CPU clock of a CPU write. Paula is brought
    /// up to that moment before an audio register changes, so a note's start address and
    /// length are latched when its DMA is switched on, as on the real chip, even if the
    /// program rewrites them straight after (the usual way to set the loop part).
    fn custom_write_at(&mut self, off: u32, v: u16, clock: Option<u64>) {
        let reg = off & 0x1FE;
        // Copper writes are applied at the end of their line.
        self.write_clock = clock.unwrap_or(self.line_start + chipset::timing::CPU_PER_LINE);
        if let Some(list) = reg_trace() {
            if list.contains(&reg) {
                let who = match clock {
                    Some(c) => format!("CPU {:08X} h={:02X}", self.cur_pc, c.saturating_sub(self.line_start) / chipset::timing::CPU_PER_CCK),
                    None => "copper".to_string(),
                };
                eprintln!("REG f={} l={:03X} {reg:03X}={v:04X} by {who}", self.trace_pos.0, self.trace_pos.1);
            }
        }
        // A CPU write to a display register lands at its position along the line, like
        // the copper's: the line is drawn (and its copper run) when it ends, so applying it
        // at once would change the whole line, the part already shown included. Games
        // that switch the screen mode from a copper interrupt late on one line would
        // otherwise change that line too (Lionheart's sky).
        if let Some(c) = clock {
            if cpu_display_reg(reg) {
                let h = (c.saturating_sub(self.line_start) / chipset::timing::CPU_PER_CCK).min(0xE2) as u32;
                self.copper_events.push((h, reg, v));
                return;
            }
        }
        let audio = reg == 0x096 || (0x0A0..0x0E0).contains(&reg);
        if audio {
            if let Some(c) = clock {
                self.audio_sync(c);
            }
        }
        self.custom_write_inner(off, v);
        if audio && (reg == 0x096 || reg & 0xF == 0xA) {
            // DMA switched on, or a word for the CPU-fed mode: take effect now.
            self.audio_run(0);
        }
    }

    fn custom_write_inner(&mut self, off: u32, v: u16) {
        if (0x0A0..0x0E0).contains(&(off & 0x1FE)) || off & 0x1FE == 0x096 || off & 0x1FE == 0x09A || off & 0x1FE == 0x09C {
            if aud_trace() {
                eprintln!("AUD {:03X}={:04X} pc={:08X} f={} l={}", off & 0x1FE, v, self.cur_pc, self.trace_pos.0, self.trace_pos.1);
            }
        }
        self.sprites.write(off & 0x1FE, v);
        match off & 0x1FE {
            0x088 => self.copper_restart(1),
            0x08A => self.copper_restart(2),
            _ => {}
        }
        if let Some(b) = self.custom.write(off, v) {
            let watched: Option<(usize, usize, Vec<u8>)> = self.watch.and_then(|(a, e)| {
                let (a, e) = (a as usize, (e as usize).min(CHIP_SIZE));
                (a < e).then(|| (a, e, self.chip[a..e].to_vec()))
            });
            let r = &self.custom.regs;
            let info = (
                r[0x40 >> 1],
                r[0x42 >> 1],
                ((r[0x54 >> 1] as u32) << 16 | r[0x56 >> 1] as u32) & 0x1F_FFFE,
                r[0x66 >> 1] as i16,
            );
            let cck = chipset::blitter::duration_cck(&self.custom.regs, b.width, b.height);
            let share = self.display_dma_share();
            let cpu_clocks = (cck as f64 / (1.0 - share) * chipset::timing::CPU_PER_CCK as f64) as u64;
            // A blit still under way is finished first.
            self.blit_settle(u64::MAX);
            let instant = debug_flag("AMIGA_INSTANT_BLITTER");
            let mut log = std::mem::take(&mut self.blit_log);
            log.clear();
            let mut mem = chipset::blitter::ChipMem { ram: &mut self.chip, log: (!instant).then_some(&mut log) };
            let zero = chipset::blitter::run(&mut self.custom.regs, &mut mem, b.width, b.height);
            if instant {
                self.custom.blit_done(zero);
            } else {
                self.custom.blit_started(self.write_clock, cpu_clocks, zero);
                self.blit_schedule(&log, self.custom.blit_end - cpu_clocks, cpu_clocks);
            }
            self.blit_log = log;
            if let Some((a, e, before)) = watched {
                if self.chip[a..e] != before[..] && debug_flag("AMIGA_WATCH_LOG") {
                    let (l, h) = self.custom.beam(self.write_clock);
                    eprintln!("WATCHBLIT frame {} line {l:03X} h {h:02X} pc {:08X} D {:08X} {}x{} end {}", self.trace_pos.0, self.cur_pc, info.2, b.width, b.height, self.custom.blit_end.saturating_sub(self.write_clock));
                }
                if self.chip[a..e] != before[..] && self.watch_blits.len() < 100 {
                    self.watch_blits.push((self.cur_pc, info.0, info.1, info.2, b.width, b.height, info.3));
                }
            }
        }
        if off & 0x1FE == 0x024 {
            let r = &self.custom.regs;
            let ptr = (r[0x020 >> 1] as u32) << 16 | r[0x022 >> 1] as u32;
            self.floppy.write_dsklen(v, ptr, self.custom.adkcon & 0x0400 != 0);
        }
        if off == chipset::custom::reg::INTREQ {
            // Clearing PORTS/EXTER while a CIA still asserts its line re-raises it.
            self.rethink_interrupts();
        }
    }

    /// Take back a blit's writes (in `log` order) and replay them over its run, from
    /// `start` for `duration` CPU clocks, evenly.
    fn blit_schedule(&mut self, log: &[(u32, u16, u16)], start: u64, duration: u64) {
        if log.is_empty() {
            return;
        }
        for &(a, old, _) in log.iter().rev() {
            self.chip[a as usize..a as usize + 2].copy_from_slice(&old.to_be_bytes());
        }
        let n = log.len() as u64;
        let (mut lo, mut hi) = (u32::MAX, 0);
        for (i, &(a, _, new)) in log.iter().enumerate() {
            self.blit_pending.push_back((a, new, start + duration * (i as u64 + 1) / n));
            lo = lo.min(a);
            hi = hi.max(a + 1);
        }
        self.blit_span = (lo, hi);
    }

    /// Make the running blit's writes due by `t`.
    pub fn blit_settle(&mut self, t: u64) {
        while let Some(&(a, v, due)) = self.blit_pending.front() {
            if due > t {
                break;
            }
            self.chip[a as usize..a as usize + 2].copy_from_slice(&v.to_be_bytes());
            self.blit_pending.pop_front();
        }
    }

    /// The CPU is about to use chip RAM at `addr`: catch the blit up to now, and finish
    /// it if the access is in the area it writes (the CPU sees a blit's work as soon as
    /// it looks, as it always has here).
    #[inline]
    fn blit_touch(&mut self, addr: u32, clock: u64) {
        if self.blit_pending.is_empty() {
            return;
        }
        self.blit_settle(clock);
        let a = (addr as usize & (CHIP_SIZE - 1)) as u32;
        if !self.blit_pending.is_empty() && a + 4 > self.blit_span.0 && a < self.blit_span.1 {
            self.blit_settle(u64::MAX);
        }
    }

    fn autoconfig_write(&mut self, off: u32, v: u8) {
        match self.autoconfig.write8(off, v) {
            WriteResult::Configured(BoardKind::Z2Ram, base) => self.z2_base = Some(base),
            WriteResult::ShutUp(_) | WriteResult::None => {}
        }
        self.rebuild_map();
    }

    // ------------------------------------------------------------ fast paths

    /// Big-endian slice for RAM/ROM regions when the access stays inside one 64 KB page.
    #[inline]
    fn mem_slice(&self, addr: u32, len: usize) -> Option<&[u8]> {
        if (addr & 0xFFFF) as usize + len > 0x10000 {
            return None;
        }
        let (buf, off): (&Vec<u8>, usize) = match self.region(addr) {
            Region::Chip => (&self.chip, addr as usize & (CHIP_SIZE - 1)),
            Region::ChipOverlay | Region::Kick => (&self.kick, addr as usize & (self.kick.len() - 1)),
            Region::Z2Ram => (&self.z2, (addr - self.z2_base?) as usize),
            _ => return None,
        };
        buf.get(off..off + len)
    }

    #[inline]
    fn mem_slice_mut(&mut self, addr: u32, len: usize) -> Option<&mut [u8]> {
        if (addr & 0xFFFF) as usize + len > 0x10000 {
            return None;
        }
        let (buf, off): (&mut Vec<u8>, usize) = match self.region(addr) {
            Region::Chip | Region::ChipOverlay => (&mut self.chip, addr as usize & (CHIP_SIZE - 1)),
            Region::Z2Ram => {
                let base = self.z2_base?;
                (&mut self.z2, (addr - base) as usize)
            }
            _ => return None,
        };
        buf.get_mut(off..off + len)
    }

    fn read_word_raw(&mut self, addr: u32, clock: u64) -> u16 {
        if let Some(s) = self.mem_slice(addr, 2) {
            return u16::from_be_bytes([s[0], s[1]]);
        }
        if addr & 1 == 0 && self.region(addr) == Region::Gayle {
            self.poll_dirty = true;
            let (v, acc) = self.gayle.read16(addr);
            if matches!(acc, Access::Stub) {
                self.log_stub('R', addr, v as u8);
            }
            self.rethink_interrupts();
            return v;
        }
        if addr & 1 == 0 && self.region(addr) == Region::Custom {
            return self.custom_read(addr & 0x1FE, clock);
        }
        (self.read_byte(addr, clock) as u16) << 8 | self.read_byte(addr.wrapping_add(1), clock) as u16
    }

    fn write_word_raw(&mut self, addr: u32, v: u16, clock: u64) {
        if addr & 1 == 0 && self.region(addr) == Region::Gayle {
            if matches!(self.gayle.write16(addr, v), Access::Stub) {
                self.log_stub('W', addr, v as u8);
            }
            self.rethink_interrupts();
            return;
        }
        if let Some(s) = self.mem_slice_mut(addr, 2) {
            s.copy_from_slice(&v.to_be_bytes());
            return;
        }
        if addr & 1 == 0 && self.region(addr) == Region::Custom {
            self.custom_write_at(addr & 0x1FE, v, Some(clock));
            return;
        }
        if self.region(addr) == Region::Autoconfig {
            // Word writes put the data on the high byte at even addresses.
            self.write_byte(addr, (v >> 8) as u8, clock);
            return;
        }
        self.write_byte(addr, (v >> 8) as u8, clock);
        self.write_byte(addr.wrapping_add(1), v as u8, clock);
    }

    /// Side-effect-free byte read of RAM or ROM (None for registers and unmapped space).
    pub fn peek8(&self, addr: u32) -> Option<u8> {
        self.mem_slice(addr, 1).map(|s| s[0])
    }

    /// Side-effect-free read of RAM or ROM for debuggers and tests. Registers read as 0.
    /// Fast RAM and ROM read by the CPU: they sit on its own bus, so there's no chip-bus
    /// slot to wait for, only a fixed time (as `charge_time` gives). None for the rest.
    #[inline(always)]
    fn cpu_mem(&self, region: Region, addr: u32, len: usize, clock: &mut u64) -> Option<&[u8]> {
        let (s, t) = match region {
            Region::Z2Ram if !self.stock => {
                let o = addr.wrapping_sub(self.z2_base?) as usize;
                (self.z2.get(o..o + len)?, 4)
            }
            Region::Kick => {
                let o = addr as usize & (self.kick.len() - 1);
                (self.kick.get(o..o + len)?, 8)
            }
            _ => return None,
        };
        *clock += t;
        Some(s)
    }

    pub fn peek32(&self, addr: u32) -> u32 {
        let w = |a: u32| self.mem_slice(a, 2).map_or(0, |s| u16::from_be_bytes([s[0], s[1]]) as u32);
        w(addr) << 16 | w(addr.wrapping_add(2))
    }
}

/// CPU accesses to anything but fast RAM at full speed.
impl AmigaBus {
    #[inline(never)]
    fn read8_far(&mut self, addr: u32, clock: &mut u64) -> u8 {
        if matches!(self.region(addr), Region::Chip | Region::ChipOverlay) {
            self.blit_touch(addr, *clock);
        }
        self.charge(self.region(addr), clock);
        self.read_byte(addr, *clock)
    }

    #[inline(never)]
    fn read16_far(&mut self, addr: u32, clock: &mut u64) -> u16 {
        if matches!(self.region(addr), Region::Chip | Region::ChipOverlay) {
            self.blit_touch(addr, *clock);
        }
        let region = self.region(addr);
        if let Some(s) = self.cpu_mem(region, addr, 2, clock) {
            return u16::from_be_bytes([s[0], s[1]]);
        }
        self.charge(region, clock);
        self.read_word_raw(addr, *clock)
    }

    #[inline(never)]
    fn read32_far(&mut self, addr: u32, clock: &mut u64) -> u32 {
        if matches!(self.region(addr), Region::Chip | Region::ChipOverlay) {
            self.blit_touch(addr, *clock);
        }
        let region = self.region(addr);
        if let Some(s) = self.cpu_mem(region, addr, 4, clock) {
            return u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
        }
        self.charge(region, clock);
        if let Some(s) = self.mem_slice(addr, 4) {
            return u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
        }
        (self.read_word_raw(addr, *clock) as u32) << 16 | self.read_word_raw(addr.wrapping_add(2), *clock) as u32
    }

    #[inline(never)]
    fn write8_far(&mut self, addr: u32, val: u8, clock: &mut u64) {
        if matches!(self.region(addr), Region::Chip | Region::ChipOverlay) {
            self.blit_touch(addr, *clock);
        }
        self.poll_dirty = true;
        self.charge_write(self.region(addr), clock);
        self.watch_write(addr, 1, val as u32);
        self.write_byte(addr, val, *clock);
    }

    #[inline(never)]
    fn write16_far(&mut self, addr: u32, val: u16, clock: &mut u64) {
        if matches!(self.region(addr), Region::Chip | Region::ChipOverlay) {
            self.blit_touch(addr, *clock);
        }
        self.poll_dirty = true;
        self.charge_write(self.region(addr), clock);
        self.watch_write(addr, 2, val as u32);
        self.write_word_raw(addr, val, *clock);
    }

    #[inline(never)]
    fn write32_far(&mut self, addr: u32, val: u32, clock: &mut u64) {
        if matches!(self.region(addr), Region::Chip | Region::ChipOverlay) {
            self.blit_touch(addr, *clock);
        }
        self.poll_dirty = true;
        self.charge_write(self.region(addr), clock);
        self.watch_write(addr, 4, val);
        if let Some(s) = self.mem_slice_mut(addr, 4) {
            s.copy_from_slice(&val.to_be_bytes());
            return;
        }
        self.write_word_raw(addr, (val >> 16) as u16, *clock);
        self.write_word_raw(addr.wrapping_add(2), val as u16, *clock);
    }
}

impl Bus for AmigaBus {
    #[inline(always)]
    fn read8(&mut self, addr: u32, clock: &mut u64) -> u8 {
        match self.fast::<1>(addr, clock) {
            Some(m) => m[0],
            None => self.read8_far(addr, clock),
        }
    }

    #[inline(always)]
    fn read16(&mut self, addr: u32, clock: &mut u64) -> u16 {
        match self.fast(addr, clock) {
            Some(m) => u16::from_be_bytes(*m),
            None => self.read16_far(addr, clock),
        }
    }

    #[inline(always)]
    fn read32(&mut self, addr: u32, clock: &mut u64) -> u32 {
        match self.fast(addr, clock) {
            Some(m) => u32::from_be_bytes(*m),
            None => self.read32_far(addr, clock),
        }
    }

    const COHERENT_CODE: bool = true;

    #[inline(always)]
    fn write8(&mut self, addr: u32, val: u8, clock: &mut u64) {
        self.poll_dirty = true;
        if self.watch.is_none() {
            if let Some(m) = self.fast(addr, clock) {
                *m = val.to_be_bytes();
                return;
            }
        }
        self.write8_far(addr, val, clock);
    }

    #[inline(always)]
    fn write16(&mut self, addr: u32, val: u16, clock: &mut u64) {
        self.poll_dirty = true;
        if self.watch.is_none() {
            if let Some(m) = self.fast(addr, clock) {
                *m = val.to_be_bytes();
                return;
            }
        }
        self.write16_far(addr, val, clock);
    }

    #[inline(always)]
    fn write32(&mut self, addr: u32, val: u32, clock: &mut u64) {
        self.poll_dirty = true;
        if self.watch.is_none() {
            if let Some(m) = self.fast(addr, clock) {
                *m = val.to_be_bytes();
                return;
            }
        }
        self.write32_far(addr, val, clock);
    }

    fn reset_devices(&mut self, _clock: &mut u64) {
        // The RESET line returns the chipset, CIAs (and with them the overlay) and the
        // Autoconfig boards to their unconfigured state. RAM contents survive.
        self.reset();
    }
}

impl chipset::display::CopperBus for AmigaBus {
    fn copper_read(&self, addr: u32) -> u16 {
        let i = (addr as usize & !1) & (CHIP_SIZE - 1);
        u16::from_be_bytes([self.chip[i], self.chip[i + 1]])
    }

    fn blitter_done_h(&self) -> u32 {
        let end = self.custom.blit_end;
        if end <= self.line_start {
            0
        } else {
            ((end - self.line_start).div_ceil(chipset::timing::CPU_PER_CCK)).min(0xFFFF) as u32
        }
    }

    fn refresh_busy(&self, line: u32, from_h: u32, busy: &mut [bool]) {
        // The registers as they will be after this line's copper writes so far.
        let mut regs = self.custom.regs;
        let mut dmacon = self.custom.dmacon;
        let mut high_valid = self.custom.diwhigh_valid;
        for &(h, reg, v) in &self.copper_events {
            if h > from_h {
                continue;
            }
            match reg {
                0x096 => {
                    if v & 0x8000 != 0 {
                        dmacon |= v & 0x7FFF;
                    } else {
                        dmacon &= !v;
                    }
                }
                0x08E | 0x090 => {
                    regs[(reg >> 1) as usize] = v;
                    high_valid = false;
                }
                0x1E4 => {
                    regs[(reg >> 1) as usize] = v;
                    high_valid = true;
                }
                r if chipset::display::affects_fetch_slots(r) => regs[(r >> 1) as usize] = v,
                _ => {}
            }
        }
        let mut now = vec![false; busy.len()];
        chipset::display::bitplane_busy(line, &regs, dmacon, high_valid, &mut now);
        let from = (from_h as usize).min(busy.len());
        busy[from..].copy_from_slice(&now[from..]);
    }

    fn copper_write(&mut self, reg: u32, value: u16, hpos: u32) -> Option<u32> {
        match reg {
            // Blitter registers act at once: a blit the copper starts runs from its
            // position on the line (a later WAIT may wait for it to finish).
            0x040..=0x076 => {
                let clock = self.line_start + hpos as u64 * chipset::timing::CPU_PER_CCK;
                self.custom_write_at(reg, value, Some(clock));
                None
            }
            0x088 => {
                self.custom.write(reg, value);
                Some(self.cop_lc(1))
            }
            0x08A => {
                self.custom.write(reg, value);
                Some(self.cop_lc(2))
            }
            // The copper's own pointers take effect at once (later instructions use them).
            0x080..=0x086 => {
                self.custom_write(reg, value);
                None
            }
            _ => {
                // Everything else lands at its position along the line (process_line).
                self.copper_events.push((hpos, reg, value));
                None
            }
        }
    }
}

/// Display registers the beam reads along the line (bitplane setup and pointers,
/// colours): a CPU write to one is queued at its position (see custom_write_at).
fn cpu_display_reg(reg: u32) -> bool {
    matches!(reg, 0x08E | 0x090 | 0x092 | 0x094 | 0x100..=0x10E | 0x1E4 | 0x1FC)
        || (0x0E0..0x100).contains(&reg)
        || (0x180..0x1C0).contains(&reg)
}

fn aud_trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AMIGA_AUD_TRACE").is_some())
}

/// AMIGA_COPPER_TRACE=<line, hex>: log that line's copper writes every frame.
fn copper_trace_line() -> Option<u32> {
    static L: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *L.get_or_init(|| std::env::var("AMIGA_COPPER_TRACE").ok().and_then(|v| u32::from_str_radix(&v, 16).ok()))
}

/// Debug switches read from the environment once (e.g. AMIGA_NO_SPRITES=1).
fn debug_flag(name: &'static str) -> bool {
    use std::sync::{Mutex, OnceLock};
    // Usually none is set: answer that without a lock (this is asked on hot paths).
    static ANY: OnceLock<bool> = OnceLock::new();
    if !*ANY.get_or_init(|| std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("AMIGA_"))) {
        return false;
    }
    static FLAGS: OnceLock<Mutex<Vec<(&'static str, bool)>>> = OnceLock::new();
    let m = FLAGS.get_or_init(|| Mutex::new(Vec::new()));
    let mut v = m.lock().unwrap();
    if let Some(&(_, on)) = v.iter().find(|(n, _)| *n == name) {
        return on;
    }
    let on = std::env::var_os(name).is_some();
    v.push((name, on));
    on
}

static INPUT_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// AMIGA_REG_TRACE=102,0E0,...: log writes to those registers (frame, line, writer).
fn reg_trace() -> Option<&'static Vec<u32>> {
    static L: std::sync::OnceLock<Option<Vec<u32>>> = std::sync::OnceLock::new();
    L.get_or_init(|| {
        std::env::var("AMIGA_REG_TRACE").ok().map(|v| v.split(',').filter_map(|r| u32::from_str_radix(r.trim(), 16).ok()).collect())
    })
    .as_ref()
}

impl AmigaBus {
    /// Snapshot of the bus and everything on it. The Kickstart ROM isn't included (the
    /// machine checks it matches); debugging aids, scratch buffers and the memory map
    /// (rebuilt) aren't state.
    pub fn save_state(&self, w: &mut snap::Writer) {
        w.tag(b"BUS ");
        snap::Bytes::save(&self.chip, w);
        snap::Bytes::save(&self.z2, w);
        w.put(&self.cia_a);
        w.put(&self.cia_b);
        w.tag(b"CUST");
        w.put(&self.custom);
        w.tag(b"GAYL");
        w.put(&self.gayle);
        w.tag(b"MISC");
        w.put(&self.autoconfig);
        w.put(&(self.guest_exit, self.cur_pc, self.line_content, self.bus_wait));
        w.put(&self.blit_pending);
        w.put(&self.blit_span);
        w.put(&self.trace_pos);
        w.put(&self.copper);
        w.put(&self.sprites);
        w.put(&(self.write_clock, self.line_start, self.audio_done));
        w.put(&self.copper_events);
        w.put(&self.paula);
        w.put(&self.floppy);
        w.put(&self.cop_busy);
        w.put(&self.cpu_busy);
        w.put(&(self.z2_base, self.overlay));
    }

    pub fn load_state(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        r.tag(b"BUS ")?;
        snap::Bytes::load_exact(&mut self.chip, r)?;
        snap::Bytes::load_exact(&mut self.z2, r)?;
        r.get(&mut self.cia_a)?;
        r.get(&mut self.cia_b)?;
        r.tag(b"CUST")?;
        r.get(&mut self.custom)?;
        r.tag(b"GAYL")?;
        r.get(&mut self.gayle)?;
        r.tag(b"MISC")?;
        r.get(&mut self.autoconfig)?;
        let mut v = (false, 0u32, false, 0u64);
        r.get(&mut v)?;
        (self.guest_exit, self.cur_pc, self.line_content, self.bus_wait) = v;
        r.get(&mut self.blit_pending)?;
        r.get(&mut self.blit_span)?;
        r.get(&mut self.trace_pos)?;
        r.get(&mut self.copper)?;
        r.get(&mut self.sprites)?;
        let mut t = (0u64, 0u64, 0u32);
        r.get(&mut t)?;
        (self.write_clock, self.line_start, self.audio_done) = t;
        r.get(&mut self.copper_events)?;
        r.get(&mut self.paula)?;
        self.paula.out.clear();
        r.get(&mut self.floppy)?;
        r.get(&mut self.cop_busy)?;
        r.get(&mut self.cpu_busy)?;
        let mut z = (None, false);
        r.get(&mut z)?;
        (self.z2_base, self.overlay) = z;
        self.poll_dirty = true;
        self.rebuild_map();
        Ok(())
    }
}

#[cfg(test)]
mod blit_timing_tests {
    use super::*;

    #[test]
    fn a_blits_writes_reach_memory_over_its_run() {
        let mut bus = AmigaBus::new(vec![0u8; 0x80000]);
        // Two words written at once by a blit taking 100 clocks from clock 1000.
        bus.blit_schedule(&[(0x10_0100, 0x0000, 0x1111), (0x10_0102, 0x0000, 0x2222)], 1000, 100);
        let word = |b: &AmigaBus, a: usize| u16::from_be_bytes([b.chip[a], b.chip[a + 1]]);
        assert_eq!((word(&bus, 0x10_0100), word(&bus, 0x10_0102)), (0, 0), "taken back at the start");
        bus.blit_settle(1050);
        assert_eq!((word(&bus, 0x10_0100), word(&bus, 0x10_0102)), (0x1111, 0), "half way");
        // (Past the boot ROM overlay at the bottom of chip RAM.) The CPU reading the area sees the whole result at once.
        let mut clock = 1060;
        assert_eq!(Bus::read16(&mut bus, 0x10_0102, &mut clock), 0x2222);
    }
}
