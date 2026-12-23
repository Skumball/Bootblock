use crate::cache::{ICache, CACR_CEI, CACR_CI, CACR_EI, CACR_FI, CACR_MASK};
use crate::fast;
use crate::vector;
use crate::Bus;

/// One CPU exception (interrupts excluded), for diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct ExceptionRecord {
    pub vector: u8,
    /// Address of the instruction that caused it.
    pub pc: u32,
    pub opcode: u16,
    /// SR before the exception.
    pub sr: u16,
    /// Instruction count when it happened.
    pub instruction: u64,
}

/// Records kept at most (the first ones are the interesting ones).
pub const EXCEPTION_LOG_MAX: usize = 200_000;

/// 68030 MMU registers. Stored and readable, never used for translation.
#[derive(Clone, Copy, Default, Debug)]
pub struct MmuRegs {
    pub tc: u32,
    pub srp: u64,
    pub crp: u64,
    pub tt0: u32,
    pub tt1: u32,
    pub mmusr: u16,
}

/// The one-longword prefetch buffer.
#[derive(Clone, Copy)]
struct Prefetch {
    /// Its address, or odd when it's empty.
    addr: u32,
    data: u32,
}

const EMPTY: u32 = 1;

impl Default for Prefetch {
    fn default() -> Self {
        Prefetch { addr: EMPTY, data: 0 }
    }
}

/// In snapshots, an address, the longword and whether it's there.
impl snap::Snap for Prefetch {
    fn save(&self, w: &mut snap::Writer) {
        (self.addr & !EMPTY).save(w);
        self.data.save(w);
        (self.addr & EMPTY == 0).save(w);
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut valid = false;
        self.addr.load(r)?;
        self.data.load(r)?;
        valid.load(r)?;
        if !valid {
            self.addr = EMPTY;
        }
        Ok(())
    }
}

pub struct Cpu {
    pub d: [u32; 8],
    /// a[7] is always the *active* stack pointer.
    pub a: [u32; 8],
    pub pc: u32,

    // Status register, split into fields.
    pub t1: bool,
    pub t0: bool,
    pub s: bool,
    pub m: bool,
    pub int_mask: u8,
    pub x: bool,
    pub n: bool,
    pub z: bool,
    pub v: bool,
    pub c: bool,

    /// Inactive stack pointers (the active one lives in a[7]).
    pub usp: u32,
    pub isp: u32,
    pub msp: u32,

    pub vbr: u32,
    pub sfc: u32,
    pub dfc: u32,
    pub cacr: u32,
    pub caar: u32,
    pub mmu: MmuRegs,

    /// CPU clock counter.
    pub cycles: u64,
    pub instructions: u64,
    /// When Some, non-interrupt exceptions are recorded here.
    pub exception_log: Option<Vec<ExceptionRecord>>,
    /// RESET instructions executed: (address, instruction count). First 64 kept.
    pub reset_log: Vec<(u32, u64)>,
    pub stopped: bool,
    pub halted: bool,

    ipl: u8,
    prev_ipl: u8,
    nmi_pending: bool,

    /// Address of the instruction being executed.
    pub(crate) instr_pc: u32,
    pub(crate) opcode: u16,
    pub(crate) exception_taken: bool,
    in_exception: bool,

    icache: ICache,
    prefetch: Prefetch,

    /// Set whenever `step` may have more to do than run the next instruction: an
    /// interrupt to take, a trace, or a stopped or halted CPU. See `step_other`.
    pub(crate) attention: bool,

    /// Each opcode's handler (see `fast`).
    table: Box<[u16; 0x10000]>,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Self {
        Cpu {
            d: [0; 8],
            a: [0; 8],
            pc: 0,
            t1: false,
            t0: false,
            s: true,
            m: false,
            int_mask: 7,
            x: false,
            n: false,
            z: false,
            v: false,
            c: false,
            usp: 0,
            isp: 0,
            msp: 0,
            vbr: 0,
            sfc: 0,
            dfc: 0,
            cacr: 0,
            caar: 0,
            mmu: MmuRegs::default(),
            cycles: 0,
            instructions: 0,
            exception_log: None,
            reset_log: Vec::new(),
            stopped: false,
            halted: false,
            ipl: 0,
            prev_ipl: 0,
            nmi_pending: false,
            instr_pc: 0,
            opcode: 0,
            exception_taken: false,
            in_exception: false,
            icache: ICache::default(),
            prefetch: Prefetch::default(),
            attention: true,
            table: fast::build_table(),
        }
    }

    /// Hardware reset: supervisor mode, interrupts masked, caches off, VBR = 0,
    /// SSP and PC loaded from addresses 0 and 4.
    pub fn reset<B: Bus>(&mut self, bus: &mut B) {
        self.t1 = false;
        self.t0 = false;
        self.s = true;
        self.m = false;
        self.int_mask = 7;
        self.vbr = 0;
        self.cacr = 0;
        self.caar = 0;
        self.mmu = MmuRegs::default();
        self.icache.invalidate_all();
        self.prefetch.addr = EMPTY;
        self.attention = true;
        self.stopped = false;
        self.halted = false;
        self.nmi_pending = false;
        let ssp = bus.read32(0, &mut self.cycles);
        let pc = bus.read32(4, &mut self.cycles);
        self.a[7] = ssp;
        self.isp = ssp;
        self.set_pc(pc);
    }

    // ---------------------------------------------------------------- status register

    pub fn ccr(&self) -> u16 {
        (self.x as u16) << 4 | (self.n as u16) << 3 | (self.z as u16) << 2 | (self.v as u16) << 1 | self.c as u16
    }

    pub fn set_ccr(&mut self, v: u16) {
        self.x = v & 0x10 != 0;
        self.n = v & 0x08 != 0;
        self.z = v & 0x04 != 0;
        self.v = v & 0x02 != 0;
        self.c = v & 0x01 != 0;
    }

    /// The CPU may be stopped or halted (or have an interrupt or trace to take): only then
    /// need `stopped` and `halted` be looked at.
    #[inline(always)]
    pub fn attention(&self) -> bool {
        self.attention
    }

    /// Address of the instruction last executed.
    pub fn last_pc(&self) -> u32 {
        self.instr_pc
    }

    pub fn sr(&self) -> u16 {
        (self.t1 as u16) << 15
            | (self.t0 as u16) << 14
            | (self.s as u16) << 13
            | (self.m as u16) << 12
            | (self.int_mask as u16) << 8
            | self.ccr()
    }

    /// Write the full SR, switching stack pointers if S or M change.
    pub fn set_sr(&mut self, v: u16) {
        self.save_sp();
        self.t1 = v & 0x8000 != 0;
        self.t0 = v & 0x4000 != 0;
        self.s = v & 0x2000 != 0;
        self.m = v & 0x1000 != 0;
        self.int_mask = ((v >> 8) & 7) as u8;
        self.set_ccr(v);
        self.load_sp();
        self.attention = true;
    }

    fn save_sp(&mut self) {
        match (self.s, self.m) {
            (false, _) => self.usp = self.a[7],
            (true, false) => self.isp = self.a[7],
            (true, true) => self.msp = self.a[7],
        }
    }

    fn load_sp(&mut self) {
        self.a[7] = match (self.s, self.m) {
            (false, _) => self.usp,
            (true, false) => self.isp,
            (true, true) => self.msp,
        };
    }

    /// Current value of a given stack pointer, accounting for which one is active.
    pub fn get_usp(&self) -> u32 {
        if self.s { self.usp } else { self.a[7] }
    }
    pub fn set_usp(&mut self, v: u32) {
        if self.s { self.usp = v } else { self.a[7] = v }
    }
    pub fn get_isp(&self) -> u32 {
        if self.s && !self.m { self.a[7] } else { self.isp }
    }
    pub fn set_isp(&mut self, v: u32) {
        if self.s && !self.m { self.a[7] = v } else { self.isp = v }
    }
    pub fn get_msp(&self) -> u32 {
        if self.s && self.m { self.a[7] } else { self.msp }
    }
    pub fn set_msp(&mut self, v: u32) {
        if self.s && self.m { self.a[7] = v } else { self.msp = v }
    }

    // ---------------------------------------------------------------- interrupts

    /// Set the interrupt priority level presented on the IPL pins (0..7).
    pub fn set_ipl(&mut self, level: u8) {
        let level = level & 7;
        if level == 7 && self.prev_ipl != 7 {
            self.nmi_pending = true;
        }
        self.prev_ipl = level;
        self.ipl = level;
        self.attention = true;
    }

    /// Take the interrupt waiting: one above the mask, or a level 7 (always taken).
    #[inline(never)]
    fn interrupt<B: Bus>(&mut self, bus: &mut B) {
        let level = if self.nmi_pending { 7 } else { self.ipl };
        self.nmi_pending = false;
        let vec = bus.int_ack(level);
        let old_sr = self.sr();
        let was_m = self.m;
        self.t1 = false;
        self.t0 = false;
        self.switch_to_supervisor();
        self.int_mask = level;
        let pc = self.pc;
        self.push_frame0(bus, old_sr, pc, vec);
        if was_m {
            // Throwaway frame on the interrupt stack.
            let sr_tw = self.sr();
            self.save_sp();
            self.m = false;
            self.load_sp();
            self.push_frame_fmt(bus, 1, sr_tw, pc, vec);
        }
        let new_pc = self.read32(bus, self.vbr.wrapping_add(vec as u32 * 4));
        self.set_pc(new_pc);
        self.cycles += 24;
        self.stopped = false;
    }

    fn switch_to_supervisor(&mut self) {
        if !self.s {
            self.save_sp();
            self.s = true;
            self.load_sp();
        }
    }

    // ---------------------------------------------------------------- exceptions

    fn push_frame_fmt<B: Bus>(&mut self, bus: &mut B, fmt: u16, sr: u16, pc: u32, vec: u8) {
        self.push16(bus, (fmt << 12) | ((vec as u16) * 4));
        self.push32(bus, pc);
        self.push16(bus, sr);
    }

    fn push_frame0<B: Bus>(&mut self, bus: &mut B, sr: u16, pc: u32, vec: u8) {
        self.push_frame_fmt(bus, 0, sr, pc, vec);
    }

    fn log_exception(&mut self, vector: u8) {
        let rec = ExceptionRecord {
            vector,
            pc: self.instr_pc,
            opcode: self.opcode,
            sr: self.sr(),
            instruction: self.instructions,
        };
        if let Some(log) = self.exception_log.as_mut() {
            if log.len() < EXCEPTION_LOG_MAX {
                log.push(rec);
            }
        }
    }

    fn begin_exception(&mut self) -> u16 {
        let old_sr = self.sr();
        self.t1 = false;
        self.t0 = false;
        self.switch_to_supervisor();
        self.exception_taken = true;
        old_sr
    }

    fn end_exception<B: Bus>(&mut self, bus: &mut B, vec: u8) {
        let new_pc = self.read32(bus, self.vbr.wrapping_add(vec as u32 * 4));
        self.set_pc(new_pc);
        self.cycles += 20;
        if new_pc & 1 != 0 {
            // Odd vector: the real CPU takes an address error, which would itself fail.
            self.halted = true;
            self.attention = true;
        }
    }

    /// Format 0 exception. `pc` is the value stacked.
    pub(crate) fn exception0<B: Bus>(&mut self, bus: &mut B, vec: u8, pc: u32) {
        if self.in_exception {
            self.halted = true;
            self.attention = true;
            return;
        }
        self.in_exception = true;
        self.log_exception(vec);
        let sr = self.begin_exception();
        self.push_frame0(bus, sr, pc, vec);
        self.end_exception(bus, vec);
        self.in_exception = false;
    }

    /// Format 2 exception: stacks the next PC and the address of the faulting instruction.
    pub(crate) fn exception2<B: Bus>(&mut self, bus: &mut B, vec: u8) {
        self.log_exception(vec);
        let sr = self.begin_exception();
        let instr = self.instr_pc;
        self.push32(bus, instr);
        let pc = self.pc;
        self.push_frame_fmt(bus, 2, sr, pc, vec);
        self.end_exception(bus, vec);
    }

    pub(crate) fn illegal<B: Bus>(&mut self, bus: &mut B) {
        let pc = self.instr_pc;
        self.exception0(bus, vector::ILLEGAL, pc);
    }

    pub(crate) fn privilege_violation<B: Bus>(&mut self, bus: &mut B) {
        let pc = self.instr_pc;
        self.exception0(bus, vector::PRIVILEGE, pc);
    }

    pub(crate) fn line_a<B: Bus>(&mut self, bus: &mut B) {
        let pc = self.instr_pc;
        self.exception0(bus, vector::LINE_A, pc);
    }

    pub(crate) fn line_f<B: Bus>(&mut self, bus: &mut B) {
        let pc = self.instr_pc;
        self.exception0(bus, vector::LINE_F, pc);
    }

    /// Address error on instruction fetch from an odd address. Uses a short bus fault
    /// frame (format $A) with the fault address filled in.
    fn address_error<B: Bus>(&mut self, bus: &mut B, fault_addr: u32) {
        self.log_exception(vector::ADDRESS_ERROR);
        let sr = self.begin_exception();
        // Format $A: 16 words. Build from the top down.
        for _ in 0..2 {
            self.push16(bus, 0); // internal registers
        }
        self.push32(bus, 0); // data output buffer
        self.push32(bus, 0); // internal
        self.push32(bus, fault_addr); // data cycle fault address
        self.push16(bus, 0); // stage B
        self.push16(bus, 0); // stage C
        self.push16(bus, 0x0100 | 0x0006); // SSW: read, function code supervisor program
        self.push16(bus, 0); // internal register
        let pc = self.pc;
        self.push_frame_fmt(bus, 0xA, sr, pc, vector::ADDRESS_ERROR);
        self.end_exception(bus, vector::ADDRESS_ERROR);
    }

    // ---------------------------------------------------------------- memory helpers

    #[inline(always)]
    pub(crate) fn read8<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u8 {
        bus.read8(addr, &mut self.cycles)
    }
    #[inline(always)]
    pub(crate) fn read16<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u16 {
        bus.read16(addr, &mut self.cycles)
    }
    #[inline(always)]
    pub(crate) fn read32<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        bus.read32(addr, &mut self.cycles)
    }
    #[inline(always)]
    pub(crate) fn write8<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u8) {
        if B::COHERENT_CODE {
            self.icache.snoop(addr, 1);
        }
        bus.write8(addr, v, &mut self.cycles)
    }
    #[inline(always)]
    pub(crate) fn write16<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u16) {
        if B::COHERENT_CODE {
            self.icache.snoop(addr, 2);
        }
        bus.write16(addr, v, &mut self.cycles)
    }
    #[inline(always)]
    pub(crate) fn write32<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u32) {
        if B::COHERENT_CODE {
            self.icache.snoop(addr, 4);
        }
        bus.write32(addr, v, &mut self.cycles)
    }

    #[inline(always)]
    pub(crate) fn push16<B: Bus>(&mut self, bus: &mut B, v: u16) {
        self.a[7] = self.a[7].wrapping_sub(2);
        let sp = self.a[7];
        self.write16(bus, sp, v);
    }
    #[inline(always)]
    pub(crate) fn push32<B: Bus>(&mut self, bus: &mut B, v: u32) {
        self.a[7] = self.a[7].wrapping_sub(4);
        let sp = self.a[7];
        self.write32(bus, sp, v);
    }
    #[inline(always)]
    pub(crate) fn pop16<B: Bus>(&mut self, bus: &mut B) -> u16 {
        let sp = self.a[7];
        let v = self.read16(bus, sp);
        self.a[7] = sp.wrapping_add(2);
        v
    }
    #[inline(always)]
    pub(crate) fn pop32<B: Bus>(&mut self, bus: &mut B) -> u32 {
        let sp = self.a[7];
        let v = self.read32(bus, sp);
        self.a[7] = sp.wrapping_add(4);
        v
    }

    // ---------------------------------------------------------------- instruction stream

    /// Change of flow: discard the prefetch buffer.
    #[inline(always)]
    pub(crate) fn set_pc(&mut self, pc: u32) {
        self.pc = pc;
        self.prefetch.addr = EMPTY;
    }

    #[inline(never)]
    fn fetch_long_missed<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        if self.cacr & CACR_EI != 0 {
            let v = bus.fetch32(addr, &mut self.cycles);
            if self.cacr & CACR_FI == 0 {
                self.icache.fill(addr, self.s, v);
            }
            v
        } else {
            bus.fetch32(addr, &mut self.cycles)
        }
    }

    /// Fetch the longword at `la` into the prefetch buffer.
    #[inline(always)]
    fn fill_prefetch<B: Bus>(&mut self, bus: &mut B, la: u32) {
        self.prefetch.data = match self.icache.lookup(la, self.s) {
            Some(v) if self.cacr & CACR_EI != 0 => {
                self.cycles += 1;
                v
            }
            _ => self.fetch_long_missed(bus, la),
        };
        self.prefetch.addr = la;
    }

    #[inline(always)]
    pub(crate) fn fetch16<B: Bus>(&mut self, bus: &mut B) -> u16 {
        let la = self.pc & !3;
        if self.prefetch.addr != la {
            self.fill_prefetch(bus, la);
        }
        let w = (self.prefetch.data >> (16 - 8 * (self.pc & 2))) as u16;
        self.pc = self.pc.wrapping_add(2);
        w
    }

    #[inline(always)]
    pub(crate) fn fetch32<B: Bus>(&mut self, bus: &mut B) -> u32 {
        let hi = self.fetch16(bus) as u32;
        let lo = self.fetch16(bus) as u32;
        hi << 16 | lo
    }

    pub(crate) fn write_cacr(&mut self, v: u32) {
        if v & CACR_CI != 0 {
            self.icache.invalidate_all();
        }
        if v & CACR_CEI != 0 {
            self.icache.invalidate_entry(self.caar);
        }
        self.cacr = v & CACR_MASK;
    }

    // ---------------------------------------------------------------- execution

    /// Execute one instruction (or take one pending exception).
    #[inline(always)]
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        if self.attention as u32 | self.pc & 1 != 0 {
            return self.step_other(bus);
        }
        self.step_instruction(bus);
    }

    /// `step` when there may be more to do than run an instruction.
    #[inline(never)]
    fn step_other<B: Bus>(&mut self, bus: &mut B) {
        self.step_special(bus);
        self.attention = self.halted || self.stopped || self.t1 || self.nmi_pending || self.ipl > self.int_mask;
    }

    fn step_special<B: Bus>(&mut self, bus: &mut B) {
        if self.halted {
            self.cycles += 4;
        } else if self.nmi_pending || self.ipl > self.int_mask {
            self.interrupt(bus);
        } else if self.stopped {
            self.cycles += 4;
        } else {
            let tracing = self.t1;
            if self.pc & 1 != 0 {
                self.instr_pc = self.pc;
                self.exception_taken = false;
                let pc = self.pc;
                self.address_error(bus, pc);
                return;
            }
            self.step_instruction(bus);
            if tracing && !self.exception_taken {
                self.exception2(bus, vector::TRACE);
            }
        }
    }

    #[inline(always)]
    fn step_instruction<B: Bus>(&mut self, bus: &mut B) {
        self.instr_pc = self.pc;
        self.exception_taken = false;
        let op = self.fetch16(bus);
        self.opcode = op;
        self.cycles += 2;
        fast::get::<B>(self.table[op as usize])(self, bus, op);
        self.instructions += 1;
    }

    /// Run until at least `target` cycles have elapsed. Returns immediately while stopped
    /// (the caller fast-forwards to the next event).
    pub fn run_until<B: Bus>(&mut self, bus: &mut B, target: u64) {
        while self.cycles < target {
            if self.stopped && self.ipl <= self.int_mask && !self.nmi_pending {
                self.cycles = target;
                return;
            }
            self.step(bus);
        }
    }

    /// RTE: handles formats 0, 1, 2, 9, A, B.
    pub(crate) fn rte<B: Bus>(&mut self, bus: &mut B) {
        loop {
            let sp = self.a[7];
            let sr = self.read16(bus, sp);
            let pc = self.read32(bus, sp.wrapping_add(2));
            let fv = self.read16(bus, sp.wrapping_add(6));
            let frame_len = match fv >> 12 {
                0 => 8,
                1 => 8,
                2 => 12,
                9 => 20,
                0xA => 32,
                0xB => 92,
                _ => {
                    let pc = self.instr_pc;
                    self.exception0(bus, vector::FORMAT_ERROR, pc);
                    return;
                }
            };
            self.a[7] = sp.wrapping_add(frame_len);
            self.set_sr(sr);
            if fv >> 12 == 1 {
                // Throwaway frame: continue with the frame on the (now active) stack.
                continue;
            }
            self.set_pc(pc);
            return;
        }
    }

    /// True if the condition code `cc` (0..15) is satisfied.
    #[inline(always)]
    pub(crate) fn cond(&self, cc: u16) -> bool {
        match cc & 15 {
            0 => true,
            1 => false,
            2 => !self.c && !self.z,
            3 => self.c || self.z,
            4 => !self.c,
            5 => self.c,
            6 => !self.z,
            7 => self.z,
            8 => !self.v,
            9 => self.v,
            10 => !self.n,
            11 => self.n,
            12 => self.n == self.v,
            13 => self.n != self.v,
            14 => !self.z && self.n == self.v,
            _ => self.z || self.n != self.v,
        }
    }
}

snap::fields!(MmuRegs { tc, srp, crp, tt0, tt1, mmusr });
// Not state: the decode table, and the logs kept for debugging.
snap::fields!(Cpu {
    d, a, pc, t1, t0, s, m, int_mask, x, n, z, v, c, usp, isp, msp, vbr, sfc, dfc, cacr, caar, mmu,
    cycles, instructions, stopped, halted, ipl, prev_ipl, nmi_pending, instr_pc, opcode,
    exception_taken, in_exception, icache, prefetch,
});
