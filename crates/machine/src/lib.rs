//! The fixed machine: A1200 (AGA, PAL) with a generic 68030 @ 28.375160 MHz (no FPU),
//! 2 MB chip RAM + 8 MB fast RAM. There are no configuration options by design.

pub mod autoconfig;
pub mod disk;
pub mod diskswap;
pub mod floppies;
pub mod floppy;
pub mod bus;
pub mod inspect;
pub mod keymap;
pub mod kicklib;
pub mod png;
pub mod rom;
pub mod scheduler;
pub mod view;
pub mod snapref;
pub mod wav;
pub mod whdload;

use std::collections::{HashMap, VecDeque};

use chipset::display::{FB_H, FB_VSTART, FB_W};
use chipset::intc::bits;
use chipset::timing::CPU_PER_LINE;
use m68030::Cpu;

pub use bus::AmigaBus;
pub use chipset::display::{FB_H as SCREEN_H, FB_W as SCREEN_W};
/// Framebuffer rows: two per line, so both fields of an interlaced screen fit.
pub const SCREEN_ROWS: usize = 2 * FB_H;
use scheduler::{Event, Scheduler};

pub struct Machine {
    pub cpu: Cpu,
    pub bus: AmigaBus,
    pub sched: Scheduler,
    /// Current raster line (0..313).
    pub line: u64,
    pub frame: u64,
    /// When enabled, counts instructions executed at each PC.
    pub pc_hist: Option<HashMap<u32, u64>>,
    /// When enabled, keeps the last `trace_len` instructions.
    pub trace: Option<VecDeque<TraceEntry>>,
    pub trace_len: usize,
    /// Stop as soon as the CPU is about to execute this address.
    pub break_pc: Option<u32>,
    /// Stop as soon as the CPU is about to execute from unmapped memory.
    pub break_unmapped: bool,
    /// Addresses to log (without stopping): every hit records the registers.
    pub log_pcs: Vec<u32>,
    pub pc_log: Vec<(u64, u32, [u32; 8], [u32; 8])>,
    pub hit_break: bool,
    keyboard: Keyboard,
    /// Last completed frame (0x00RRGGBB), FB_W x SCREEN_ROWS: two rows per line. Without
    /// interlace both rows of a line are the same; with it, each field fills its own row
    /// and the other keeps the previous field.
    pub framebuffer: Vec<u32>,
    /// The last completed frame used interlace (its two rows per line differ).
    pub interlaced: bool,
    laced_acc: bool,
    /// Part of `framebuffer` that showed the playfield in the last frame, as
    /// [x0, y0, x1, y1) (None: border only). Used to scale the picture to fill the screen.
    pub display_area: Option<[u32; 4]>,
    area_acc: Option<[u32; 4]>,
    /// First and last (exclusive) rows this frame inside the vertical display window.
    window_acc: Option<(u32, u32)>,
    /// First and last (exclusive) rows this frame whose background (border) isn't black.
    lit_acc: Option<(u32, u32)>,
    /// Rows with non-black bitplane pixels this frame (first, last + 1).
    content_acc: Option<(u32, u32)>,
    /// Framing choice for the current layout (drawn rows and display window): whether the
    /// picture is widened to the whole display window. Kept until the layout changes, so
    /// it can't flick back and forth with what's on screen.
    framing: ([u32; 4], Option<(u32, u32)>),
    /// Rows showing something in the current layout's latest frames (blank ones aside).
    content_seen: std::collections::VecDeque<(u32, u32)>,
    /// How much faster than a 28 MHz 68030 the CPU runs its own work, in sixteenths
    /// (see `CPU_SPEED`).
    pub cpu_speed: u32,
    /// Leftover fraction of a clock from running the CPU faster.
    speed_rem: u64,
    /// The CPU waits three times as long for chip RAM, the custom chips and the CIAs,
    /// as a 7 MHz 68000 does with its slower bus cycles on a 16-bit bus (two accesses
    /// for every 32-bit one): with `CPU_SPEED_A500` and stock timing, the frontend's
    /// Fixed 7 MHz.
    pub narrow_bus: bool,
    /// The last backward branch's target and the CPU's state there (see `idle`).
    idle_mark: IdleMark,
    /// CPU clocks skipped by `idle` (for measurement).
    pub idle_skipped: u64,
    /// Frame being drawn.
    back: Vec<u32>,
    /// Interrupt level Paula is asking for, and the CPU clock it started asking.
    ipl_want: (u8, u64),
    /// Level presented to the CPU.
    ipl_out: u8,
    /// Where a game on several floppies asks for a disk (see `diskswap`).
    pub swap_hooks: diskswap::Hooks,
    /// Disks asked for: (frame, what was asked, the disk put in).
    pub disk_requests: Vec<(u64, String, Option<usize>)>,
}

/// The CPU runs its own work at twice the speed of a 28 MHz 68030 (in sixteenths: 32 =
/// 2x). Like an accelerator card, this lets 3D games draw more pictures,
/// while the chipset keeps real Amiga timing so music, the 50 Hz frame and timers are
/// unaffected. Games that wait for the next frame anyway don't notice.
pub const CPU_SPEED: u32 = 32;

/// The clock `cpu_speed` counts sixteenths of: a 28 MHz 68030 (8x the colour clock).
pub const CPU_MHZ: f64 = 28.37516;

/// A stock A1200's 68020 (the frontend's Fixed speed, with `Machine::set_stock`): seven
/// sixteenths of a 28 MHz 68030's own speed. SysInfo gives 1695 Dhrystones and 1.76
/// MIPS here, against 1710 and 1.78 for a stock A1200.
pub const CPU_SPEED_SLOW: u32 = 7;

/// An A500's 7 MHz 68000 (the frontend's Fixed 7 MHz, with `Machine::set_stock` and
/// `Machine::narrow_bus`): an eighth of a 28 MHz 68030's own speed, half an A1200's
/// clock with about twice the clocks per instruction. SysInfo's speed test does 582
/// loops here against 1838 at Fixed 14 MHz, about 537 Dhrystones, against 528-539 for
/// an A500 or A600. Not cycle-exact: the speed overall, not each instruction's timing.
pub const CPU_SPEED_A500: u32 = 2;

/// The frontend's Dynamic speed (chosen per game): the CPU as fast as the host keeps up
/// with, from the usual 56 MHz to 3 times that (168 MHz). How much of a frame's 20 ms
/// the emulation may take, leaving the rest for showing the picture and playing the
/// sound, and the top speed. (224 MHz crackled now and then: a frame that suddenly
/// needs more runs further over the more the CPU has been given; 112 MHz didn't. 12 ms
/// held Alien Breed 3D 2 at 110 MHz, 10 ms at 85, 14 ms at 133 without crackling; 16 ms
/// distorted its intro's sound; a game's top speed can now be lowered if one crackles.)
pub const FASTER_BUDGET: f64 = 0.016;
pub const FASTER_MAX: u32 = CPU_SPEED * 3;

/// Dynamic: the CPU speed for the next frame, from this one's and how long it took to
/// emulate (seconds), at most `max` (the game's top speed: FASTER_MAX or lower). Up
/// while there's time to spare, down when a frame runs over; never slower than usual. A game waiting for the next frame costs next to nothing
/// however fast its CPU, so the time goes to games that draw (3D ones). The chipset,
/// and so music, timers and the 50 Hz frame, keep real time.
pub fn faster_speed(speed: u32, took: f64, max: u32) -> u32 {
    let speed = speed as f64;
    let next = if took > FASTER_BUDGET {
        // Straight down to what fits (a game starting to draw after waiting at top speed).
        speed * (FASTER_BUDGET / took).max(0.1)
    } else if took < FASTER_BUDGET * 0.9 {
        // Up until a frame takes 90% of the budget (stopping at 75% left 3D games short).
        speed * 1.06 + 1.0
    } else {
        speed
    };
    (next as u32).clamp(CPU_SPEED, max.clamp(CPU_SPEED, FASTER_MAX))
}

/// CPU clocks between Paula raising its interrupt level and the CPU seeing it
/// (about 4 colour clocks). Code that clears INTREQ and then polls INTREQR for a bit
/// relies on this: the bit is readable before the interrupt handler acknowledges it.
const IPL_DELAY: u64 = 4 * chipset::timing::CPU_PER_CCK;

/// One executed instruction, recorded before it ran.
#[derive(Clone, Debug)]
pub struct TraceEntry {
    pub pc: u32,
    /// First three words at PC.
    pub words: [u16; 3],
    pub sr: u16,
    pub d: [u32; 8],
    pub a: [u32; 8],
}

impl Machine {
    /// `kick` must already be decrypted and validated (see [`rom`]).
    pub fn new(kick: Vec<u8>) -> Self {
        let mut m = Machine {
            cpu: Cpu::new(),
            bus: AmigaBus::new(kick),
            sched: Scheduler::default(),
            line: 0,
            frame: 0,
            pc_hist: None,
            trace: None,
            trace_len: 0,
            break_pc: None,
            break_unmapped: false,
            log_pcs: Vec::new(),
            pc_log: Vec::new(),
            hit_break: false,
            keyboard: Keyboard::default(),
            framebuffer: vec![0; FB_W * SCREEN_ROWS],
            interlaced: false,
            laced_acc: false,
            display_area: None,
            area_acc: None,
            window_acc: None,
            lit_acc: None,
            content_acc: None,
            framing: ([0; 4], None),
            content_seen: Default::default(),
            cpu_speed: CPU_SPEED,
            speed_rem: 0,
            narrow_bus: false,
            idle_mark: IdleMark::default(),
            idle_skipped: 0,
            back: vec![0; FB_W * SCREEN_ROWS],
            ipl_want: (0, 0),
            ipl_out: 0,
            swap_hooks: Default::default(),
            disk_requests: Vec::new(),
        };
        m.reset();
        m
    }

    /// The picture spans the rows drawn on. A screen whose coloured background band runs
    /// right up to one edge of those rows, with a wide black margin on the other side (an
    /// intro starfield on grey whose bitplanes switch off where the band ends, black above
    /// it), gets the same margin
    /// added on the flush side, as far as the display window it set up allows, so it sits
    /// centred as it was laid out. Pictures that don't touch either edge keep their
    /// framing. The choice (rows to add above and below) is made once per layout and then
    /// kept, so pictures whose dark parts come and go keep a steady size.
    ///
    /// The same goes for a picture on black: when the rows showing anything fill most
    /// of the drawn rows but leave a blank band at one edge only (a 200-line game screen
    /// in a taller PAL display, sat on its bottom edge), the band is matched on the other
    /// side so the picture is centred.
    fn frame_area(&mut self, a: [u32; 4], window: Option<(u32, u32)>, lit: Option<(u32, u32)>, content: Option<(u32, u32)>) -> [u32; 4] {
        let Some((w0, w1)) = window else { return a };
        let layout = [a[1], a[3], w0, w1];
        if self.framing.0 != layout {
            self.framing = (layout, None);
            self.content_seen.clear();
        }
        // A screen on black is judged by what it showed over its last CONTENT_FRAMES
        // frames, so moving pictures that only briefly leave an edge blank aren't moved.
        if let Some(c) = content {
            if self.content_seen.len() == CONTENT_FRAMES {
                self.content_seen.pop_front();
            }
            self.content_seen.push_back(c);
        }
        let steady = (self.content_seen.len() == CONTENT_FRAMES)
            .then(|| self.content_seen.iter().fold((u32::MAX, 0), |(a, b), c| (a.min(c.0), b.max(c.1))));
        if self.framing.1.is_none() {
            let pad = lit
                .and_then(|l| balance_rows(a[1], a[3], l, (w0, w1)))
                .or_else(|| steady.filter(|c| fills_most(a[1], a[3], *c)).and_then(|c| balance_rows(a[1], a[3], c, (w0, w1))));
            if let Some(pad) = pad {
                self.framing.1 = Some(pad);
            }
        }
        match self.framing.1 {
            Some((up, down)) => [a[0], a[1] - up, a[2], a[3] + down],
            None => a,
        }
    }

    pub fn reset(&mut self) {
        self.bus.reset();
        self.sched = Scheduler::default();
        self.cpu.cycles = 0;
        self.ipl_want = (0, 0);
        self.ipl_out = 0;
        self.swap_hooks = Default::default();
        self.cpu.set_ipl(0);
        self.line = 0;
        self.frame = 0;
        self.sched.schedule(CPU_PER_LINE, Event::EndOfLine);
        self.cpu.reset(&mut self.bus);
    }

    /// Run until `target` CPU clocks, delivering scheduled events on time.
    pub fn run_until(&mut self, target: u64) {
        // Debugging aids (breakpoints, traces, PC logs) are checked per instruction only
        // when one is on; the usual run takes the lean loop.
        let debugging = self.break_pc.is_some()
            || self.break_unmapped
            || self.trace.is_some()
            || !self.log_pcs.is_empty()
            || self.pc_hist.is_some();
        loop {
            let next = self.sched.next_time().unwrap_or(u64::MAX).min(target);
            if !debugging {
                self.run_lean(next);
            }
            while self.cpu.cycles < next {
                let at_break = (self.break_pc == Some(self.cpu.pc) && self.cpu.instructions > 0)
                    || (self.break_unmapped && self.bus.region(self.cpu.pc) == bus::Region::Unmapped);
                if at_break && !self.hit_break {
                    self.hit_break = true;
                    return;
                }
                if let Some(t) = self.trace.as_mut() {
                    let pc = self.cpu.pc;
                    let l0 = self.bus.peek32(pc);
                    let l1 = self.bus.peek32(pc.wrapping_add(4));
                    if t.len() == self.trace_len {
                        t.pop_front();
                    }
                    t.push_back(TraceEntry {
                        pc,
                        words: [(l0 >> 16) as u16, l0 as u16, (l1 >> 16) as u16],
                        sr: self.cpu.sr(),
                        d: self.cpu.d,
                        a: self.cpu.a,
                    });
                }
                self.bus.cur_pc = self.cpu.pc;
                if !self.swap_hooks.pcs.is_empty() {
                    self.disk_wanted();
                }
                if !self.log_pcs.is_empty() && self.log_pcs.contains(&self.cpu.pc) && self.pc_log.len() < 2000 {
                    self.pc_log.push((self.frame, self.cpu.pc, self.cpu.d, self.cpu.a));
                }
                if let Some(h) = self.pc_hist.as_mut() {
                    *h.entry(self.cpu.pc).or_default() += 1;
                }
                self.step_cpu(next);
            }
            while let Some(ev) = self.sched.pop_due(self.cpu.cycles) {
                self.handle(ev);
                // A loop turn that spans an event may have read things before it.
                self.bus.poll_dirty = true;
            }
            self.update_ipl();
            if self.cpu.cycles >= target {
                return;
            }
        }
    }

    /// Run instructions until `next` with no debugging aids to check.
    fn run_lean(&mut self, next: u64) {
        while self.cpu.cycles < next {
            self.bus.cur_pc = self.cpu.pc;
            if !self.swap_hooks.pcs.is_empty() {
                self.disk_wanted();
            }
            self.step_cpu(next);
            if self.cpu.pc < self.cpu.last_pc() {
                self.idle(next);
            }
        }
    }

    /// At a backward branch (the top of a loop): if one whole turn of the loop since the
    /// last visit left the CPU exactly as it was and only read things that can't change
    /// before the next scheduler event (the end of the line), the blitter finishing or an
    /// interrupt reaching the CPU, every further turn until then would do the same. Those
    /// turns are skipped by moving the clock on by whole turns. This is a game waiting
    /// for the vertical blank, the blitter or a button; it then sees the change at the
    /// same point of its loop as it would have.
    fn idle(&mut self, next: u64) {
        let now = self.cpu.cycles;
        let mark = IdleMark { pc: self.cpu.pc, d: self.cpu.d, a: self.cpu.a, sr: self.cpu.sr(), cycles: now, instructions: self.cpu.instructions };
        let m = &self.idle_mark;
        if !self.bus.poll_dirty
            && m.pc == mark.pc
            && m.d == mark.d
            && m.a == mark.a
            && m.sr == mark.sr
            && !self.cpu.t1
            && mark.instructions - m.instructions <= IDLE_MAX_INSTRUCTIONS
            && self.ipl_out <= self.cpu.int_mask
            && self.ipl_out < 7
            && !self.bus.custom.blit_change_at(m.cycles).is_some_and(|t| t > m.cycles && t <= now)
        {
            let period = now - m.cycles;
            let per_turn = mark.instructions - m.instructions;
            let mut until = next;
            if let Some(t) = self.bus.custom.blit_change_at(now) {
                until = until.min(t);
            }
            if self.ipl_want.0 != self.ipl_out {
                until = until.min(self.ipl_want.1 + IPL_DELAY);
            }
            if period > 0 && until > now {
                let turns = (until - now) / period;
                self.cpu.cycles += turns * period;
                self.cpu.instructions += turns * per_turn;
                self.idle_skipped += turns * period;
            }
        }
        self.idle_mark = IdleMark { cycles: self.cpu.cycles, instructions: self.cpu.instructions, ..mark };
        self.bus.poll_dirty = false;
    }

    /// The CPU is about to run one of the functions a disk is asked for through: put in
    /// the disk it names (see `diskswap`).
    #[cold]
    fn disk_wanted(&mut self) {
        let pc = self.cpu.pc;
        let Some(&(_, kind)) = self.swap_hooks.pcs.iter().find(|&&(p, _)| p == pc) else { return };
        let Some(text) = diskswap::request_text(kind, &self.cpu.d, &self.cpu.a, &self.bus) else { return };
        let disks = &self.bus.floppy.disks;
        let want = if kind == diskswap::Kind::DosPath {
            // Only a path on one of the game's own volumes (not DF0:, RAM: or an assign).
            let volume = text.trim_end_matches(':');
            disks.iter().position(|d| !d.name.is_empty() && d.name.eq_ignore_ascii_case(volume))
        } else {
            floppies::wanted_disk(&text, disks)
        };
        if kind == diskswap::Kind::DosPath && (want.is_none() || want == self.bus.floppy.inserted) {
            return;
        }
        if let Some(i) = want {
            self.bus.floppy.insert(i);
        }
        if self.disk_requests.len() < 100 {
            self.disk_requests.push((self.frame, text, want));
        }
    }

    /// One instruction, at the machine's CPU speed; a stopped or halted CPU waits for `next`.
    #[inline(always)]
    fn step_cpu(&mut self, next: u64) {
        let (c0, w0) = (self.cpu.cycles, self.bus.bus_wait);
        self.cpu.step(&mut self.bus);
        if self.cpu_speed != 16 {
            // The CPU's own part of the instruction (decoding, the caches, fast RAM
            // and ROM) runs faster; its accesses to chip RAM, the custom chips and
            // the CIAs still take real time, so DMA, sound and timers are unchanged.
            let d = self.cpu.cycles - c0;
            let wait = (self.bus.bus_wait - w0).min(d);
            let own = (d - wait) * 16 + self.speed_rem;
            let speed = self.cpu_speed.max(1) as u64;
            self.speed_rem = own % speed;
            let wait = if self.narrow_bus { wait * 3 } else { wait };
            self.cpu.cycles = c0 + wait + own / speed;
        }
        self.update_ipl();
        if self.cpu.stopped && self.bus.custom.intc.ipl() <= self.cpu.int_mask {
            self.cpu.cycles = next;
        }
        if self.cpu.halted {
            self.cpu.cycles = next;
        }
    }

    /// The last frame shows nothing: every pixel is the same colour (a black or plain
    /// screen, display off or not).
    pub fn picture_blank(&self) -> bool {
        let first = self.framebuffer[0];
        self.framebuffer.iter().all(|&p| p == first)
    }

    /// Pass Paula's interrupt level to the CPU: a higher level after IPL_DELAY, a lower
    /// one at once.
    #[inline]
    fn update_ipl(&mut self) {
        let want = self.bus.custom.intc.ipl();
        if want == self.ipl_want.0 && want == self.ipl_out {
            return;
        }
        let now = self.cpu.cycles;
        if want != self.ipl_want.0 {
            self.ipl_want = (want, now);
        }
        if want < self.ipl_out || (want > self.ipl_out && now >= self.ipl_want.1 + IPL_DELAY) {
            self.ipl_out = want;
            self.cpu.set_ipl(want);
        }
    }

    /// Run one PAL frame (313 lines, or 312 for a short frame).
    pub fn run_frame(&mut self) {
        let start_frame = self.frame;
        while self.frame == start_frame && !self.hit_break {
            let t = self.sched.next_time().unwrap_or(self.cpu.cycles + CPU_PER_LINE);
            self.run_until(t);
        }
    }

    fn handle(&mut self, ev: (u64, Event)) {
        let (when, kind) = ev;
        match kind {
            Event::EndOfLine => {
                // The line that just ended: run the copper for it, then draw it.
                let l = self.line as u32;
                self.bus.trace_pos = (self.frame, l + 1);
                // The running blit's writes made by the middle of this line show on it.
                self.bus.blit_settle(when.saturating_sub(CPU_PER_LINE / 2));
                self.bus.copper_line(l);
                if l >= FB_VSTART && ((l - FB_VSTART) as usize) < FB_H {
                    let row = (l - FB_VSTART) as usize;
                    let laced = self.bus.custom.laced();
                    // Long field: the upper row of the pair; short field: the lower one.
                    let (mine, other) = match (laced, self.bus.custom.lof) {
                        (false, _) | (true, true) => (2 * row, 2 * row + 1),
                        (true, false) => (2 * row + 1, 2 * row),
                    };
                    let mut out = std::mem::take(&mut self.back);
                    let drawn = self.bus.process_line(l, Some(&mut out[mine * FB_W..(mine + 1) * FB_W]));
                    if laced {
                        // Keep the other field's line from the previous frame.
                        self.laced_acc = true;
                        out[other * FB_W..(other + 1) * FB_W].copy_from_slice(&self.framebuffer[other * FB_W..(other + 1) * FB_W]);
                    } else {
                        out.copy_within(mine * FB_W..(mine + 1) * FB_W, other * FB_W);
                    }
                    // Rows whose background (the border at the far left) isn't black: a
                    // coloured band the picture sits on.
                    if out[mine * FB_W] & 0xFF_FFFF != 0 {
                        let r = row as u32;
                        self.lit_acc = Some(match self.lit_acc {
                            None => (r, r + 1),
                            Some((a, b)) => (a.min(r), b.max(r + 1)),
                        });
                    }
                    if self.bus.line_content {
                        let r = row as u32;
                        self.content_acc = Some(match self.content_acc {
                            None => (r, r + 1),
                            Some((a, b)) => (a.min(r), b.max(r + 1)),
                        });
                    }
                    let (vstart, vstop, _, _) = chipset::display::display_window(&self.bus.custom.regs, self.bus.custom.diwhigh_valid);
                    if (vstart..vstop).contains(&l) {
                        let r = row as u32;
                        self.window_acc = Some(match self.window_acc {
                            None => (r, r + 1),
                            Some((a, b)) => (a.min(r), b.max(r + 1)),
                        });
                    }
                    if let Some((x0, x1)) = drawn {
                        let r = row as u32;
                        self.area_acc = Some(match self.area_acc {
                            None => [x0, r, x1, r + 1],
                            Some(a) => [a[0].min(x0), a[1].min(r), a[2].max(x1), a[3].max(r + 1)],
                        });
                    }
                    self.back = out;
                } else {
                    self.bus.process_line(l, None);
                }
                self.bus.audio_line(when);
                self.bus.blit_line(when);
                self.bus.sync_cias(when);
                self.bus.floppy_line();
                self.keyboard_line();
                // CIA-B TOD counts horizontal syncs, CIA-A TOD counts vertical syncs.
                self.bus.cia_b.tick_tod();
                self.line += 1;
                // A long frame has 313 lines, a short one 312 (LOF, see Custom::lof).
                if self.line >= self.bus.custom.frame_lines() {
                    self.line = 0;
                    self.bus.custom.frame_line0 = when / CPU_PER_LINE;
                    self.frame += 1;
                    self.bus.custom.intc.request(bits::VERTB);
                    self.bus.custom.new_frame();
                    self.interlaced = std::mem::take(&mut self.laced_acc);
                    self.bus.cia_a.tick_tod();
                    std::mem::swap(&mut self.framebuffer, &mut self.back);
                    let window = self.window_acc.take();
                    let lit = self.lit_acc.take();
                    let content = self.content_acc.take();
                    let area = self.area_acc.take();
                    self.display_area = area.map(|a| self.frame_area(a, window, lit, content));
                    self.bus.copper_vblank();
                    if self.bus.floppy.disks.len() > 1 {
                        self.swap_hooks.resolve(&self.bus);
                    }
                }
                self.bus.begin_line(self.line as u32);
                self.bus.custom.pot_line();
                self.bus.rethink_interrupts();
                self.sched.schedule(when + CPU_PER_LINE, Event::EndOfLine);
            }
        }
    }
}

/// The longest loop (in instructions per turn) `Machine::idle` looks at.
const IDLE_MAX_INSTRUCTIONS: u64 = 32;

/// The CPU at the top of a loop (see `Machine::idle`).
#[derive(Default, Clone, Copy)]
struct IdleMark {
    pc: u32,
    d: [u32; 8],
    a: [u32; 8],
    sr: u16,
    cycles: u64,
    instructions: u64,
}

/// Frames of a layout a picture on black is watched before it is centred.
const CONTENT_FRAMES: usize = 50;

/// Blank rows on one side of a picture, with none on the other, before it is centred.
const MIN_IMBALANCE: u32 = 16;

/// Rows to add (above, below) to the drawn rows `top..bottom` so the lit rows `lit` sit
/// centred: only when the picture is flush with one edge and has at least
/// MIN_IMBALANCE blank rows at the other, and never past the display window `window`.
fn balance_rows(top: u32, bottom: u32, lit: (u32, u32), window: (u32, u32)) -> Option<(u32, u32)> {
    let (c0, c1) = (lit.0.max(top), lit.1.min(bottom));
    if c0 >= c1 {
        return None;
    }
    let (above, below) = (c0 - top, bottom - c1);
    if below == 0 && above >= MIN_IMBALANCE && window.1 > bottom {
        Some((0, above.min(window.1 - bottom)))
    } else if above == 0 && below >= MIN_IMBALANCE && window.0 < top {
        Some((below.min(top - window.0), 0))
    } else {
        None
    }
}

/// The rows `rows` showing something cover at least three quarters of the drawn rows
/// `top..bottom`: a whole screen with a blank edge, not a little text on black.
fn fills_most(top: u32, bottom: u32, rows: (u32, u32)) -> bool {
    let (c0, c1) = (rows.0.max(top), rows.1.min(bottom));
    c1 > c0 && (c1 - c0) * 4 >= (bottom - top) * 3
}

/// Amiga keyboard as seen through CIA-A's serial port: one key code at a time, the next
/// one only after the computer's handshake (or a timeout, like the real keyboard).
#[derive(Default)]
struct Keyboard {
    queue: std::collections::VecDeque<u8>,
    waiting: bool,
    wait_lines: u32,
    seen_events: u32,
    /// Lines since the last key was sent.
    since_last: u32,
    /// The last key sent (its code, without the key-up flag). Not kept in snapshots
    /// (older ones would no longer load); unknown, the next key waits the longer gap.
    last_key: Option<u8>,
}

snap::fields!(Keyboard { queue, waiting, wait_lines, seen_events, since_last });

/// Spacing between a key's own events (about 20 ms): a press and its release reach the
/// game at least a frame apart, so a quick tap is never missed by a game that looks once
/// a frame.
const KEY_GAP_LINES: u32 = 312;

/// Spacing between different keys' events (about 1 ms, as the real keyboard sends keys
/// pressed together): two keys pressed at once, such as a pinball game's two flippers,
/// reach the game together, not a frame apart.
const OTHER_KEY_GAP_LINES: u32 = 16;

/// 143 ms of lines: the keyboard's handshake timeout.
const KEY_TIMEOUT_LINES: u32 = 143 * 15_625 / 1000;

impl Machine {
    /// Queue an Amiga raw key code (0x00-0x67) press or release.
    pub fn key(&mut self, code: u8, pressed: bool) {
        if self.keyboard.queue.len() < 4096 {
            self.keyboard.queue.push_back((code & 0x7F) | if pressed { 0 } else { 0x80 });
        }
    }

    /// Stock A1200 timing (or not), for the frontend's Fixed speed with `CPU_SPEED_SLOW`: the
    /// CPU sits on the motherboard, so a chip RAM access takes one memory cycle, and
    /// fast RAM is made as slow as chip RAM, waiting for the same free slots. The 8 MB
    /// stays, so games and WHDLoad have the memory they want (no low-memory fallbacks:
    /// Zeewolf blanking its screen while it shuffles memory, WHDLoad loading files as
    /// the game goes), while the CPU runs as a stock A1200's, busy screens slowing it as
    /// on the real machine. Can change at any time.
    pub fn set_stock(&mut self, on: bool) {
        self.bus.stock = on;
    }

    /// Relative mouse movement in Amiga counter units.
    pub fn mouse_move(&mut self, dx: i32, dy: i32) {
        self.bus.custom.mouse_move(dx, dy);
    }

    /// Mouse buttons (port 1).
    pub fn mouse_buttons(&mut self, left: bool, right: bool) {
        self.set_fire(6, left);
        let p2 = self.bus.custom.pot_lines & 0x4000 == 0;
        self.bus.custom.pot_buttons(right, p2);
    }

    /// Digital joystick in port 2, with its fire buttons.
    pub fn joystick(&mut self, up: bool, down: bool, left: bool, right: bool, fire: bool, fire2: bool) {
        self.bus.custom.joystick(up, down, left, right);
        self.set_fire(7, fire);
        let p1 = self.bus.custom.pot_lines & 0x0400 == 0;
        self.bus.custom.pot_buttons(p1, fire2);
    }

    fn set_fire(&mut self, bit: u8, pressed: bool) {
        let a = &mut self.bus.cia_a.port_a_in;
        if pressed {
            *a &= !(1 << bit);
        } else {
            *a |= 1 << bit;
        }
    }

    fn keyboard_line(&mut self) {
        let kb = &mut self.keyboard;
        let events = self.bus.cia_a.sp_output_events;
        kb.since_last = kb.since_last.saturating_add(1);
        if kb.waiting {
            kb.wait_lines += 1;
            if events != kb.seen_events || kb.wait_lines > KEY_TIMEOUT_LINES {
                if key_trace() && events == kb.seen_events {
                    eprintln!("  handshake timeout");
                }
                kb.waiting = false;
                kb.seen_events = events;
            }
            return;
        }
        // Send only while the CIA's serial port is an input, and not too fast.
        let Some(&next) = kb.queue.front() else { return };
        let gap = if kb.last_key.is_some_and(|k| k != next & 0x7F) { OTHER_KEY_GAP_LINES } else { KEY_GAP_LINES };
        if self.bus.cia_a.ta.cr & 0x40 != 0 || kb.since_last < gap {
            return;
        }
        if let Some(k) = kb.queue.pop_front() {
            kb.last_key = Some(k & 0x7F);
            if key_trace() {
                eprintln!("key {k:02X} frame {} line {} ICRmask {:02X} CRA {:02X}", self.frame, self.line, self.bus.cia_a.icr_mask, self.bus.cia_a.ta.cr);
            }
            // Transmitted bit order 6..0,7 (key-up flag last), active low.
            self.bus.cia_a.sdr = !k.rotate_left(1);
            self.bus.cia_a.raise(chipset::cia::ICR_SP);
            kb.waiting = true;
            kb.wait_lines = 0;
            kb.since_last = 0;
            kb.seen_events = events;
            self.bus.rethink_interrupts();
        }
    }
}

/// AMIGA_KEY_TRACE set: log keyboard transfers (read once).
fn key_trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AMIGA_KEY_TRACE").is_some())
}


/// Snapshot file contents start with this, then a format version.
const SNAP_MAGIC: &[u8; 8] = b"BOOTBLK\x1A";
const SNAP_VERSION: u32 = 2;

/// FNV-1a: a quick fingerprint of the Kickstart a snapshot was made with.
fn fingerprint(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3))
}

impl Machine {
    /// The whole machine as it is now (call between frames), compressed: memory, CPU,
    /// chips, the hard disk with the game on it, the picture being shown. `dict` is data
    /// the snapshot may refer to rather than store (see `snapref`); `refs` is given the
    /// record of which parts of it were used (`snap::lz::compress_tracked`) and returns
    /// their description, stored as it is for `snapshot_refs` to read back.
    pub fn save_state(&self, dict: &[u8], refs: impl FnOnce(&[bool]) -> Vec<u8>) -> Vec<u8> {
        let mut w = snap::Writer::default();
        w.tag(b"MACH");
        w.put(&fingerprint(&self.bus.kick));
        w.put(&self.cpu);
        self.bus.save_state(&mut w);
        w.tag(b"SCHD");
        w.put(&self.sched);
        w.put(&(self.line, self.frame));
        w.put(&self.keyboard);
        w.put(&(self.interlaced, self.laced_acc));
        w.put(&(self.display_area, self.area_acc, self.window_acc, self.lit_acc));
        w.put(&self.content_acc);
        w.put(&self.framing);
        w.put(&self.content_seen);
        w.put(&(self.speed_rem, self.ipl_want, self.ipl_out));
        // The frame being drawn is redrawn in full; only the one shown matters.
        w.put(&self.framebuffer);
        w.tag(b"END ");
        let mut out = SNAP_MAGIC.to_vec();
        out.extend_from_slice(&SNAP_VERSION.to_le_bytes());
        out.extend_from_slice(&fingerprint(&self.bus.kick).to_le_bytes());
        let (packed, used) = snap::lz::compress_tracked(&w.buf, dict);
        let refs = refs(&used);
        out.extend_from_slice(&(refs.len() as u32).to_le_bytes());
        out.extend_from_slice(&refs);
        out.extend_from_slice(&packed);
        out
    }

    /// The header of a snapshot: (Kickstart fingerprint, `refs` as given to save_state,
    /// the compressed rest).
    fn snapshot_parts(data: &[u8]) -> snap::Result<(u64, &[u8], &[u8])> {
        let short = || snap::Error("snapshot is cut short".into());
        let body = data
            .strip_prefix(SNAP_MAGIC.as_slice())
            .ok_or_else(|| snap::Error("not a Bootblock snapshot".into()))?;
        let (ver, body) = body.split_at_checked(4).ok_or_else(short)?;
        if u32::from_le_bytes(ver.try_into().unwrap()) != SNAP_VERSION {
            return Err(snap::Error("snapshot is from another version of Bootblock".into()));
        }
        let (kick, body) = body.split_at_checked(8).ok_or_else(short)?;
        let (n, body) = body.split_at_checked(4).ok_or_else(short)?;
        let (refs, rest) = body.split_at_checked(u32::from_le_bytes(n.try_into().unwrap()) as usize).ok_or_else(short)?;
        Ok((u64::from_le_bytes(kick.try_into().unwrap()), refs, rest))
    }

    /// The `refs` a snapshot was saved with, to rebuild its dictionary for `load_state`.
    pub fn snapshot_refs(data: &[u8]) -> snap::Result<&[u8]> {
        Ok(Self::snapshot_parts(data)?.1)
    }

    /// Return to a state from `save_state`, given the same `dict`. On an error the
    /// machine is left as it was.
    pub fn load_state(&mut self, data: &[u8], dict: &[u8]) -> snap::Result<()> {
        let (kick, _, packed) = Self::snapshot_parts(data)?;
        if kick != fingerprint(&self.bus.kick) {
            return Err(snap::Error("snapshot was made with a different Kickstart ROM".into()));
        }
        let body = snap::lz::decompress(packed, dict).ok_or_else(|| snap::Error("snapshot is damaged".into()))?;
        let mut r = snap::Reader::new(&body);
        // Into a fresh machine, so a damaged file can't leave this one half changed.
        let mut m = Machine::new(self.bus.kick.clone());
        m.cpu_speed = self.cpu_speed;
        m.narrow_bus = self.narrow_bus;
        m.bus.stock = self.bus.stock;
        // The game's floppies (a snapshot keeps only those written to).
        m.bus.floppy.disks = self.bus.floppy.disks.clone();
        r.tag(b"MACH")?;
        let mut kick = 0u64;
        r.get(&mut kick)?;
        r.get(&mut m.cpu)?;
        m.bus.load_state(&mut r)?;
        r.tag(b"SCHD")?;
        r.get(&mut m.sched)?;
        let mut lf = (0u64, 0u64);
        r.get(&mut lf)?;
        (m.line, m.frame) = lf;
        // The frame's first line, counted back from the line now running (the one the
        // next end-of-line event closes).
        let running = m.sched.time_of(Event::EndOfLine).map_or(m.cpu.cycles / CPU_PER_LINE, |t| (t / CPU_PER_LINE).saturating_sub(1));
        m.bus.custom.frame_line0 = running.saturating_sub(m.line);
        r.get(&mut m.keyboard)?;
        let mut l = (false, false);
        r.get(&mut l)?;
        (m.interlaced, m.laced_acc) = l;
        let mut a = (None, None, None, None);
        r.get(&mut a)?;
        (m.display_area, m.area_acc, m.window_acc, m.lit_acc) = a;
        r.get(&mut m.content_acc)?;
        r.get(&mut m.framing)?;
        r.get(&mut m.content_seen)?;
        let mut t = (0u64, (0u8, 0u64), 0u8);
        r.get(&mut t)?;
        (m.speed_rem, m.ipl_want, m.ipl_out) = t;
        r.get(&mut m.framebuffer)?;
        m.back = m.framebuffer.clone();
        r.tag(b"END ")?;
        if !r.at_end() {
            return Err(snap::Error("snapshot has unexpected data at the end".into()));
        }
        // Debugging aids carry on as they were.
        m.pc_hist = self.pc_hist.take();
        m.trace = self.trace.take();
        m.trace_len = self.trace_len;
        m.break_pc = self.break_pc;
        m.break_unmapped = self.break_unmapped;
        m.log_pcs = std::mem::take(&mut self.log_pcs);
        m.bus.watch = self.bus.watch;
        m.bus.stub_log = self.bus.stub_log.take();
        *self = m;
        Ok(())
    }
}

#[cfg(test)]
mod framing_tests {
    use super::balance_rows;

    #[test]
    fn only_pictures_flush_with_one_edge_are_centred() {
        // Starfield: drawn 18..242, lit from 49 to the bottom edge, window to 274.
        assert_eq!(balance_rows(18, 242, (49, 242), (18, 274)), Some((0, 31)));
        // Never past the window.
        assert_eq!(balance_rows(18, 242, (49, 242), (18, 250)), Some((0, 8)));
        // Wing Commander's story screen: lit 103..167 inside 82..209, touching neither
        // edge, with a full-height window: left alone.
        assert_eq!(balance_rows(82, 209, (103, 167), (0, 286)), None);
        // Small margins are left alone.
        assert_eq!(balance_rows(20, 220, (30, 220), (0, 286)), None);
    }

    #[test]
    fn a_short_screen_on_black_is_centred() {
        use super::fills_most;
        // Elvira: drawn 18..246, the game screen 46..246, window to the bottom.
        assert!(fills_most(18, 246, (46, 246)));
        assert_eq!(balance_rows(18, 246, (46, 246), (0, 286)), Some((0, 28)));
        // A line of text at the bottom of a black screen is not a whole screen.
        assert!(!fills_most(18, 274, (230, 274)));
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::Machine;

    #[test]
    fn a_restored_machine_runs_on_identically() {
        // A ROM that loops forever (BRA.S *) at its reset PC, so the machine runs.
        let mut kick = vec![0u8; 0x80000];
        kick[0..8].copy_from_slice(&[0x00, 0x00, 0x10, 0x00, 0x00, 0xF8, 0x00, 0x08]);
        kick[8..10].copy_from_slice(&[0x60, 0xFE]);
        let mut a = Machine::new(kick.clone());
        for _ in 0..3 {
            a.run_frame();
        }
        let snap = a.save_state(&[1, 2, 3], |_| b"refs".to_vec());
        let mut b = Machine::new(kick.clone());
        assert_eq!(Machine::snapshot_refs(&snap).unwrap(), b"refs");
        b.load_state(&snap, &[1, 2, 3]).unwrap();
        assert_eq!(b.save_state(&[1, 2, 3], |_| b"refs".to_vec()), snap, "restoring then saving gives the same snapshot");
        for _ in 0..3 {
            a.run_frame();
            b.run_frame();
        }
        assert_eq!(a.save_state(&[], |_| Vec::new()), b.save_state(&[], |_| Vec::new()), "and the machines run on in step");
        // A snapshot from another Kickstart, or a damaged one, is refused and changes nothing.
        let mut other = kick.clone();
        other[100] = 1;
        let mut c = Machine::new(other);
        let before = c.save_state(&[], |_| Vec::new());
        assert!(c.load_state(&snap, &[1, 2, 3]).is_err());
        assert!(b.load_state(&snap[..snap.len() / 2], &[1, 2, 3]).is_err());
        assert_eq!(c.save_state(&[], |_| Vec::new()), before);
    }
}

#[cfg(test)]
mod faster_tests {
    use super::*;

    #[test]
    fn faster_follows_the_time_a_frame_takes() {
        // Time to spare: up a little each frame, up to the top speed.
        let mut s = CPU_SPEED;
        for _ in 0..200 {
            s = faster_speed(s, 0.002, FASTER_MAX);
        }
        assert_eq!(s, FASTER_MAX);
        // 168 MHz at most (3x the usual 56).
        assert_eq!(FASTER_MAX, 96);
        assert_eq!(faster_speed(FASTER_MAX, 0.0001, FASTER_MAX), FASTER_MAX);
        // A lower top speed: held there, and come down to at once.
        assert_eq!(faster_speed(60, 0.0001, 64), 64);
        assert_eq!(faster_speed(FASTER_MAX, 0.0001, 64), 64);
        // A frame far over: straight down to about what fits.
        assert_eq!(faster_speed(64, FASTER_BUDGET * 1.25, FASTER_MAX), 51);
        // Never below the usual speed; steady in between.
        assert_eq!(faster_speed(CPU_SPEED, 1.0, FASTER_MAX), CPU_SPEED);
        assert_eq!(faster_speed(50, FASTER_BUDGET * 0.95, FASTER_MAX), 50);
        assert!(faster_speed(50, FASTER_BUDGET * 0.85, FASTER_MAX) > 50, "still room: up");
    }
}
