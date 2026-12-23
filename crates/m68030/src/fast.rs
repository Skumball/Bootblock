//! A handler for each common instruction, size and addressing mode.
//!
//! `ops` has one implementation of each instruction, which works out the size, the
//! addressing modes and so on from the opcode. Here the common ones are compiled once
//! for each opcode with its register fields (and small immediate data) taken out: the
//! rest of the opcode is a constant, so that working out folds away. The opcodes are
//! found with the decoder itself, when this is compiled, and the CPU's table gives each
//! opcode's handler; handler 0 is for everything else.

use crate::decode::{decode, Op};
use crate::{Bus, Cpu};

pub(crate) type Handler<B> = fn(&mut Cpu, &mut B, u16);

const ROWS: usize = 96;
const MAX: usize = ROWS * 16;

#[derive(Clone, Copy)]
struct Pattern {
    /// The opcode without the bits in `varies`.
    fixed: u16,
    varies: u16,
    kind: Op,
}

/// The bits of `op` left to its handler to look at: None if it has no handler.
const fn varies(op: u16) -> Option<u16> {
    use Op::*;
    // The register of the effective address (mode 7's says which mode).
    let ea = if (op >> 3) & 7 == 7 { 0 } else { 7 };
    let dn = 0xE00;
    Some(match decode(op) {
        Move | Movea => ea | if (op >> 6) & 7 == 7 { 0 } else { dn },
        BitDyn | Lea | DivuW | DivsW | MuluW | MulsW | Or | And | Eor | Add | Sub | Adda | Suba | Cmp | Cmpa | Addq | Subq => ea | dn,
        BitImm | Ori | Andi | Subi | Addi | Eori | Cmpi | Jsr | Jmp | Pea | MovemToMem | MovemFromMem | Negx | Neg | Not | Clr | Tst | MulL => ea,
        Scc => ea | 0xF00,
        Swap | ExtW | ExtL | ExtbL | LinkW | LinkL | Unlk | Dbcc => 7,
        Cmpm | Addx | Subx | Exg | ShiftReg => dn | 7,
        Moveq => dn | 0xFF,
        // A byte displacement, or a longer one following.
        Bcc => if op & 0xFF == 0 || op & 0xFF == 0xFF { 0 } else { 0xFF },
        Rts | Nop => 0,
        _ => return None,
    })
}

/// The first opcode with `op`'s handler.
const fn first(op: u16, varies: u16) -> u16 {
    if varies == 0xFF { op & 0xFF00 | 1 } else { op & !varies }
}

#[allow(long_running_const_eval)]
const PATTERNS: ([Pattern; MAX], usize) = {
    let mut p = [Pattern { fixed: 0, varies: 0xFFFF, kind: Op::Illegal }; MAX];
    let mut n = 1;
    let mut op = 0u32;
    while op < 0x10000 {
        if let Some(v) = varies(op as u16) {
            if first(op as u16, v) == op as u16 {
                p[n] = Pattern { fixed: op as u16 & !v, varies: v, kind: decode(op as u16) };
                n += 1;
            }
        }
        op += 1;
    }
    (p, n)
};

fn handler<B: Bus, const I: usize>(cpu: &mut Cpu, bus: &mut B, op: u16) {
    let p = const { PATTERNS.0[I] };
    if I == 0 || I >= const { PATTERNS.1 } {
        cpu.execute(bus, decode(op), op);
    } else {
        cpu.execute_hot(bus, p.kind, op & p.varies | p.fixed);
    }
}

/// Each opcode's handler number.
pub(crate) fn build_table() -> Box<[u16; 0x10000]> {
    let mut firsts = std::collections::HashMap::new();
    for op in 0..=0xFFFFu16 {
        if varies(op).is_some_and(|v| first(op, v) == op) {
            let n = firsts.len() as u16 + 1;
            firsts.insert(op, n);
        }
    }
    let table: Vec<u16> = (0..=0xFFFFu16).map(|op| varies(op).map_or(0, |v| firsts[&first(op, v)])).collect();
    table.try_into().unwrap()
}

macro_rules! row {
    ($b:ty, $r:literal: $($i:literal)*) => { [$(handler::<$b, { $r * 16 + $i }>),*] };
}
macro_rules! rows {
    ($b:ty: $($r:literal)*) => { [$(row!($b, $r: 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15)),*] };
}

struct Handlers<B>(std::marker::PhantomData<B>);

impl<B: Bus> Handlers<B> {
    const ALL: &'static [Handler<B>] = Self::ROWS.as_flattened();

    const ROWS: &'static [[Handler<B>; 16]; ROWS] = &rows!(B:
        0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
        32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63
        64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95);
}

#[inline(always)]
pub(crate) fn get<B: Bus>(n: u16) -> Handler<B> {
    Handlers::<B>::ALL[n as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table and the handlers agree: each opcode's handler was made for it.
    #[test]
    fn every_opcode_has_its_own_kind_of_handler() {
        let t = build_table();
        println!("{} handlers", PATTERNS.1 - 1);
        for op in 0..=0xFFFFu16 {
            let n = t[op as usize] as usize;
            assert!(n < PATTERNS.1);
            if n > 0 {
                let p = PATTERNS.0[n];
                assert_eq!(op & !p.varies, p.fixed, "{op:04X}");
                assert_eq!(decode(op), p.kind, "{op:04X}");
                assert_eq!(op & p.varies | p.fixed, op);
            }
        }
    }
}
