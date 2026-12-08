//! 68030 disassembler (Motorola syntax), for traces and debugging.

use crate::decode::{decode, Op};

struct Rd<'a> {
    read: &'a dyn Fn(u32) -> u16,
    pc: u32,
}

impl Rd<'_> {
    fn w(&mut self) -> u16 {
        let v = (self.read)(self.pc);
        self.pc = self.pc.wrapping_add(2);
        v
    }
    fn l(&mut self) -> u32 {
        let h = self.w() as u32;
        h << 16 | self.w() as u32
    }
}

fn sz(op: u16) -> (&'static str, u8) {
    match (op >> 6) & 3 {
        0 => (".b", 1),
        1 => (".w", 2),
        _ => (".l", 4),
    }
}

fn imm(r: &mut Rd, size: u8) -> String {
    match size {
        1 => format!("#${:02X}", r.w() & 0xFF),
        2 => format!("#${:04X}", r.w()),
        _ => format!("#${:08X}", r.l()),
    }
}

fn index(r: &mut Rd, base: &str, base_addr: Option<u32>) -> String {
    let ext = r.w();
    let reg = (ext >> 12) & 15;
    let rn = if reg < 8 { format!("d{}", reg) } else { format!("a{}", reg - 8) };
    let ws = if ext & 0x800 != 0 { ".l" } else { ".w" };
    let scale = 1 << ((ext >> 9) & 3);
    let x = if scale > 1 { format!("{rn}{ws}*{scale}") } else { format!("{rn}{ws}") };
    if ext & 0x100 == 0 {
        let d = ext as u8 as i8;
        return match base_addr {
            Some(b) => format!("${:08X}(pc,{x})", b.wrapping_add(d as i32 as u32)),
            None => format!("{d}({base},{x})"),
        };
    }
    let bs = ext & 0x80 != 0;
    let is = ext & 0x40 != 0;
    let bd: i64 = match (ext >> 4) & 3 {
        2 => r.w() as i16 as i64,
        3 => r.l() as i32 as i64,
        _ => 0,
    };
    let iis = ext & 7;
    let od: i64 = match iis & 3 {
        2 => r.w() as i16 as i64,
        3 => r.l() as i32 as i64,
        _ => 0,
    };
    let b = if bs { "z".to_string() + base } else { base.to_string() };
    let xi = if is { String::new() } else { format!(",{x}") };
    match iis {
        0 => format!("({bd},{b}{xi})"),
        1..=3 => format!("([{bd},{b}{xi}],{od})"),
        _ => format!("([{bd},{b}]{xi},{od})"),
    }
}

fn ea(r: &mut Rd, field: u16, size: u8) -> String {
    let mode = (field >> 3) & 7;
    let reg = field & 7;
    match mode {
        0 => format!("d{reg}"),
        1 => format!("a{reg}"),
        2 => format!("(a{reg})"),
        3 => format!("(a{reg})+"),
        4 => format!("-(a{reg})"),
        5 => format!("{}(a{reg})", r.w() as i16),
        6 => index(r, &format!("a{reg}"), None),
        _ => match reg {
            0 => format!("${:04X}.w", r.w()),
            1 => format!("${:08X}", r.l()),
            2 => {
                let base = r.pc;
                let d = r.w() as i16 as i32;
                format!("${:08X}(pc)", base.wrapping_add(d as u32))
            }
            3 => {
                let base = r.pc;
                index(r, "pc", Some(base))
            }
            4 => imm(r, size),
            _ => "?".into(),
        },
    }
}

const CC: [&str; 16] = ["t", "f", "hi", "ls", "cc", "cs", "ne", "eq", "vc", "vs", "pl", "mi", "ge", "lt", "gt", "le"];

fn reglist(mask: u16, predec: bool) -> String {
    let m = if predec { mask.reverse_bits() } else { mask };
    let names: Vec<String> = (0..16)
        .filter(|i| m & (1 << i) != 0)
        .map(|i| if i < 8 { format!("d{i}") } else { format!("a{}", i - 8) })
        .collect();
    names.join("/")
}

/// Disassemble one instruction at `pc`. Returns the text and the instruction length in bytes.
pub fn disassemble(read: &dyn Fn(u32) -> u16, pc: u32) -> (String, u32) {
    let mut r = Rd { read, pc };
    let op = r.w();
    let kind = decode(op);
    let dn = (op >> 9) & 7;
    let low = op & 0x3F;
    let text = match kind {
        Op::Illegal => {
            if op == 0x4AFC { "illegal".into() } else { format!("dc.w ${op:04X}") }
        }
        Op::LineA => format!("linea ${op:04X}"),
        Op::LineF => format!("linef ${op:04X}"),
        Op::OriCcr => format!("ori.b {},ccr", imm(&mut r, 1)),
        Op::AndiCcr => format!("andi.b {},ccr", imm(&mut r, 1)),
        Op::EoriCcr => format!("eori.b {},ccr", imm(&mut r, 1)),
        Op::OriSr => format!("ori.w {},sr", imm(&mut r, 2)),
        Op::AndiSr => format!("andi.w {},sr", imm(&mut r, 2)),
        Op::EoriSr => format!("eori.w {},sr", imm(&mut r, 2)),
        Op::Movep => {
            let d = r.w() as i16;
            let a = op & 7;
            match (op >> 6) & 7 {
                4 => format!("movep.w {d}(a{a}),d{dn}"),
                5 => format!("movep.l {d}(a{a}),d{dn}"),
                6 => format!("movep.w d{dn},{d}(a{a})"),
                _ => format!("movep.l d{dn},{d}(a{a})"),
            }
        }
        Op::BitDyn | Op::BitImm => {
            let name = ["btst", "bchg", "bclr", "bset"][((op >> 6) & 3) as usize];
            let src = if kind == Op::BitImm { format!("#{}", r.w() & 0xFF) } else { format!("d{dn}") };
            format!("{name} {src},{}", ea(&mut r, low, 1))
        }
        Op::Ori | Op::Andi | Op::Subi | Op::Addi | Op::Eori | Op::Cmpi => {
            let name = match kind {
                Op::Ori => "ori",
                Op::Andi => "andi",
                Op::Subi => "subi",
                Op::Addi => "addi",
                Op::Eori => "eori",
                _ => "cmpi",
            };
            let (s, n) = sz(op);
            let i = imm(&mut r, n);
            format!("{name}{s} {i},{}", ea(&mut r, low, n))
        }
        Op::Cmp2Chk2 => {
            let ext = r.w();
            let s = [".b", ".w", ".l"][((op >> 9) & 3).min(2) as usize];
            let reg = (ext >> 12) & 15;
            let rn = if reg < 8 { format!("d{reg}") } else { format!("a{}", reg - 8) };
            let name = if ext & 0x800 != 0 { "chk2" } else { "cmp2" };
            format!("{name}{s} {},{rn}", ea(&mut r, low, 4))
        }
        Op::Cas => {
            let ext = r.w();
            let s = [".?", ".b", ".w", ".l"][((op >> 9) & 3) as usize];
            format!("cas{s} d{},d{},{}", ext & 7, (ext >> 6) & 7, ea(&mut r, low, 4))
        }
        Op::Cas2 => {
            let e1 = r.w();
            let e2 = r.w();
            let rn = |e: u16| {
                let x = (e >> 12) & 15;
                if x < 8 { format!("d{x}") } else { format!("a{}", x - 8) }
            };
            format!(
                "cas2{} d{}:d{},d{}:d{},({}):({})",
                if op == 0x0CFC { ".w" } else { ".l" },
                e1 & 7,
                e2 & 7,
                (e1 >> 6) & 7,
                (e2 >> 6) & 7,
                rn(e1),
                rn(e2)
            )
        }
        Op::Moves => {
            let ext = r.w();
            let (s, n) = sz(op);
            let reg = (ext >> 12) & 15;
            let rn = if reg < 8 { format!("d{reg}") } else { format!("a{}", reg - 8) };
            let e = ea(&mut r, low, n);
            if ext & 0x800 != 0 { format!("moves{s} {rn},{e}") } else { format!("moves{s} {e},{rn}") }
        }
        Op::Move | Op::Movea => {
            let (s, n) = match op >> 12 {
                1 => (".b", 1),
                3 => (".w", 2),
                _ => (".l", 4),
            };
            let src = ea(&mut r, low, n);
            let dst = ea(&mut r, ((op >> 6) & 7) << 3 | dn, n);
            format!("{}{s} {src},{dst}", if kind == Op::Movea { "movea" } else { "move" })
        }
        Op::Reset => "reset".into(),
        Op::Nop => "nop".into(),
        Op::Stop => format!("stop #${:04X}", r.w()),
        Op::Rte => "rte".into(),
        Op::Rtd => format!("rtd #{}", r.w() as i16),
        Op::Rts => "rts".into(),
        Op::Trapv => "trapv".into(),
        Op::Rtr => "rtr".into(),
        Op::Movec => {
            let ext = r.w();
            let reg = (ext >> 12) & 15;
            let rn = if reg < 8 { format!("d{reg}") } else { format!("a{}", reg - 8) };
            let c = match ext & 0xFFF {
                0x000 => "sfc",
                0x001 => "dfc",
                0x002 => "cacr",
                0x800 => "usp",
                0x801 => "vbr",
                0x802 => "caar",
                0x803 => "msp",
                0x804 => "isp",
                _ => "?",
            };
            if op == 0x4E7A { format!("movec {c},{rn}") } else { format!("movec {rn},{c}") }
        }
        Op::Trap => format!("trap #{}", op & 15),
        Op::LinkW => format!("link.w a{},#{}", op & 7, r.w() as i16),
        Op::LinkL => format!("link.l a{},#{}", op & 7, r.l() as i32),
        Op::Unlk => format!("unlk a{}", op & 7),
        Op::MoveToUsp => format!("move.l a{},usp", op & 7),
        Op::MoveFromUsp => format!("move.l usp,a{}", op & 7),
        Op::Jsr => format!("jsr {}", ea(&mut r, low, 4)),
        Op::Jmp => format!("jmp {}", ea(&mut r, low, 4)),
        Op::Swap => format!("swap d{}", op & 7),
        Op::Bkpt => format!("bkpt #{}", op & 7),
        Op::Pea => format!("pea {}", ea(&mut r, low, 4)),
        Op::ExtW => format!("ext.w d{}", op & 7),
        Op::ExtL => format!("ext.l d{}", op & 7),
        Op::ExtbL => format!("extb.l d{}", op & 7),
        Op::MovemToMem | Op::MovemFromMem => {
            let mask = r.w();
            let s = if op & 0x40 != 0 { ".l" } else { ".w" };
            let e = ea(&mut r, low, 4);
            if kind == Op::MovemToMem {
                format!("movem{s} {},{e}", reglist(mask, (op >> 3) & 7 == 4))
            } else {
                format!("movem{s} {e},{}", reglist(mask, false))
            }
        }
        Op::Nbcd => format!("nbcd {}", ea(&mut r, low, 1)),
        Op::MulL | Op::DivL => {
            let ext = r.w();
            let signed = if ext & 0x800 != 0 { "s" } else { "u" };
            let e = ea(&mut r, low, 4);
            let (dl, dh) = ((ext >> 12) & 7, ext & 7);
            if kind == Op::MulL {
                if ext & 0x400 != 0 { format!("mul{signed}.l {e},d{dh}:d{dl}") } else { format!("mul{signed}.l {e},d{dl}") }
            } else if ext & 0x400 != 0 {
                format!("div{signed}.l {e},d{dh}:d{dl}")
            } else if dh != dl {
                format!("div{signed}l.l {e},d{dh}:d{dl}")
            } else {
                format!("div{signed}.l {e},d{dl}")
            }
        }
        Op::MoveFromSr => format!("move.w sr,{}", ea(&mut r, low, 2)),
        Op::MoveFromCcr => format!("move.w ccr,{}", ea(&mut r, low, 2)),
        Op::MoveToCcr => format!("move.w {},ccr", ea(&mut r, low, 2)),
        Op::MoveToSr => format!("move.w {},sr", ea(&mut r, low, 2)),
        Op::Negx | Op::Clr | Op::Neg | Op::Not | Op::Tst => {
            let name = match kind {
                Op::Negx => "negx",
                Op::Clr => "clr",
                Op::Neg => "neg",
                Op::Not => "not",
                _ => "tst",
            };
            let (s, n) = sz(op);
            format!("{name}{s} {}", ea(&mut r, low, n))
        }
        Op::Tas => format!("tas {}", ea(&mut r, low, 1)),
        Op::Lea => format!("lea {},a{dn}", ea(&mut r, low, 4)),
        Op::Chk => {
            let (s, n) = if op & 0x80 != 0 { (".w", 2) } else { (".l", 4) };
            format!("chk{s} {},d{dn}", ea(&mut r, low, n))
        }
        Op::Addq | Op::Subq => {
            let (s, _) = sz(op);
            let d = if dn == 0 { 8 } else { dn };
            format!("{}{s} #{d},{}", if kind == Op::Addq { "addq" } else { "subq" }, ea(&mut r, low, 4))
        }
        Op::Scc => format!("s{} {}", CC[((op >> 8) & 15) as usize], ea(&mut r, low, 1)),
        Op::Dbcc => {
            let base = r.pc;
            let d = r.w() as i16 as i32;
            format!("db{} d{},${:08X}", CC[((op >> 8) & 15) as usize], op & 7, base.wrapping_add(d as u32))
        }
        Op::Trapcc => {
            let c = CC[((op >> 8) & 15) as usize];
            match op & 7 {
                2 => format!("trap{c}.w #${:04X}", r.w()),
                3 => format!("trap{c}.l #${:08X}", r.l()),
                _ => format!("trap{c}"),
            }
        }
        Op::Bcc => {
            let base = r.pc;
            let (d, s) = match op & 0xFF {
                0 => (r.w() as i16 as i32, ".w"),
                0xFF => (r.l() as i32, ".l"),
                x => (x as u8 as i8 as i32, ".s"),
            };
            let name = match (op >> 8) & 15 {
                0 => "bra".to_string(),
                1 => "bsr".to_string(),
                c => format!("b{}", CC[c as usize]),
            };
            format!("{name}{s} ${:08X}", base.wrapping_add(d as u32))
        }
        Op::Moveq => format!("moveq #{},d{dn}", op as u8 as i8),
        Op::DivuW | Op::DivsW | Op::MuluW | Op::MulsW => {
            let name = match kind {
                Op::DivuW => "divu.w",
                Op::DivsW => "divs.w",
                Op::MuluW => "mulu.w",
                _ => "muls.w",
            };
            format!("{name} {},d{dn}", ea(&mut r, low, 2))
        }
        Op::Sbcd | Op::Abcd | Op::Addx | Op::Subx => {
            let name = match kind {
                Op::Sbcd => "sbcd".to_string(),
                Op::Abcd => "abcd".to_string(),
                Op::Addx => format!("addx{}", sz(op).0),
                _ => format!("subx{}", sz(op).0),
            };
            if op & 8 != 0 { format!("{name} -(a{}),-(a{dn})", op & 7) } else { format!("{name} d{},d{dn}", op & 7) }
        }
        Op::Pack | Op::Unpk => {
            let name = if kind == Op::Pack { "pack" } else { "unpk" };
            let adj = r.w();
            if op & 8 != 0 {
                format!("{name} -(a{}),-(a{dn}),#${adj:04X}", op & 7)
            } else {
                format!("{name} d{},d{dn},#${adj:04X}", op & 7)
            }
        }
        Op::Or | Op::And | Op::Sub | Op::Add | Op::Eor | Op::Cmp => {
            let name = match kind {
                Op::Or => "or",
                Op::And => "and",
                Op::Sub => "sub",
                Op::Add => "add",
                Op::Eor => "eor",
                _ => "cmp",
            };
            let (s, n) = sz(op);
            let e = ea(&mut r, low, n);
            if op & 0x100 != 0 && kind != Op::Cmp { format!("{name}{s} d{dn},{e}") } else { format!("{name}{s} {e},d{dn}") }
        }
        Op::Suba | Op::Adda | Op::Cmpa => {
            let (s, n) = if op & 0x100 != 0 { (".l", 4) } else { (".w", 2) };
            let name = match kind {
                Op::Suba => "suba",
                Op::Adda => "adda",
                _ => "cmpa",
            };
            format!("{name}{s} {},a{dn}", ea(&mut r, low, n))
        }
        Op::Cmpm => format!("cmpm{} (a{})+,(a{dn})+", sz(op).0, op & 7),
        Op::Exg => match op & 0x1F8 {
            0x140 => format!("exg d{dn},d{}", op & 7),
            0x148 => format!("exg a{dn},a{}", op & 7),
            _ => format!("exg d{dn},a{}", op & 7),
        },
        Op::ShiftMem | Op::ShiftReg => {
            let t = if kind == Op::ShiftMem { (op >> 9) & 3 } else { (op >> 3) & 3 };
            let name = ["as", "ls", "rox", "ro"][t as usize];
            let dir = if op & 0x100 != 0 { "l" } else { "r" };
            if kind == Op::ShiftMem {
                format!("{name}{dir}.w {}", ea(&mut r, low, 2))
            } else {
                let (s, _) = sz(op);
                let cnt = if op & 0x20 != 0 { format!("d{dn}") } else { format!("#{}", if dn == 0 { 8 } else { dn }) };
                format!("{name}{dir}{s} {cnt},d{}", op & 7)
            }
        }
        Op::Bitfield => {
            let ext = r.w();
            let name = ["bftst", "bfextu", "bfchg", "bfexts", "bfclr", "bfffo", "bfset", "bfins"][((op >> 8) & 7) as usize];
            let off = if ext & 0x800 != 0 { format!("d{}", (ext >> 6) & 7) } else { format!("{}", (ext >> 6) & 31) };
            let w = if ext & 0x20 != 0 { format!("d{}", ext & 7) } else { format!("{}", if ext & 31 == 0 { 32 } else { ext & 31 }) };
            let e = ea(&mut r, low, 4);
            let reg = (ext >> 12) & 7;
            match (op >> 8) & 7 {
                1 | 3 | 5 => format!("{name} {e}{{{off}:{w}}},d{reg}"),
                7 => format!("{name} d{reg},{e}{{{off}:{w}}}"),
                _ => format!("{name} {e}{{{off}:{w}}}"),
            }
        }
        Op::Mmu => {
            let ext = r.w();
            match ext >> 13 {
                1 => "pflush/pload".into(),
                4 => format!("ptest {}", ea(&mut r, low, 4)),
                _ => {
                    let reg = match ((ext >> 13), (ext >> 10) & 7) {
                        (0, 2) => "tt0",
                        (0, 3) => "tt1",
                        (2, 0) => "tc",
                        (2, 2) => "srp",
                        (2, 3) => "crp",
                        (3, 0) => "mmusr",
                        _ => "?",
                    };
                    let e = ea(&mut r, low, 4);
                    if ext & 0x200 != 0 { format!("pmove {reg},{e}") } else { format!("pmove {e},{reg}") }
                }
            }
        }
    };
    (text, r.pc.wrapping_sub(pc))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dis(words: &[u16]) -> String {
        let w = words.to_vec();
        let read = move |a: u32| w.get(((a - 0x1000) / 2) as usize).copied().unwrap_or(0);
        disassemble(&read, 0x1000).0
    }

    #[test]
    fn samples() {
        assert_eq!(dis(&[0x4E75]), "rts");
        assert_eq!(dis(&[0x2C78, 0x0004]), "movea.l $0004.w,a6");
        assert_eq!(dis(&[0x4EAE, 0xFF3A]), "jsr -198(a6)");
        assert_eq!(dis(&[0x48E7, 0xE080]), "movem.l d0/d1/d2/a0,-(a7)");
        assert_eq!(dis(&[0x6100, 0x0010]), "bsr.w $00001012");
        assert_eq!(dis(&[0x51C8, 0xFFFC]), "dbf d0,$00000FFE");
        assert_eq!(dis(&[0x33FC, 0x4000, 0x00DF, 0xF09A]), "move.w #$4000,$00DFF09A");
        assert_eq!(dis(&[0xE9C0, 0x1108]), "bfextu d0{4:8},d1");
        assert_eq!(dis(&[0x4E7B, 0x0801]), "movec d0,vbr");
    }
}
