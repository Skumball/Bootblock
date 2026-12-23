//! Opcode decoding. A 65,536-entry table mapping each opcode word to an operation is
//! built once when the CPU is created; execution re-extracts operand fields from the
//! opcode. Invalid addressing modes decode to `Illegal`.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Op {
    Illegal,
    LineA,
    LineF,
    // line 0
    OriCcr,
    OriSr,
    AndiCcr,
    AndiSr,
    EoriCcr,
    EoriSr,
    Movep,
    BitDyn,
    BitImm,
    Ori,
    Andi,
    Subi,
    Addi,
    Eori,
    Cmpi,
    Cmp2Chk2,
    Cas,
    Cas2,
    Moves,
    // lines 1-3
    Move,
    Movea,
    // line 4
    Reset,
    Nop,
    Stop,
    Rte,
    Rtd,
    Rts,
    Trapv,
    Rtr,
    Movec,
    Trap,
    LinkW,
    LinkL,
    Unlk,
    MoveToUsp,
    MoveFromUsp,
    Jsr,
    Jmp,
    Swap,
    Bkpt,
    Pea,
    ExtW,
    ExtL,
    ExtbL,
    MovemToMem,
    MovemFromMem,
    Nbcd,
    MulL,
    DivL,
    MoveFromSr,
    MoveFromCcr,
    MoveToCcr,
    MoveToSr,
    Negx,
    Clr,
    Neg,
    Not,
    Tst,
    Tas,
    Lea,
    Chk,
    // line 5
    Addq,
    Subq,
    Scc,
    Dbcc,
    Trapcc,
    // line 6, 7
    Bcc,
    Moveq,
    // line 8
    DivuW,
    DivsW,
    Sbcd,
    Pack,
    Unpk,
    Or,
    // line 9 / D
    Sub,
    Suba,
    Subx,
    Add,
    Adda,
    Addx,
    // line B
    Cmp,
    Cmpa,
    Cmpm,
    Eor,
    // line C
    MuluW,
    MulsW,
    Abcd,
    Exg,
    And,
    // line E
    ShiftMem,
    ShiftReg,
    Bitfield,
    // line F
    Mmu,
}

// Addressing mode classes, one bit per mode: 0..6 = modes 0..6,
// 7 = abs.w, 8 = abs.l, 9 = d16(PC), 10 = d8(PC,Xn), 11 = #imm.
const ALL: u16 = 0x0FFF;
const DATA: u16 = ALL & !(1 << 1);
const CTRL: u16 = 1 << 2 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8 | 1 << 9 | 1 << 10;
const ALT: u16 = 0x01FF;
const DATA_ALT: u16 = ALT & !(1 << 1);
const MEM_ALT: u16 = ALT & !0b11;
const CTRL_ALT: u16 = 1 << 2 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8;

#[inline]
const fn ea_bit(op: u16) -> u16 {
    let mode = (op >> 3) & 7;
    let reg = op & 7;
    if mode < 7 {
        1 << mode
    } else if reg <= 4 {
        1 << (7 + reg)
    } else {
        0
    }
}

#[inline]
const fn ea_ok(op: u16, class: u16) -> bool {
    ea_bit(op) & class != 0
}

#[cfg(test)]
fn build_table() -> Box<[Op]> {
    (0..=0xFFFFu32).map(|op| decode(op as u16)).collect::<Vec<_>>().into_boxed_slice()
}

pub const fn decode(op: u16) -> Op {
    let mode = (op >> 3) & 7;
    let size_bits = (op >> 6) & 3;
    match op >> 12 {
        0x0 => decode_line0(op, mode, size_bits),
        0x1..=0x3 => {
            let dst_mode = (op >> 6) & 7;
            let byte = op >> 12 == 1;
            let src_class = if byte { DATA } else { ALL };
            if !ea_ok(op, src_class) {
                return Op::Illegal;
            }
            if dst_mode == 1 {
                if byte { Op::Illegal } else { Op::Movea }
            } else {
                // Destination field has register and mode swapped.
                let dst = ((op >> 9) & 7) | (dst_mode << 3);
                if ea_ok(dst, DATA_ALT) { Op::Move } else { Op::Illegal }
            }
        }
        0x4 => decode_line4(op, mode, size_bits),
        0x5 => {
            if size_bits == 3 {
                if mode == 1 {
                    Op::Dbcc
                } else if mode == 7 && op & 7 >= 2 && op & 7 <= 4 {
                    Op::Trapcc
                } else if ea_ok(op, DATA_ALT) {
                    Op::Scc
                } else {
                    Op::Illegal
                }
            } else {
                let class = if size_bits == 0 { DATA_ALT } else { ALT };
                if !ea_ok(op, class) {
                    Op::Illegal
                } else if op & 0x100 != 0 {
                    Op::Subq
                } else {
                    Op::Addq
                }
            }
        }
        0x6 => Op::Bcc,
        0x7 => {
            if op & 0x100 == 0 { Op::Moveq } else { Op::Illegal }
        }
        0x8 => {
            let opmode = (op >> 6) & 7;
            if opmode == 3 {
                if ea_ok(op, DATA) { Op::DivuW } else { Op::Illegal }
            } else if opmode == 7 {
                if ea_ok(op, DATA) { Op::DivsW } else { Op::Illegal }
            } else if op & 0x1F0 == 0x100 {
                Op::Sbcd
            } else if op & 0x1F0 == 0x140 {
                Op::Pack
            } else if op & 0x1F0 == 0x180 {
                Op::Unpk
            } else if op & 0x100 == 0 {
                if ea_ok(op, DATA) { Op::Or } else { Op::Illegal }
            } else if ea_ok(op, MEM_ALT) {
                Op::Or
            } else {
                Op::Illegal
            }
        }
        0x9 | 0xD => {
            let add = op >> 12 == 0xD;
            if size_bits == 3 {
                if ea_ok(op, ALL) {
                    if add { Op::Adda } else { Op::Suba }
                } else {
                    Op::Illegal
                }
            } else if op & 0x100 != 0 && mode <= 1 {
                if add { Op::Addx } else { Op::Subx }
            } else if op & 0x100 == 0 {
                let class = if size_bits == 0 { DATA } else { ALL };
                if ea_ok(op, class) {
                    if add { Op::Add } else { Op::Sub }
                } else {
                    Op::Illegal
                }
            } else if ea_ok(op, MEM_ALT) {
                if add { Op::Add } else { Op::Sub }
            } else {
                Op::Illegal
            }
        }
        0xA => Op::LineA,
        0xB => {
            if size_bits == 3 {
                if ea_ok(op, ALL) { Op::Cmpa } else { Op::Illegal }
            } else if op & 0x100 == 0 {
                let class = if size_bits == 0 { DATA } else { ALL };
                if ea_ok(op, class) { Op::Cmp } else { Op::Illegal }
            } else if mode == 1 {
                Op::Cmpm
            } else if ea_ok(op, DATA_ALT) {
                Op::Eor
            } else {
                Op::Illegal
            }
        }
        0xC => {
            let opmode = (op >> 6) & 7;
            if opmode == 3 {
                if ea_ok(op, DATA) { Op::MuluW } else { Op::Illegal }
            } else if opmode == 7 {
                if ea_ok(op, DATA) { Op::MulsW } else { Op::Illegal }
            } else if op & 0x1F0 == 0x100 {
                Op::Abcd
            } else if op & 0x1F8 == 0x140 || op & 0x1F8 == 0x148 || op & 0x1F8 == 0x188 {
                Op::Exg
            } else if op & 0x100 == 0 {
                if ea_ok(op, DATA) { Op::And } else { Op::Illegal }
            } else if ea_ok(op, MEM_ALT) {
                Op::And
            } else {
                Op::Illegal
            }
        }
        0xE => {
            if size_bits == 3 {
                if op & 0x800 != 0 {
                    // Bitfield instructions.
                    let kind = (op >> 8) & 7;
                    let readonly = matches!(kind, 0 | 1 | 3 | 5); // BFTST BFEXTU BFEXTS BFFFO
                    let ok = mode == 0 || ea_ok(op, if readonly { CTRL } else { CTRL_ALT });
                    if ok { Op::Bitfield } else { Op::Illegal }
                } else if ea_ok(op, MEM_ALT) {
                    Op::ShiftMem
                } else {
                    Op::Illegal
                }
            } else {
                Op::ShiftReg
            }
        }
        _ => {
            // Line F: coprocessor ID 0 is the 68030 MMU.
            if (op >> 9) & 7 == 0 && (op >> 6) & 7 == 0 { Op::Mmu } else { Op::LineF }
        }
    }
}

const fn decode_line0(op: u16, mode: u16, size_bits: u16) -> Op {
    match op {
        0x003C => return Op::OriCcr,
        0x007C => return Op::OriSr,
        0x023C => return Op::AndiCcr,
        0x027C => return Op::AndiSr,
        0x0A3C => return Op::EoriCcr,
        0x0A7C => return Op::EoriSr,
        0x0CFC | 0x0EFC => return Op::Cas2,
        _ => {}
    }
    if op & 0x100 != 0 {
        if mode == 1 {
            return Op::Movep;
        }
        let class = if size_bits == 0 { DATA } else { DATA_ALT };
        return if ea_ok(op, class) { Op::BitDyn } else { Op::Illegal };
    }
    let kind = (op >> 9) & 7;
    if size_bits == 3 {
        return match kind {
            0..=2 => {
                if ea_ok(op, CTRL) { Op::Cmp2Chk2 } else { Op::Illegal }
            }
            3 => Op::Illegal, // CALLM/RTM: 68020 only
            4 => {
                if ea_ok(op, DATA_ALT) { Op::BitImm } else { Op::Illegal }
            }
            5..=7 => {
                if ea_ok(op, MEM_ALT) { Op::Cas } else { Op::Illegal }
            }
            _ => Op::Illegal,
        };
    }
    match kind {
        0 => if ea_ok(op, DATA_ALT) { Op::Ori } else { Op::Illegal },
        1 => if ea_ok(op, DATA_ALT) { Op::Andi } else { Op::Illegal },
        2 => if ea_ok(op, DATA_ALT) { Op::Subi } else { Op::Illegal },
        3 => if ea_ok(op, DATA_ALT) { Op::Addi } else { Op::Illegal },
        4 => {
            // Static bit ops: size field selects BTST/BCHG/BCLR (BSET handled above).
            let class = if size_bits == 0 { DATA & !(1 << 11) } else { DATA_ALT };
            if ea_ok(op, class) { Op::BitImm } else { Op::Illegal }
        }
        5 => if ea_ok(op, DATA_ALT) { Op::Eori } else { Op::Illegal },
        6 => if ea_ok(op, DATA & !(1 << 11)) { Op::Cmpi } else { Op::Illegal },
        _ => if ea_ok(op, MEM_ALT) { Op::Moves } else { Op::Illegal },
    }
}

const fn decode_line4(op: u16, mode: u16, size_bits: u16) -> Op {
    match op {
        0x4AFC => return Op::Illegal,
        0x4E70 => return Op::Reset,
        0x4E71 => return Op::Nop,
        0x4E72 => return Op::Stop,
        0x4E73 => return Op::Rte,
        0x4E74 => return Op::Rtd,
        0x4E75 => return Op::Rts,
        0x4E76 => return Op::Trapv,
        0x4E77 => return Op::Rtr,
        0x4E7A | 0x4E7B => return Op::Movec,
        _ => {}
    }
    match op & 0xFFF8 {
        0x4E40 | 0x4E48 => return Op::Trap,
        0x4E50 => return Op::LinkW,
        0x4E58 => return Op::Unlk,
        0x4E60 => return Op::MoveToUsp,
        0x4E68 => return Op::MoveFromUsp,
        0x4808 => return Op::LinkL,
        0x4840 => return Op::Swap,
        0x4848 => return Op::Bkpt,
        0x4880 => return Op::ExtW,
        0x48C0 => return Op::ExtL,
        0x49C0 => return Op::ExtbL,
        _ => {}
    }
    match op & 0xFFC0 {
        0x4E80 => return if ea_ok(op, CTRL) { Op::Jsr } else { Op::Illegal },
        0x4EC0 => return if ea_ok(op, CTRL) { Op::Jmp } else { Op::Illegal },
        0x4840 => return if ea_ok(op, CTRL) { Op::Pea } else { Op::Illegal },
        0x4880 | 0x48C0 => {
            return if ea_ok(op, CTRL_ALT | 1 << 4) { Op::MovemToMem } else { Op::Illegal };
        }
        0x4C80 | 0x4CC0 => {
            return if ea_ok(op, CTRL | 1 << 3) { Op::MovemFromMem } else { Op::Illegal };
        }
        0x4800 => return if ea_ok(op, DATA_ALT) { Op::Nbcd } else { Op::Illegal },
        0x4C00 => return if ea_ok(op, DATA) { Op::MulL } else { Op::Illegal },
        0x4C40 => return if ea_ok(op, DATA) { Op::DivL } else { Op::Illegal },
        0x40C0 => return if ea_ok(op, DATA_ALT) { Op::MoveFromSr } else { Op::Illegal },
        0x42C0 => return if ea_ok(op, DATA_ALT) { Op::MoveFromCcr } else { Op::Illegal },
        0x44C0 => return if ea_ok(op, DATA) { Op::MoveToCcr } else { Op::Illegal },
        0x46C0 => return if ea_ok(op, DATA) { Op::MoveToSr } else { Op::Illegal },
        0x4AC0 => return if ea_ok(op, DATA_ALT) { Op::Tas } else { Op::Illegal },
        _ => {}
    }
    if op & 0x1C0 == 0x1C0 {
        return if ea_ok(op, CTRL) { Op::Lea } else { Op::Illegal };
    }
    if op & 0x1C0 == 0x180 || op & 0x1C0 == 0x100 {
        return if ea_ok(op, DATA) { Op::Chk } else { Op::Illegal };
    }
    if size_bits == 3 {
        return Op::Illegal;
    }
    let _ = mode;
    match op & 0xFF00 {
        0x4000 => if ea_ok(op, DATA_ALT) { Op::Negx } else { Op::Illegal },
        0x4200 => if ea_ok(op, DATA_ALT) { Op::Clr } else { Op::Illegal },
        0x4400 => if ea_ok(op, DATA_ALT) { Op::Neg } else { Op::Illegal },
        0x4600 => if ea_ok(op, DATA_ALT) { Op::Not } else { Op::Illegal },
        0x4A00 => {
            let class = if size_bits == 0 { DATA } else { ALL };
            if ea_ok(op, class) { Op::Tst } else { Op::Illegal }
        }
        _ => Op::Illegal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_opcode_decodes() {
        let t = build_table();
        assert_eq!(t.len(), 65536);
        let illegal = t.iter().filter(|o| **o == Op::Illegal).count();
        // Sanity bound: the 68030 leaves a few thousand opcode words unassigned.
        assert!(illegal > 1000 && illegal < 20000, "illegal count {illegal}");
    }

    #[test]
    fn spot_checks() {
        let cases: &[(u16, Op)] = &[
            (0x4E75, Op::Rts), (0x4E71, Op::Nop), (0x4E73, Op::Rte), (0x4AFC, Op::Illegal),
            (0x4840, Op::Swap), (0x4848, Op::Bkpt), (0x4850, Op::Pea), (0x4880, Op::ExtW),
            (0x4890, Op::MovemToMem), (0x48E7, Op::MovemToMem), (0x4CDF, Op::MovemFromMem),
            (0x49C0, Op::ExtbL), (0x41D0, Op::Lea), (0x4180, Op::Chk), (0x4100, Op::Chk),
            (0x4808, Op::LinkL), (0x4800, Op::Nbcd), (0x4C01, Op::MulL), (0x4C41, Op::DivL),
            (0x0ED0, Op::Cas), (0x0EFC, Op::Cas2), (0x0CFC, Op::Cas2), (0x00D0, Op::Cmp2Chk2),
            (0x06D0, Op::Illegal), (0x0108, Op::Movep), (0x0100, Op::BitDyn), (0x0800, Op::BitImm),
            (0x08C0, Op::BitImm), (0x003C, Op::OriCcr), (0x027C, Op::AndiSr), (0x0E10, Op::Moves),
            (0x50C8, Op::Dbcc), (0x51FA, Op::Trapcc), (0x51FC, Op::Trapcc), (0x57C0, Op::Scc),
            (0x5281, Op::Addq), (0x5388, Op::Subq), (0x6000, Op::Bcc), (0x7001, Op::Moveq),
            (0x7101, Op::Illegal), (0x8101, Op::Sbcd), (0x8141, Op::Pack), (0x8181, Op::Unpk),
            (0x80C1, Op::DivuW), (0x81C1, Op::DivsW), (0xC101, Op::Abcd), (0xC141, Op::Exg),
            (0xC149, Op::Exg), (0xC189, Op::Exg), (0xC0C1, Op::MuluW), (0xD182, Op::Addx),
            (0xD0C0, Op::Adda), (0xB308, Op::Cmpm), (0xB340, Op::Eor), (0xB0C0, Op::Cmpa),
            (0xE300, Op::ShiftReg), (0xE0D0, Op::ShiftMem), (0xE9C0, Op::Bitfield),
            (0xEFD0, Op::Bitfield), (0xEFD8, Op::Illegal), (0xA000, Op::LineA),
            (0xF000, Op::Mmu), (0xF010, Op::Mmu), (0xF200, Op::LineF), (0xF040, Op::LineF),
            (0x2040, Op::Movea), (0x1040, Op::Illegal), (0x13FC, Op::Move), (0x23C8, Op::Move),
            (0x2E7C, Op::Movea), (0x4E7B, Op::Movec), (0x4E43, Op::Trap), (0x4AC0, Op::Tas),
            (0x4A48, Op::Tst), (0x4A3A, Op::Tst), (0x4A3C, Op::Tst), (0x4EB8, Op::Jsr), (0x4ED0, Op::Jmp),
        ];
        for &(op, want) in cases {
            assert_eq!(decode(op), want, "opcode {op:04X}");
        }
    }
}
