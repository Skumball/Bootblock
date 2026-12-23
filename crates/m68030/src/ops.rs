//! Instruction implementations.

use crate::decode::Op;
use crate::ea::Ea;
use crate::{vector, Bus, Cpu, Size};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShiftKind {
    As,
    Ls,
    Rox,
    Ro,
}

#[inline(always)]
fn std_size(op: u16) -> Size {
    Size::from_std(op >> 6).unwrap_or(Size::Long)
}

#[inline(always)]
fn dreg(op: u16) -> usize {
    ((op >> 9) & 7) as usize
}

impl Cpu {
    // ---------------------------------------------------------------- flag helpers

    #[inline(always)]
    fn flags_logic(&mut self, v: u32, size: Size) {
        let v = v & size.mask();
        self.n = v & size.msb() != 0;
        self.z = v == 0;
        self.v = false;
        self.c = false;
    }

    /// d + s + x, setting X N Z V C. With `keep_z`, Z is only cleared (ADDX).
    #[inline(always)]
    fn add_core(&mut self, s: u32, d: u32, x: bool, size: Size, keep_z: bool) -> u32 {
        let mask = size.mask();
        let (s, d) = (s & mask, d & mask);
        let wide = s as u64 + d as u64 + x as u64;
        let r = wide as u32 & mask;
        self.c = wide > mask as u64;
        self.x = self.c;
        self.v = (s ^ r) & (d ^ r) & size.msb() != 0;
        self.n = r & size.msb() != 0;
        if keep_z {
            if r != 0 {
                self.z = false;
            }
        } else {
            self.z = r == 0;
        }
        r
    }

    /// d - s - x, setting N Z V C (and X when `set_x`). With `keep_z`, Z is only cleared.
    #[inline(always)]
    fn sub_core(&mut self, s: u32, d: u32, x: bool, size: Size, keep_z: bool, set_x: bool) -> u32 {
        let mask = size.mask();
        let (s, d) = (s & mask, d & mask);
        let r = d.wrapping_sub(s).wrapping_sub(x as u32) & mask;
        self.c = s as u64 + x as u64 > d as u64;
        if set_x {
            self.x = self.c;
        }
        self.v = (s ^ d) & (r ^ d) & size.msb() != 0;
        self.n = r & size.msb() != 0;
        if keep_z {
            if r != 0 {
                self.z = false;
            }
        } else {
            self.z = r == 0;
        }
        r
    }

    #[inline(always)]
    fn cmp_core(&mut self, s: u32, d: u32, size: Size) {
        self.sub_core(s, d, false, size, false, false);
    }

    #[inline(always)]
    fn fetch_imm<B: Bus>(&mut self, bus: &mut B, size: Size) -> u32 {
        match size {
            Size::Byte => self.fetch16(bus) as u32 & 0xFF,
            Size::Word => self.fetch16(bus) as u32,
            Size::Long => self.fetch32(bus),
        }
    }

    #[inline(always)]
    fn set_dreg(&mut self, r: usize, size: Size, v: u32) {
        self.d[r] = (self.d[r] & !size.mask()) | (v & size.mask());
    }

    // ---------------------------------------------------------------- dispatch

    #[inline(never)]
    pub(crate) fn execute<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        match kind {
            Op::Illegal | Op::Bkpt => self.illegal(bus),
            Op::LineA => self.line_a(bus),
            Op::LineF => self.line_f(bus),
            Op::OriCcr | Op::AndiCcr | Op::EoriCcr => {
                let imm = self.fetch16(bus) & 0x1F;
                let ccr = self.ccr();
                let v = match kind {
                    Op::OriCcr => ccr | imm,
                    Op::AndiCcr => ccr & imm,
                    _ => ccr ^ imm,
                };
                self.set_ccr(v);
            }
            Op::OriSr | Op::AndiSr | Op::EoriSr => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                let imm = self.fetch16(bus);
                let sr = self.sr();
                let v = match kind {
                    Op::OriSr => sr | imm,
                    Op::AndiSr => sr & imm,
                    _ => sr ^ imm,
                };
                self.set_sr(v & 0xF71F);
            }
            Op::Movep => self.op_movep(bus, op),
            Op::BitDyn => self.x_bit_dyn(bus, kind, op),
            Op::BitImm => self.x_bit_imm(bus, kind, op),
            Op::Ori | Op::Andi | Op::Subi | Op::Addi | Op::Eori | Op::Cmpi => self.x_ori(bus, kind, op),
            Op::Cmp2Chk2 => self.op_cmp2(bus, op),
            Op::Cas => self.op_cas(bus, op),
            Op::Cas2 => self.op_cas2(bus, op),
            Op::Moves => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                let size = std_size(op);
                let ext = self.fetch16(bus);
                let r = ((ext >> 12) & 15) as usize;
                let ea = self.ea(bus, op & 0x3F, size);
                if ext & 0x800 != 0 {
                    let v = if r < 8 { self.d[r] } else { self.a[r - 8] };
                    self.write_ea(bus, ea, size, v);
                } else {
                    let v = self.read_ea(bus, ea, size);
                    if r < 8 {
                        self.set_dreg(r, size, v);
                    } else {
                        self.a[r - 8] = size.sext(v);
                    }
                }
            }
            Op::Move => self.x_move(bus, kind, op),
            Op::Movea => self.x_movea(bus, kind, op),
            Op::Reset => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                if self.reset_log.len() < 64 {
                    self.reset_log.push((self.instr_pc, self.instructions));
                }
                bus.reset_devices(&mut self.cycles);
                self.cycles += 518;
            }
            Op::Nop => self.x_nop(bus, kind, op),
            Op::Stop => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                let imm = self.fetch16(bus);
                self.set_sr(imm & 0xF71F);
                self.stopped = true;
                self.attention = true;
            }
            Op::Rte => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                self.rte(bus);
            }
            Op::Rtd => {
                let disp = self.fetch16(bus) as i16 as i32 as u32;
                let pc = self.pop32(bus);
                self.a[7] = self.a[7].wrapping_add(disp);
                self.set_pc(pc);
            }
            Op::Rts => self.x_rts(bus, kind, op),
            Op::Trapv => {
                if self.v {
                    self.exception2(bus, vector::TRAPCC);
                }
            }
            Op::Rtr => {
                let ccr = self.pop16(bus);
                self.set_ccr(ccr & 0x1F);
                let pc = self.pop32(bus);
                self.set_pc(pc);
            }
            Op::Movec => self.op_movec(bus, op),
            Op::Trap => {
                let pc = self.pc;
                self.exception0(bus, vector::TRAP_BASE + (op & 15) as u8, pc);
            }
            Op::LinkW | Op::LinkL => self.x_link_w(bus, kind, op),
            Op::Unlk => self.x_unlk(bus, kind, op),
            Op::MoveToUsp | Op::MoveFromUsp => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                let r = (op & 7) as usize;
                if kind == Op::MoveToUsp {
                    self.usp = self.a[r];
                } else {
                    self.a[r] = self.usp;
                }
            }
            Op::Jsr => self.x_jsr(bus, kind, op),
            Op::Jmp => self.x_jmp(bus, kind, op),
            Op::Swap => self.x_swap(bus, kind, op),
            Op::Pea => self.x_pea(bus, kind, op),
            Op::ExtW => self.x_ext_w(bus, kind, op),
            Op::ExtL | Op::ExtbL => self.x_ext_l(bus, kind, op),
            Op::MovemToMem => self.x_movem_to_mem(bus, kind, op),
            Op::MovemFromMem => self.x_movem_from_mem(bus, kind, op),
            Op::Nbcd => {
                let ea = self.ea(bus, op & 0x3F, Size::Byte);
                let d = self.read_ea(bus, ea, Size::Byte);
                if let Some(r) = self.nbcd(d) {
                    self.write_ea(bus, ea, Size::Byte, r);
                }
            }
            Op::MulL => self.x_mul_l(bus, kind, op),
            Op::DivL => self.op_div_l(bus, op),
            Op::MoveFromSr => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                let ea = self.ea(bus, op & 0x3F, Size::Word);
                let sr = self.sr() as u32;
                self.write_ea(bus, ea, Size::Word, sr);
            }
            Op::MoveFromCcr => {
                let ea = self.ea(bus, op & 0x3F, Size::Word);
                let ccr = self.ccr() as u32;
                self.write_ea(bus, ea, Size::Word, ccr);
            }
            Op::MoveToCcr => {
                let ea = self.ea(bus, op & 0x3F, Size::Word);
                let v = self.read_ea(bus, ea, Size::Word);
                self.set_ccr(v as u16 & 0x1F);
            }
            Op::MoveToSr => {
                if !self.s {
                    return self.privilege_violation(bus);
                }
                let ea = self.ea(bus, op & 0x3F, Size::Word);
                let v = self.read_ea(bus, ea, Size::Word);
                self.set_sr(v as u16 & 0xF71F);
            }
            Op::Negx | Op::Neg | Op::Not => self.x_negx(bus, kind, op),
            Op::Clr => self.x_clr(bus, kind, op),
            Op::Tst => self.x_tst(bus, kind, op),
            Op::Tas => {
                let ea = self.ea(bus, op & 0x3F, Size::Byte);
                let v = self.read_ea(bus, ea, Size::Byte);
                self.flags_logic(v, Size::Byte);
                self.write_ea(bus, ea, Size::Byte, v | 0x80);
            }
            Op::Lea => self.x_lea(bus, kind, op),
            Op::Chk => {
                let size = if op & 0x80 != 0 { Size::Word } else { Size::Long };
                let ea = self.ea(bus, op & 0x3F, size);
                let bound = size.sext(self.read_ea(bus, ea, size)) as i32;
                let dn = size.sext(self.d[dreg(op)]) as i32;
                self.z = dn == 0;
                self.v = false;
                self.c = false;
                if dn < 0 {
                    self.n = true;
                    self.exception2(bus, vector::CHK);
                } else if dn > bound {
                    self.n = false;
                    self.exception2(bus, vector::CHK);
                }
            }
            Op::Addq | Op::Subq => self.x_addq(bus, kind, op),
            Op::Scc => self.x_scc(bus, kind, op),
            Op::Dbcc => self.x_dbcc(bus, kind, op),
            Op::Trapcc => {
                match op & 7 {
                    2 => {
                        self.fetch16(bus);
                    }
                    3 => {
                        self.fetch32(bus);
                    }
                    _ => {}
                }
                if self.cond(op >> 8) {
                    self.exception2(bus, vector::TRAPCC);
                }
            }
            Op::Bcc => self.x_bcc(bus, kind, op),
            Op::Moveq => self.x_moveq(bus, kind, op),
            Op::DivuW | Op::DivsW => self.x_divu_w(bus, kind, op),
            Op::MuluW | Op::MulsW => self.x_mulu_w(bus, kind, op),
            Op::Abcd | Op::Sbcd => {
                let rx = dreg(op);
                let ry = (op & 7) as usize;
                if op & 8 == 0 {
                    let (s, d) = (self.d[ry] & 0xFF, self.d[rx] & 0xFF);
                    let r = if kind == Op::Abcd { self.abcd(s, d) } else { self.sbcd(s, d) };
                    self.set_dreg(rx, Size::Byte, r);
                } else {
                    let src_ea = self.ea(bus, 0x20 | ry as u16, Size::Byte);
                    let s = self.read_ea(bus, src_ea, Size::Byte);
                    let dst_ea = self.ea(bus, 0x20 | rx as u16, Size::Byte);
                    let d = self.read_ea(bus, dst_ea, Size::Byte);
                    let r = if kind == Op::Abcd { self.abcd(s, d) } else { self.sbcd(s, d) };
                    self.write_ea(bus, dst_ea, Size::Byte, r);
                }
            }
            Op::Pack => {
                let rx = dreg(op);
                let ry = (op & 7) as usize;
                if op & 8 == 0 {
                    let adj = self.fetch16(bus) as u32;
                    let src = (self.d[ry] & 0xFFFF).wrapping_add(adj);
                    let r = ((src >> 4) & 0xF0) | (src & 0x0F);
                    self.set_dreg(rx, Size::Byte, r);
                } else {
                    let lo_ea = self.ea(bus, 0x20 | ry as u16, Size::Byte);
                    let lo = self.read_ea(bus, lo_ea, Size::Byte);
                    let hi_ea = self.ea(bus, 0x20 | ry as u16, Size::Byte);
                    let hi = self.read_ea(bus, hi_ea, Size::Byte);
                    let adj = self.fetch16(bus) as u32;
                    let src = (hi << 8 | lo).wrapping_add(adj);
                    let r = ((src >> 4) & 0xF0) | (src & 0x0F);
                    let dst = self.ea(bus, 0x20 | rx as u16, Size::Byte);
                    self.write_ea(bus, dst, Size::Byte, r);
                }
            }
            Op::Unpk => {
                let rx = dreg(op);
                let ry = (op & 7) as usize;
                if op & 8 == 0 {
                    let adj = self.fetch16(bus) as u32;
                    let src = self.d[ry] & 0xFF;
                    let r = (((src << 4) & 0x0F00) | (src & 0x0F)).wrapping_add(adj);
                    self.set_dreg(rx, Size::Word, r);
                } else {
                    let src_ea = self.ea(bus, 0x20 | ry as u16, Size::Byte);
                    let src = self.read_ea(bus, src_ea, Size::Byte);
                    let adj = self.fetch16(bus) as u32;
                    let r = (((src << 4) & 0x0F00) | (src & 0x0F)).wrapping_add(adj);
                    let d1 = self.ea(bus, 0x20 | rx as u16, Size::Byte);
                    self.write_ea(bus, d1, Size::Byte, r & 0xFF);
                    let d2 = self.ea(bus, 0x20 | rx as u16, Size::Byte);
                    self.write_ea(bus, d2, Size::Byte, (r >> 8) & 0xFF);
                }
            }
            Op::Or | Op::And | Op::Eor => self.x_or(bus, kind, op),
            Op::Add | Op::Sub => self.x_add(bus, kind, op),
            Op::Adda | Op::Suba | Op::Cmpa => self.x_adda(bus, kind, op),
            Op::Addx | Op::Subx => self.x_addx(bus, kind, op),
            Op::Cmp => self.x_cmp(bus, kind, op),
            Op::Cmpm => self.x_cmpm(bus, kind, op),
            Op::Exg => self.x_exg(bus, kind, op),
            Op::ShiftMem => {
                let kind = Self::shift_kind((op >> 9) & 3);
                let ea = self.ea(bus, op & 0x3F, Size::Word);
                let v = self.read_ea(bus, ea, Size::Word);
                let r = self.shift(kind, op & 0x100 != 0, v, 1, Size::Word);
                self.write_ea(bus, ea, Size::Word, r);
            }
            Op::ShiftReg => self.x_shift_reg(bus, kind, op),
            Op::Bitfield => self.x_bitfield(bus, kind, op),
            Op::Mmu => self.op_mmu(bus, op),
        }
    }

    /// The common instructions, for `fast`'s handlers: called with a constant `kind` and
    /// the constant part of `op` known, all of this folds away to one instruction's code
    /// for one size and addressing mode. The rest go through `execute`.
    #[inline(always)]
    pub(crate) fn execute_hot<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        match kind {
            Op::BitDyn => self.x_bit_dyn(bus, kind, op),
            Op::BitImm => self.x_bit_imm(bus, kind, op),
            Op::Ori | Op::Andi | Op::Subi | Op::Addi | Op::Eori | Op::Cmpi => self.x_ori(bus, kind, op),
            Op::Move => self.x_move(bus, kind, op),
            Op::Movea => self.x_movea(bus, kind, op),
            Op::Nop => self.x_nop(bus, kind, op),
            Op::Rts => self.x_rts(bus, kind, op),
            Op::LinkW | Op::LinkL => self.x_link_w(bus, kind, op),
            Op::Unlk => self.x_unlk(bus, kind, op),
            Op::Jsr => self.x_jsr(bus, kind, op),
            Op::Jmp => self.x_jmp(bus, kind, op),
            Op::Swap => self.x_swap(bus, kind, op),
            Op::Pea => self.x_pea(bus, kind, op),
            Op::ExtW => self.x_ext_w(bus, kind, op),
            Op::ExtL | Op::ExtbL => self.x_ext_l(bus, kind, op),
            Op::MovemToMem => self.x_movem_to_mem(bus, kind, op),
            Op::MovemFromMem => self.x_movem_from_mem(bus, kind, op),
            Op::MulL => self.x_mul_l(bus, kind, op),
            Op::Negx | Op::Neg | Op::Not => self.x_negx(bus, kind, op),
            Op::Clr => self.x_clr(bus, kind, op),
            Op::Tst => self.x_tst(bus, kind, op),
            Op::Lea => self.x_lea(bus, kind, op),
            Op::Addq | Op::Subq => self.x_addq(bus, kind, op),
            Op::Scc => self.x_scc(bus, kind, op),
            Op::Dbcc => self.x_dbcc(bus, kind, op),
            Op::Bcc => self.x_bcc(bus, kind, op),
            Op::Moveq => self.x_moveq(bus, kind, op),
            Op::DivuW | Op::DivsW => self.x_divu_w(bus, kind, op),
            Op::MuluW | Op::MulsW => self.x_mulu_w(bus, kind, op),
            Op::Or | Op::And | Op::Eor => self.x_or(bus, kind, op),
            Op::Add | Op::Sub => self.x_add(bus, kind, op),
            Op::Adda | Op::Suba | Op::Cmpa => self.x_adda(bus, kind, op),
            Op::Addx | Op::Subx => self.x_addx(bus, kind, op),
            Op::Cmp => self.x_cmp(bus, kind, op),
            Op::Cmpm => self.x_cmpm(bus, kind, op),
            Op::Exg => self.x_exg(bus, kind, op),
            Op::ShiftReg => self.x_shift_reg(bus, kind, op),
            _ => self.execute(bus, kind, op),
        }
    }

    // ---------------------------------------------------------------- the common instructions

    #[inline(always)]
    fn x_bit_dyn<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let bit = self.d[dreg(op)];
        self.bit_op(bus, op, bit);
    }

    #[inline(always)]
    fn x_bit_imm<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let bit = self.fetch16(bus) as u32 & 0xFF;
        self.bit_op(bus, op, bit);
    }

    #[inline(always)]
    fn x_ori<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let size = std_size(op);
        let imm = self.fetch_imm(bus, size);
        let ea = self.ea(bus, op & 0x3F, size);
        let d = self.read_ea(bus, ea, size);
        let r = match kind {
            Op::Ori => {
                let r = d | imm;
                self.flags_logic(r, size);
                r
            }
            Op::Andi => {
                let r = d & imm;
                self.flags_logic(r, size);
                r
            }
            Op::Eori => {
                let r = d ^ imm;
                self.flags_logic(r, size);
                r
            }
            Op::Subi => self.sub_core(imm, d, false, size, false, true),
            Op::Addi => self.add_core(imm, d, false, size, false),
            _ => {
                self.cmp_core(imm, d, size);
                return;
            }
        };
        self.write_ea(bus, ea, size, r);
    }

    #[inline(always)]
    fn x_move<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let size = match op >> 12 {
            1 => Size::Byte,
            3 => Size::Word,
            _ => Size::Long,
        };
        let src = self.ea(bus, op & 0x3F, size);
        let v = self.read_ea(bus, src, size);
        let dst_field = ((op >> 6) & 7) << 3 | ((op >> 9) & 7);
        let dst = self.ea(bus, dst_field, size);
        self.write_ea(bus, dst, size, v);
        self.flags_logic(v, size);
    }

    #[inline(always)]
    fn x_movea<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let size = if op >> 12 == 3 { Size::Word } else { Size::Long };
        let src = self.ea(bus, op & 0x3F, size);
        let v = self.read_ea(bus, src, size);
        self.a[dreg(op)] = size.sext(v);
    }

    #[inline(always)]
    fn x_nop<B: Bus>(&mut self, _bus: &mut B, _kind: Op, _op: u16) {}

    #[inline(always)]
    fn x_rts<B: Bus>(&mut self, bus: &mut B, _kind: Op, _op: u16) {
        let pc = self.pop32(bus);
        self.set_pc(pc);
    }

    #[inline(always)]
    fn x_link_w<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let r = (op & 7) as usize;
        let disp = if kind == Op::LinkW {
            self.fetch16(bus) as i16 as i32 as u32
        } else {
            self.fetch32(bus)
        };
        self.a[7] = self.a[7].wrapping_sub(4);
        let sp = self.a[7];
        let v = self.a[r];
        self.write32(bus, sp, v);
        self.a[r] = sp;
        self.a[7] = self.a[7].wrapping_add(disp);
    }

    #[inline(always)]
    fn x_unlk<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let r = (op & 7) as usize;
        let addr = self.a[r];
        let v = self.read32(bus, addr);
        self.a[7] = addr.wrapping_add(4);
        self.a[r] = v;
    }

    #[inline(always)]
    fn x_jsr<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let addr = self.ea_addr(bus, op & 0x3F);
        let ret = self.pc;
        self.push32(bus, ret);
        self.set_pc(addr);
    }

    #[inline(always)]
    fn x_jmp<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let addr = self.ea_addr(bus, op & 0x3F);
        self.set_pc(addr);
    }

    #[inline(always)]
    fn x_swap<B: Bus>(&mut self, _bus: &mut B, _kind: Op, op: u16) {
        let r = (op & 7) as usize;
        self.d[r] = self.d[r].rotate_left(16);
        let v = self.d[r];
        self.flags_logic(v, Size::Long);
    }

    #[inline(always)]
    fn x_pea<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let addr = self.ea_addr(bus, op & 0x3F);
        self.push32(bus, addr);
    }

    #[inline(always)]
    fn x_ext_w<B: Bus>(&mut self, _bus: &mut B, _kind: Op, op: u16) {
        let r = (op & 7) as usize;
        let v = Size::Byte.sext(self.d[r]);
        self.set_dreg(r, Size::Word, v);
        self.flags_logic(v, Size::Word);
    }

    #[inline(always)]
    fn x_ext_l<B: Bus>(&mut self, _bus: &mut B, kind: Op, op: u16) {
        let r = (op & 7) as usize;
        let v = if kind == Op::ExtL { Size::Word.sext(self.d[r]) } else { Size::Byte.sext(self.d[r]) };
        self.d[r] = v;
        self.flags_logic(v, Size::Long);
    }

    #[inline(always)]
    fn x_movem_to_mem<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        self.op_movem_to_mem(bus, op);
    }

    #[inline(always)]
    fn x_movem_from_mem<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        self.op_movem_from_mem(bus, op);
    }

    #[inline(always)]
    fn x_mul_l<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        self.op_mul_l(bus, op);
    }

    #[inline(always)]
    fn x_negx<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let size = std_size(op);
        let ea = self.ea(bus, op & 0x3F, size);
        let d = self.read_ea(bus, ea, size);
        let r = match kind {
            Op::Negx => {
                let x = self.x;
                self.sub_core(d, 0, x, size, true, true)
            }
            Op::Neg => self.sub_core(d, 0, false, size, false, true),
            _ => {
                let r = !d;
                self.flags_logic(r, size);
                r
            }
        };
        self.write_ea(bus, ea, size, r);
    }

    #[inline(always)]
    fn x_clr<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let size = std_size(op);
        let ea = self.ea(bus, op & 0x3F, size);
        self.write_ea(bus, ea, size, 0);
        self.flags_logic(0, size);
    }

    #[inline(always)]
    fn x_tst<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let size = std_size(op);
        let ea = self.ea(bus, op & 0x3F, size);
        let v = self.read_ea(bus, ea, size);
        self.flags_logic(v, size);
    }

    #[inline(always)]
    fn x_lea<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let addr = self.ea_addr(bus, op & 0x3F);
        self.a[dreg(op)] = addr;
    }

    #[inline(always)]
    fn x_addq<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let data = match (op >> 9) & 7 {
            0 => 8,
            n => n as u32,
        };
        if (op >> 3) & 7 == 1 {
            let r = (op & 7) as usize;
            self.a[r] = if kind == Op::Addq {
                self.a[r].wrapping_add(data)
            } else {
                self.a[r].wrapping_sub(data)
            };
            return;
        }
        let size = std_size(op);
        let ea = self.ea(bus, op & 0x3F, size);
        let d = self.read_ea(bus, ea, size);
        let r = if kind == Op::Addq {
            self.add_core(data, d, false, size, false)
        } else {
            self.sub_core(data, d, false, size, false, true)
        };
        self.write_ea(bus, ea, size, r);
    }

    #[inline(always)]
    fn x_scc<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let ea = self.ea(bus, op & 0x3F, Size::Byte);
        let v = if self.cond(op >> 8) { 0xFF } else { 0 };
        self.write_ea(bus, ea, Size::Byte, v);
    }

    #[inline(always)]
    fn x_dbcc<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let r = (op & 7) as usize;
        let base = self.pc;
        let disp = self.fetch16(bus) as i16 as i32 as u32;
        if !self.cond(op >> 8) {
            let w = (self.d[r] as u16).wrapping_sub(1);
            self.d[r] = (self.d[r] & 0xFFFF_0000) | w as u32;
            if w != 0xFFFF {
                self.set_pc(base.wrapping_add(disp));
            }
        }
    }

    #[inline(always)]
    fn x_bcc<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let cc = (op >> 8) & 15;
        let base = self.pc;
        let disp = match op & 0xFF {
            0 => self.fetch16(bus) as i16 as i32 as u32,
            0xFF => self.fetch32(bus),
            d => d as u8 as i8 as i32 as u32,
        };
        if cc == 1 {
            let ret = self.pc;
            self.push32(bus, ret);
            self.set_pc(base.wrapping_add(disp));
        } else if self.cond(cc) {
            self.set_pc(base.wrapping_add(disp));
            self.cycles += 2;
        }
    }

    #[inline(always)]
    fn x_moveq<B: Bus>(&mut self, _bus: &mut B, _kind: Op, op: u16) {
        let v = op as u8 as i8 as i32 as u32;
        self.d[dreg(op)] = v;
        self.flags_logic(v, Size::Long);
    }

    #[inline(always)]
    fn x_divu_w<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        self.op_div_w(bus, op, kind == Op::DivsW);
    }

    #[inline(always)]
    fn x_mulu_w<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let ea = self.ea(bus, op & 0x3F, Size::Word);
        let s = self.read_ea(bus, ea, Size::Word);
        let r = dreg(op);
        let v = if kind == Op::MulsW {
            (s as u16 as i16 as i32).wrapping_mul(self.d[r] as u16 as i16 as i32) as u32
        } else {
            s.wrapping_mul(self.d[r] & 0xFFFF)
        };
        self.d[r] = v;
        self.flags_logic(v, Size::Long);
        self.cycles += 26;
    }

    #[inline(always)]
    fn x_or<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let size = std_size(op);
        let r = dreg(op);
        let ea = self.ea(bus, op & 0x3F, size);
        let s = self.read_ea(bus, ea, size);
        let v = match kind {
            Op::Or => s | self.d[r],
            Op::And => s & self.d[r],
            _ => s ^ self.d[r],
        };
        self.flags_logic(v, size);
        if kind != Op::Eor && op & 0x100 == 0 {
            self.set_dreg(r, size, v);
        } else {
            self.write_ea(bus, ea, size, v);
        }
    }

    #[inline(always)]
    fn x_add<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let size = std_size(op);
        let r = dreg(op);
        let ea = self.ea(bus, op & 0x3F, size);
        let e = self.read_ea(bus, ea, size);
        let dn = self.d[r];
        if op & 0x100 == 0 {
            let v = if kind == Op::Add {
                self.add_core(e, dn, false, size, false)
            } else {
                self.sub_core(e, dn, false, size, false, true)
            };
            self.set_dreg(r, size, v);
        } else {
            let v = if kind == Op::Add {
                self.add_core(dn, e, false, size, false)
            } else {
                self.sub_core(dn, e, false, size, false, true)
            };
            self.write_ea(bus, ea, size, v);
        }
    }

    #[inline(always)]
    fn x_adda<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let size = if op & 0x100 != 0 { Size::Long } else { Size::Word };
        let ea = self.ea(bus, op & 0x3F, size);
        let s = size.sext(self.read_ea(bus, ea, size));
        let r = dreg(op);
        match kind {
            Op::Adda => self.a[r] = self.a[r].wrapping_add(s),
            Op::Suba => self.a[r] = self.a[r].wrapping_sub(s),
            _ => {
                let d = self.a[r];
                self.cmp_core(s, d, Size::Long);
            }
        }
    }

    #[inline(always)]
    fn x_addx<B: Bus>(&mut self, bus: &mut B, kind: Op, op: u16) {
        let size = std_size(op);
        let rx = dreg(op);
        let ry = (op & 7) as usize;
        let x = self.x;
        if op & 8 == 0 {
            let (s, d) = (self.d[ry], self.d[rx]);
            let v = if kind == Op::Addx {
                self.add_core(s, d, x, size, true)
            } else {
                self.sub_core(s, d, x, size, true, true)
            };
            self.set_dreg(rx, size, v);
        } else {
            let se = self.ea(bus, 0x20 | ry as u16, size);
            let s = self.read_ea(bus, se, size);
            let de = self.ea(bus, 0x20 | rx as u16, size);
            let d = self.read_ea(bus, de, size);
            let v = if kind == Op::Addx {
                self.add_core(s, d, x, size, true)
            } else {
                self.sub_core(s, d, x, size, true, true)
            };
            self.write_ea(bus, de, size, v);
        }
    }

    #[inline(always)]
    fn x_cmp<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let size = std_size(op);
        let ea = self.ea(bus, op & 0x3F, size);
        let s = self.read_ea(bus, ea, size);
        let d = self.d[dreg(op)];
        self.cmp_core(s, d, size);
    }

    #[inline(always)]
    fn x_cmpm<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        let size = std_size(op);
        let se = self.ea(bus, 0x18 | (op & 7), size);
        let s = self.read_ea(bus, se, size);
        let de = self.ea(bus, 0x18 | dreg(op) as u16, size);
        let d = self.read_ea(bus, de, size);
        self.cmp_core(s, d, size);
    }

    #[inline(always)]
    fn x_exg<B: Bus>(&mut self, _bus: &mut B, _kind: Op, op: u16) {
        let rx = dreg(op);
        let ry = (op & 7) as usize;
        match op & 0x1F8 {
            0x140 => self.d.swap(rx, ry),
            0x148 => self.a.swap(rx, ry),
            _ => std::mem::swap(&mut self.d[rx], &mut self.a[ry]),
        }
    }

    #[inline(always)]
    fn x_shift_reg<B: Bus>(&mut self, _bus: &mut B, _kind: Op, op: u16) {
        let size = std_size(op);
        let count = if op & 0x20 != 0 {
            self.d[dreg(op)] & 63
        } else {
            match (op >> 9) & 7 {
                0 => 8,
                n => n as u32,
            }
        };
        let kind = Self::shift_kind((op >> 3) & 3);
        let r = (op & 7) as usize;
        let v = self.shift(kind, op & 0x100 != 0, self.d[r], count, size);
        self.set_dreg(r, size, v);
        self.cycles += 2;
    }

    #[inline(always)]
    fn x_bitfield<B: Bus>(&mut self, bus: &mut B, _kind: Op, op: u16) {
        self.op_bitfield(bus, op);
    }

    // ---------------------------------------------------------------- bit operations

    #[inline(always)]
    fn bit_op<B: Bus>(&mut self, bus: &mut B, op: u16, bit: u32) {
        let kind = (op >> 6) & 3;
        if (op >> 3) & 7 == 0 {
            let r = (op & 7) as usize;
            let m = 1u32 << (bit & 31);
            self.z = self.d[r] & m == 0;
            match kind {
                1 => self.d[r] ^= m,
                2 => self.d[r] &= !m,
                3 => self.d[r] |= m,
                _ => {}
            }
        } else {
            let ea = self.ea(bus, op & 0x3F, Size::Byte);
            let v = self.read_ea(bus, ea, Size::Byte);
            let m = 1u32 << (bit & 7);
            self.z = v & m == 0;
            let r = match kind {
                1 => v ^ m,
                2 => v & !m,
                3 => v | m,
                _ => return,
            };
            self.write_ea(bus, ea, Size::Byte, r);
        }
    }

    fn op_movep<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let dr = dreg(op);
        let disp = self.fetch16(bus) as i16 as i32 as u32;
        let addr = self.a[(op & 7) as usize].wrapping_add(disp);
        match (op >> 6) & 7 {
            4 => {
                let hi = self.read8(bus, addr) as u32;
                let lo = self.read8(bus, addr.wrapping_add(2)) as u32;
                self.set_dreg(dr, Size::Word, hi << 8 | lo);
            }
            5 => {
                let mut v = 0u32;
                for i in 0..4 {
                    v = v << 8 | self.read8(bus, addr.wrapping_add(i * 2)) as u32;
                }
                self.d[dr] = v;
            }
            6 => {
                let v = self.d[dr];
                self.write8(bus, addr, (v >> 8) as u8);
                self.write8(bus, addr.wrapping_add(2), v as u8);
            }
            _ => {
                let v = self.d[dr];
                for i in 0..4u32 {
                    self.write8(bus, addr.wrapping_add(i * 2), (v >> (24 - i * 8)) as u8);
                }
            }
        }
    }

    // ---------------------------------------------------------------- 68020+ compare/swap

    fn op_cmp2<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let size = match (op >> 9) & 3 {
            0 => Size::Byte,
            1 => Size::Word,
            _ => Size::Long,
        };
        let ext = self.fetch16(bus);
        let addr = self.ea_addr(bus, op & 0x3F);
        let lower = self.read_ea(bus, Ea::Mem(addr), size);
        let upper = self.read_ea(bus, Ea::Mem(addr.wrapping_add(size.bytes())), size);
        let r = ((ext >> 12) & 15) as usize;
        let (val, lower, upper, mask) = if r >= 8 {
            (self.a[r - 8], size.sext(lower), size.sext(upper), 0xFFFF_FFFFu32)
        } else {
            (self.d[r] & size.mask(), lower, upper, size.mask())
        };
        // In range iff (val - lower) <= (upper - lower), modulo the operand width.
        // This covers both signed and unsigned bound pairs.
        self.z = val == lower || val == upper;
        self.c = (val.wrapping_sub(lower) & mask) > (upper.wrapping_sub(lower) & mask);
        if ext & 0x800 != 0 && self.c {
            self.exception2(bus, vector::CHK);
        }
    }

    fn op_cas<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let size = match (op >> 9) & 3 {
            1 => Size::Byte,
            2 => Size::Word,
            _ => Size::Long,
        };
        let ext = self.fetch16(bus);
        let ea = self.ea(bus, op & 0x3F, size);
        let m = self.read_ea(bus, ea, size);
        let dc = (ext & 7) as usize;
        let du = ((ext >> 6) & 7) as usize;
        let c = self.d[dc];
        self.cmp_core(c, m, size);
        if self.z {
            let u = self.d[du];
            self.write_ea(bus, ea, size, u);
        } else {
            self.set_dreg(dc, size, m);
        }
    }

    fn op_cas2<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let size = if op == 0x0CFC { Size::Word } else { Size::Long };
        let e1 = self.fetch16(bus);
        let e2 = self.fetch16(bus);
        let reg = |cpu: &Cpu, e: u16| {
            let r = ((e >> 12) & 15) as usize;
            if r < 8 { cpu.d[r] } else { cpu.a[r - 8] }
        };
        let (addr1, addr2) = (reg(self, e1), reg(self, e2));
        let (dc1, du1) = ((e1 & 7) as usize, ((e1 >> 6) & 7) as usize);
        let (dc2, du2) = ((e2 & 7) as usize, ((e2 >> 6) & 7) as usize);
        let m1 = self.read_ea(bus, Ea::Mem(addr1), size);
        let m2 = self.read_ea(bus, Ea::Mem(addr2), size);
        let c1 = self.d[dc1];
        self.cmp_core(c1, m1, size);
        if self.z {
            let c2 = self.d[dc2];
            self.cmp_core(c2, m2, size);
            if self.z {
                let (u1, u2) = (self.d[du1], self.d[du2]);
                self.write_ea(bus, Ea::Mem(addr1), size, u1);
                self.write_ea(bus, Ea::Mem(addr2), size, u2);
                return;
            }
        }
        self.set_dreg(dc1, size, m1);
        self.set_dreg(dc2, size, m2);
    }

    // ---------------------------------------------------------------- control registers

    fn op_movec<B: Bus>(&mut self, bus: &mut B, op: u16) {
        if !self.s {
            return self.privilege_violation(bus);
        }
        let ext = self.fetch16(bus);
        let r = ((ext >> 12) & 15) as usize;
        let ctrl = ext & 0xFFF;
        if op == 0x4E7A {
            let v = match ctrl {
                0x000 => self.sfc,
                0x001 => self.dfc,
                0x002 => self.cacr,
                0x800 => self.get_usp(),
                0x801 => self.vbr,
                0x802 => self.caar,
                0x803 => self.get_msp(),
                0x804 => self.get_isp(),
                _ => return self.illegal(bus),
            };
            if r < 8 {
                self.d[r] = v;
            } else {
                self.a[r - 8] = v;
            }
        } else {
            let v = if r < 8 { self.d[r] } else { self.a[r - 8] };
            match ctrl {
                0x000 => self.sfc = v & 7,
                0x001 => self.dfc = v & 7,
                0x002 => self.write_cacr(v),
                0x800 => self.set_usp(v),
                0x801 => self.vbr = v,
                0x802 => self.caar = v,
                0x803 => self.set_msp(v),
                0x804 => self.set_isp(v),
                _ => self.illegal(bus),
            }
        }
    }

    // ---------------------------------------------------------------- MOVEM

    #[inline(always)]
    fn op_movem_to_mem<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let size = if op & 0x40 != 0 { Size::Long } else { Size::Word };
        let mask = self.fetch16(bus);
        let reg = (op & 7) as usize;
        if (op >> 3) & 7 == 4 {
            let initial = self.a[reg];
            let mut addr = initial;
            for i in 0..16 {
                if mask & (1 << i) == 0 {
                    continue;
                }
                let r = 15 - i;
                addr = addr.wrapping_sub(size.bytes());
                let v = if r < 8 {
                    self.d[r]
                } else if r - 8 == reg {
                    // 68020+: the value written is the initial value minus the operand size.
                    initial.wrapping_sub(size.bytes())
                } else {
                    self.a[r - 8]
                };
                self.write_ea(bus, Ea::Mem(addr), size, v);
            }
            self.a[reg] = addr;
        } else {
            let mut addr = self.ea_addr(bus, op & 0x3F);
            for r in 0..16 {
                if mask & (1 << r) == 0 {
                    continue;
                }
                let v = if r < 8 { self.d[r] } else { self.a[r - 8] };
                self.write_ea(bus, Ea::Mem(addr), size, v);
                addr = addr.wrapping_add(size.bytes());
            }
        }
    }

    #[inline(always)]
    fn op_movem_from_mem<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let size = if op & 0x40 != 0 { Size::Long } else { Size::Word };
        let mask = self.fetch16(bus);
        let reg = (op & 7) as usize;
        let postinc = (op >> 3) & 7 == 3;
        let mut addr = if postinc { self.a[reg] } else { self.ea_addr(bus, op & 0x3F) };
        for r in 0..16 {
            if mask & (1 << r) == 0 {
                continue;
            }
            let v = size.sext(self.read_ea(bus, Ea::Mem(addr), size));
            if r < 8 {
                self.d[r] = v;
            } else {
                self.a[r - 8] = v;
            }
            addr = addr.wrapping_add(size.bytes());
        }
        if postinc {
            self.a[reg] = addr;
        }
    }

    // ---------------------------------------------------------------- multiply / divide

    #[inline(always)]
    fn op_mul_l<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let ext = self.fetch16(bus);
        let ea = self.ea(bus, op & 0x3F, Size::Long);
        let src = self.read_ea(bus, ea, Size::Long);
        let dl = ((ext >> 12) & 7) as usize;
        let dh = (ext & 7) as usize;
        let wide = ext & 0x400 != 0;
        let prod: u64 = if ext & 0x800 != 0 {
            (self.d[dl] as i32 as i64).wrapping_mul(src as i32 as i64) as u64
        } else {
            (self.d[dl] as u64).wrapping_mul(src as u64)
        };
        self.c = false;
        if wide {
            self.d[dh] = (prod >> 32) as u32;
            self.d[dl] = prod as u32;
            self.n = prod >> 63 != 0;
            self.z = prod == 0;
            self.v = false;
        } else {
            let lo = prod as u32;
            self.v = if ext & 0x800 != 0 {
                prod as i64 != lo as i32 as i64
            } else {
                prod >> 32 != 0
            };
            self.d[dl] = lo;
            self.n = lo & 0x8000_0000 != 0;
            self.z = lo == 0;
        }
        self.cycles += 42;
    }

    #[inline(always)]
    fn op_div_w<B: Bus>(&mut self, bus: &mut B, op: u16, signed: bool) {
        let ea = self.ea(bus, op & 0x3F, Size::Word);
        let src = self.read_ea(bus, ea, Size::Word);
        let r = dreg(op);
        if src == 0 {
            self.c = false;
            self.exception2(bus, vector::ZERO_DIVIDE);
            return;
        }
        let dvd = self.d[r];
        let (q, rem, overflow) = if signed {
            let (a, b) = (dvd as i32 as i64, src as u16 as i16 as i64);
            let q = a / b;
            (q as u32, (a % b) as u32, !(-32768..=32767).contains(&q))
        } else {
            let q = dvd / src;
            (q, dvd % src, q > 0xFFFF)
        };
        self.c = false;
        if overflow {
            self.v = true;
            self.n = true;
            self.z = false;
        } else {
            self.d[r] = (rem & 0xFFFF) << 16 | (q & 0xFFFF);
            self.n = q & 0x8000 != 0;
            self.z = q & 0xFFFF == 0;
            self.v = false;
        }
        self.cycles += if signed { 54 } else { 42 };
    }

    fn op_div_l<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let ext = self.fetch16(bus);
        let ea = self.ea(bus, op & 0x3F, Size::Long);
        let src = self.read_ea(bus, ea, Size::Long);
        let dq = ((ext >> 12) & 7) as usize;
        let dr = (ext & 7) as usize;
        let signed = ext & 0x800 != 0;
        let wide = ext & 0x400 != 0;
        self.cycles += if signed { 88 } else { 76 };
        if src == 0 {
            self.c = false;
            self.exception2(bus, vector::ZERO_DIVIDE);
            return;
        }
        let (q, rem, overflow) = if signed {
            let dvd: i128 = if wide {
                (((self.d[dr] as u64) << 32) | self.d[dq] as u64) as i64 as i128
            } else {
                self.d[dq] as i32 as i128
            };
            let s = src as i32 as i128;
            let q = dvd / s;
            (q as u32, (dvd % s) as u32, q < i32::MIN as i128 || q > i32::MAX as i128)
        } else {
            let dvd: u64 = if wide { ((self.d[dr] as u64) << 32) | self.d[dq] as u64 } else { self.d[dq] as u64 };
            let s = src as u64;
            let q = dvd / s;
            (q as u32, (dvd % s) as u32, q > 0xFFFF_FFFF)
        };
        self.c = false;
        if overflow {
            self.v = true;
            self.n = true;
            self.z = false;
            return;
        }
        if wide || dr != dq {
            self.d[dr] = rem;
        }
        self.d[dq] = q;
        self.n = q & 0x8000_0000 != 0;
        self.z = q == 0;
        self.v = false;
    }

    // ---------------------------------------------------------------- BCD

    fn abcd(&mut self, src: u32, dst: u32) -> u32 {
        let mut res = (src & 0xF) + (dst & 0xF) + self.x as u32;
        let v_pre = !res;
        if res > 9 {
            res += 6;
        }
        res += (src & 0xF0) + (dst & 0xF0);
        self.c = res > 0x99;
        self.x = self.c;
        if self.c {
            res = res.wrapping_sub(0xA0);
        }
        self.v = v_pre & res & 0x80 != 0;
        self.n = res & 0x80 != 0;
        let res = res & 0xFF;
        if res != 0 {
            self.z = false;
        }
        res
    }

    fn sbcd(&mut self, src: u32, dst: u32) -> u32 {
        let mut res = (dst & 0xF).wrapping_sub(src & 0xF).wrapping_sub(self.x as u32);
        let v_pre = !res;
        if res > 9 {
            res = res.wrapping_sub(6);
        }
        res = res.wrapping_add(dst & 0xF0).wrapping_sub(src & 0xF0);
        self.c = res > 0x99;
        self.x = self.c;
        if self.c {
            res = res.wrapping_add(0xA0);
        }
        let res = res & 0xFF;
        self.v = v_pre & res & 0x80 != 0;
        self.n = res & 0x80 != 0;
        if res != 0 {
            self.z = false;
        }
        res
    }

    /// Returns the value to write, or None when nothing changes.
    fn nbcd(&mut self, dst: u32) -> Option<u32> {
        let mut res = 0x9Au32.wrapping_sub(dst).wrapping_sub(self.x as u32) & 0xFF;
        let out = if res != 0x9A {
            let v_pre = !res;
            if res & 0x0F == 0x0A {
                res = (res & 0xF0) + 0x10;
            }
            res &= 0xFF;
            self.v = v_pre & res & 0x80 != 0;
            if res != 0 {
                self.z = false;
            }
            self.c = true;
            self.x = true;
            Some(res)
        } else {
            self.v = false;
            self.c = false;
            self.x = false;
            None
        };
        self.n = res & 0x80 != 0;
        out
    }

    // ---------------------------------------------------------------- shifts

    fn shift_kind(bits: u16) -> ShiftKind {
        match bits & 3 {
            0 => ShiftKind::As,
            1 => ShiftKind::Ls,
            2 => ShiftKind::Rox,
            _ => ShiftKind::Ro,
        }
    }

    /// Shift or rotate the low `size` bits of `val` by `count` (0 to 63), setting the flags.
    #[inline(always)]
    fn shift(&mut self, kind: ShiftKind, left: bool, val: u32, count: u32, size: Size) -> u32 {
        let bits = size.bits();
        let mask = size.mask() as u64;
        let v = val as u64 & mask;
        let r;
        match kind {
            // The bit shifted out last is found just past the end shifted towards (zeros,
            // or the sign for ASR, once everything has gone).
            ShiftKind::As | ShiftKind::Ls if left => {
                let wide = v << count;
                r = wide & mask;
                self.c = count > 0 && wide >> bits & 1 != 0;
                // ASL overflows if the sign changes on the way: the bits that pass
                // through it (or that it starts with) aren't all the same.
                self.v = kind == ShiftKind::As
                    && if count < bits {
                        let through = v >> (bits - 1 - count);
                        through != 0 && through != (2u64 << count) - 1
                    } else {
                        v != 0
                    };
                if count > 0 {
                    self.x = self.c;
                }
            }
            ShiftKind::As | ShiftKind::Ls => {
                let wide = if kind == ShiftKind::As { size.sext(val) as i32 as i64 } else { v as i64 };
                // One place short, so the last bit out is still there.
                let nearly = wide << 1 >> count;
                r = (nearly >> 1) as u64 & mask;
                self.c = count > 0 && nearly & 1 != 0;
                self.v = false;
                if count > 0 {
                    self.x = self.c;
                }
            }
            ShiftKind::Rox => {
                // X is one more bit, above the operand.
                let n = count % (bits + 1);
                let n = if left { n } else { (bits + 1 - n) % (bits + 1) };
                let w = v | (self.x as u64) << bits;
                let all = mask << 1 | 1;
                let w = (w << n | w >> (bits + 1 - n)) & all;
                r = w & mask;
                self.x = w >> bits != 0;
                self.c = self.x;
                self.v = false;
            }
            ShiftKind::Ro => {
                let n = count % bits;
                let n = if left { n } else { (bits - n) % bits };
                r = (v << n | v >> (bits - n)) & mask;
                self.c = count > 0 && if left { r & 1 != 0 } else { r >> (bits - 1) != 0 };
                self.v = false;
            }
        }
        let r = r as u32;
        self.n = r & size.msb() != 0;
        self.z = r == 0;
        r
    }

    // ---------------------------------------------------------------- bitfields

    fn op_bitfield<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let kind = (op >> 8) & 7; // 0 TST 1 EXTU 2 CHG 3 EXTS 4 CLR 5 FFO 6 SET 7 INS
        let ext = self.fetch16(bus);
        let offset: i32 = if ext & 0x800 != 0 {
            self.d[((ext >> 6) & 7) as usize] as i32
        } else {
            ((ext >> 6) & 31) as i32
        };
        let width = {
            let w = if ext & 0x20 != 0 { self.d[(ext & 7) as usize] & 31 } else { (ext & 31) as u32 };
            if w == 0 { 32 } else { w }
        };
        let reg = ((ext >> 12) & 7) as usize;
        let wmask: u32 = if width == 32 { !0 } else { (1 << width) - 1 };
        let ins_val = self.d[reg] & wmask;
        self.cycles += 8;

        // Extract the field (right-aligned) and provide a writer for modifying ops.
        let field: u32;
        if (op >> 3) & 7 == 0 {
            let r = (op & 7) as usize;
            let off = offset as u32 & 31;
            let rot = self.d[r].rotate_left(off);
            field = rot >> (32 - width);
            let top = wmask << (32 - width);
            let new_rot = match kind {
                2 => Some(rot ^ top),
                4 => Some(rot & !top),
                6 => Some(rot | top),
                7 => Some((rot & !top) | (ins_val << (32 - width))),
                _ => None,
            };
            if let Some(n) = new_rot {
                self.d[r] = n.rotate_right(off);
            }
        } else {
            let addr = self.ea_addr(bus, op & 0x3F);
            let base = addr.wrapping_add((offset >> 3) as u32);
            let bit_off = (offset & 7) as u32;
            let nbytes = (bit_off + width).div_ceil(8);
            let mut v: u64 = 0;
            for i in 0..nbytes {
                v = v << 8 | self.read8(bus, base.wrapping_add(i)) as u64;
            }
            v <<= 8 * (8 - nbytes);
            field = ((v << bit_off) >> (64 - width)) as u32;
            let m64 = (wmask as u64) << (64 - bit_off - width);
            let nv = match kind {
                2 => Some(v ^ m64),
                4 => Some(v & !m64),
                6 => Some(v | m64),
                7 => Some((v & !m64) | ((ins_val as u64) << (64 - bit_off - width))),
                _ => None,
            };
            if let Some(nv) = nv {
                for i in 0..nbytes {
                    let b = (nv >> (56 - 8 * i)) as u8;
                    self.write8(bus, base.wrapping_add(i), b);
                }
            }
        }

        let flag_src = if kind == 7 { ins_val } else { field };
        self.n = flag_src >> (width - 1) & 1 != 0;
        self.z = flag_src == 0;
        self.v = false;
        self.c = false;
        match kind {
            1 => self.d[reg] = field,
            3 => {
                self.d[reg] = if width == 32 { field } else { ((field << (32 - width)) as i32 >> (32 - width)) as u32 };
            }
            5 => {
                let lz = if field == 0 { width } else { (field << (32 - width)).leading_zeros() };
                self.d[reg] = (offset as u32).wrapping_add(lz);
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- MMU (no translation)

    fn op_mmu<B: Bus>(&mut self, bus: &mut B, op: u16) {
        if !self.s {
            return self.privilege_violation(bus);
        }
        let ext = self.fetch16(bus);
        let ea_field = op & 0x3F;
        let has_ext_ea = (ea_field >> 3) & 7 >= 2;
        match ext >> 13 {
            0 | 2 | 3 => {
                let preg = (ext >> 10) & 7;
                let to_mem = ext & 0x200 != 0;
                enum R {
                    Tt0,
                    Tt1,
                    Tc,
                    Srp,
                    Crp,
                    Mmusr,
                }
                let reg = match (ext >> 13, preg) {
                    (0, 2) => R::Tt0,
                    (0, 3) => R::Tt1,
                    (2, 0) => R::Tc,
                    (2, 2) => R::Srp,
                    (2, 3) => R::Crp,
                    (3, 0) => R::Mmusr,
                    _ => return self.line_f(bus),
                };
                match reg {
                    R::Srp | R::Crp => {
                        let addr = match self.ea(bus, ea_field, Size::Long) {
                            Ea::Mem(a) => a,
                            _ => return self.line_f(bus),
                        };
                        if to_mem {
                            let v = if matches!(reg, R::Srp) { self.mmu.srp } else { self.mmu.crp };
                            self.write32(bus, addr, (v >> 32) as u32);
                            self.write32(bus, addr.wrapping_add(4), v as u32);
                        } else {
                            let hi = self.read32(bus, addr) as u64;
                            let lo = self.read32(bus, addr.wrapping_add(4)) as u64;
                            if matches!(reg, R::Srp) {
                                self.mmu.srp = hi << 32 | lo;
                            } else {
                                self.mmu.crp = hi << 32 | lo;
                            }
                        }
                    }
                    R::Mmusr => {
                        let ea = self.ea(bus, ea_field, Size::Word);
                        if to_mem {
                            let v = self.mmu.mmusr as u32;
                            self.write_ea(bus, ea, Size::Word, v);
                        } else {
                            self.mmu.mmusr = self.read_ea(bus, ea, Size::Word) as u16;
                        }
                    }
                    _ => {
                        let ea = self.ea(bus, ea_field, Size::Long);
                        if to_mem {
                            let v = match reg {
                                R::Tt0 => self.mmu.tt0,
                                R::Tt1 => self.mmu.tt1,
                                _ => self.mmu.tc,
                            };
                            self.write_ea(bus, ea, Size::Long, v);
                        } else {
                            let v = self.read_ea(bus, ea, Size::Long);
                            match reg {
                                R::Tt0 => self.mmu.tt0 = v,
                                R::Tt1 => self.mmu.tt1 = v,
                                _ => self.mmu.tc = v,
                            }
                        }
                    }
                }
            }
            1 => {
                // PLOAD (mode 0) and PFLUSH with an EA (mode 6) consume their EA.
                let mode = (ext >> 10) & 7;
                if (mode == 0 || mode == 6) && has_ext_ea {
                    self.ea(bus, ea_field, Size::Long);
                }
            }
            4 => {
                // PTEST: no translation tree, so report an empty status.
                if has_ext_ea {
                    self.ea(bus, ea_field, Size::Long);
                }
                if ext & 0x100 != 0 {
                    self.a[((ext >> 5) & 7) as usize] = 0;
                }
                self.mmu.mmusr = 0;
            }
            _ => self.line_f(bus),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Cpu {
        /// A shift as the 68030's manual describes it, one place at a time.
        fn shift_by_ones(&mut self, kind: ShiftKind, left: bool, val: u32, count: u32, size: Size) -> u32 {
            let mask = size.mask();
            let msb = size.msb();
            let mut v = val & mask;
            let mut c = false;
            let mut overflow = false;
            match kind {
                ShiftKind::As | ShiftKind::Ls => {
                    for _ in 0..count {
                        if left {
                            c = v & msb != 0;
                            let nv = (v << 1) & mask;
                            if (nv ^ v) & msb != 0 {
                                overflow = true;
                            }
                            v = nv;
                        } else {
                            c = v & 1 != 0;
                            let fill = if kind == ShiftKind::As { v & msb } else { 0 };
                            v = (v >> 1) | fill;
                        }
                    }
                    if count > 0 {
                        self.x = c;
                    }
                    self.c = c;
                    self.v = kind == ShiftKind::As && overflow;
                }
                ShiftKind::Rox => {
                    let mut x = self.x;
                    for _ in 0..count {
                        if left {
                            let out = v & msb != 0;
                            v = ((v << 1) | x as u32) & mask;
                            x = out;
                        } else {
                            let out = v & 1 != 0;
                            v = (v >> 1) | if x { msb } else { 0 };
                            x = out;
                        }
                    }
                    self.x = x;
                    self.c = x;
                    self.v = false;
                }
                ShiftKind::Ro => {
                    for _ in 0..count {
                        if left {
                            c = v & msb != 0;
                            v = ((v << 1) | c as u32) & mask;
                        } else {
                            c = v & 1 != 0;
                            v = (v >> 1) | if c { msb } else { 0 };
                        }
                    }
                    self.c = count > 0 && c;
                    self.v = false;
                }
            }
            self.n = v & msb != 0;
            self.z = v == 0;
            v
        }
    }

    #[test]
    fn shifts_match_shifting_one_place_at_a_time() {
        let (mut one, mut fast) = (Cpu::new(), Cpu::new());
        let mut seed = 1u32;
        for size in [Size::Byte, Size::Word, Size::Long] {
            for kind in [ShiftKind::As, ShiftKind::Ls, ShiftKind::Rox, ShiftKind::Ro] {
                for i in 0..300u32 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let v = match i {
                        0 => 0,
                        1 => !0,
                        2 => size.msb(),
                        3 => 1,
                        4 => !size.msb(),
                        _ => seed ^ seed >> 15,
                    };
                    for count in 0..64 {
                        for (left, x) in [(false, false), (false, true), (true, false), (true, true)] {
                            for c in [&mut one, &mut fast] {
                                c.set_ccr(if x { 0x10 } else { 0 });
                            }
                            let want = one.shift_by_ones(kind, left, v, count, size);
                            let got = fast.shift(kind, left, v, count, size);
                            assert_eq!((got, fast.ccr()), (want, one.ccr()), "{size:?} left {left} {v:08X} by {count} x {x}");
                        }
                    }
                }
            }
        }
    }
}
