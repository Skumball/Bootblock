//! Instruction-level tests against a flat 16 MB bus. Programs are hand-assembled.

use m68030::{Bus, Cpu};

struct Flat {
    mem: Vec<u8>,
}

impl Flat {
    fn new() -> Self {
        Flat { mem: vec![0; 16 << 20] }
    }
    fn a(addr: u32) -> usize {
        (addr & 0xFF_FFFF) as usize
    }
    fn poke16(&mut self, addr: u32, v: u16) {
        let a = Self::a(addr);
        self.mem[a..a + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn poke32(&mut self, addr: u32, v: u32) {
        let a = Self::a(addr);
        self.mem[a..a + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn peek16(&self, addr: u32) -> u16 {
        let a = Self::a(addr);
        u16::from_be_bytes([self.mem[a], self.mem[a + 1]])
    }
    fn peek32(&self, addr: u32) -> u32 {
        let a = Self::a(addr);
        u32::from_be_bytes([self.mem[a], self.mem[a + 1], self.mem[a + 2], self.mem[a + 3]])
    }
}

impl Bus for Flat {
    fn read8(&mut self, addr: u32, c: &mut u64) -> u8 {
        *c += 1;
        self.mem[Self::a(addr)]
    }
    fn read16(&mut self, addr: u32, c: &mut u64) -> u16 {
        *c += 1;
        self.peek16(addr)
    }
    fn read32(&mut self, addr: u32, c: &mut u64) -> u32 {
        *c += 1;
        self.peek32(addr)
    }
    fn write8(&mut self, addr: u32, v: u8, c: &mut u64) {
        *c += 1;
        self.mem[Self::a(addr)] = v;
    }
    fn write16(&mut self, addr: u32, v: u16, c: &mut u64) {
        *c += 1;
        self.poke16(addr, v);
    }
    fn write32(&mut self, addr: u32, v: u32, c: &mut u64) {
        *c += 1;
        self.poke32(addr, v);
    }
}

const CODE: u32 = 0x1000;
const STACK: u32 = 0x10000;

/// Load `prog` at $1000, reset, apply `setup`, run until the PC leaves the program.
fn run(prog: &[u16], setup: impl FnOnce(&mut Cpu, &mut Flat)) -> (Cpu, Flat) {
    let mut bus = Flat::new();
    bus.poke32(0, STACK);
    bus.poke32(4, CODE);
    for (i, w) in prog.iter().enumerate() {
        bus.poke16(CODE + 2 * i as u32, *w);
    }
    let mut cpu = Cpu::new();
    cpu.reset(&mut bus);
    setup(&mut cpu, &mut bus);
    let end = CODE + 2 * prog.len() as u32;
    for _ in 0..10_000 {
        // $5000-$6FFF holds exception handlers used by the tests: stop on arrival.
        if cpu.pc == end || cpu.stopped || cpu.halted || (0x5000..0x7000).contains(&cpu.pc) {
            break;
        }
        cpu.step(&mut bus);
    }
    (cpu, bus)
}

fn flags(c: &Cpu) -> &'static str {
    // XNZVC as a compact string for assertions.
    let s = format!(
        "{}{}{}{}{}",
        if c.x { 'X' } else { '-' },
        if c.n { 'N' } else { '-' },
        if c.z { 'Z' } else { '-' },
        if c.v { 'V' } else { '-' },
        if c.c { 'C' } else { '-' }
    );
    Box::leak(s.into_boxed_str())
}

#[test]
fn add_sub_flags() {
    // moveq #127,d0 ; moveq #1,d1 ; add.b d1,d0
    let (c, _) = run(&[0x707F, 0x7201, 0xD001], |_, _| {});
    assert_eq!(c.d[0], 0x80);
    assert_eq!(flags(&c), "-N-V-");

    // moveq #-1,d2 ; addq.l #1,d2
    let (c, _) = run(&[0x74FF, 0x5282], |_, _| {});
    assert_eq!(c.d[2], 0);
    assert_eq!(flags(&c), "X-Z-C");

    // moveq #0,d0 ; subq.b #1,d0
    let (c, _) = run(&[0x7000, 0x5300], |_, _| {});
    assert_eq!(c.d[0], 0xFF);
    assert_eq!(flags(&c), "XN--C");

    // cmpi.w #1,d3 with d3 = $8000: signed overflow
    let (c, _) = run(&[0x0C43, 0x0001], |c, _| c.d[3] = 0x8000);
    assert_eq!(flags(&c), "---V-");
}

#[test]
fn addx_multiprecision_and_sticky_z() {
    // add.l d3,d1 ; addx.l d2,d0  (d0:d1 += d2:d3)
    let (c, _) = run(&[0xD283, 0xD182], |c, _| {
        c.d[0] = 1;
        c.d[1] = 0xFFFF_FFFF;
        c.d[2] = 0;
        c.d[3] = 1;
    });
    assert_eq!((c.d[0], c.d[1]), (2, 0));

    // move #4,ccr ; addx.l d5,d4 with zeros: Z stays set
    let (c, _) = run(&[0x44FC, 0x0004, 0xD985], |_, _| {});
    assert!(c.z);
}

#[test]
fn shifts() {
    // asl.b #1,d0 : $40 -> $80 sets V
    let (c, _) = run(&[0xE300], |c, _| c.d[0] = 0x40);
    assert_eq!(c.d[0], 0x80);
    assert_eq!(flags(&c), "-N-V-");

    // lsr.w #1,d1 : 3 -> 1, C=X=1 ; roxl.l #1,d2 : $80000000 with X=1 -> 1, X=C=1
    let (c, _) = run(&[0xE249, 0xE392], |c, _| {
        c.d[1] = 3;
        c.d[2] = 0x8000_0000;
    });
    assert_eq!(c.d[1], 1);
    assert_eq!(c.d[2], 1);
    assert!(c.x && c.c);

    // ror.w d3,d4 with count 0: C cleared, X untouched
    let (c, _) = run(&[0x44FC, 0x0011, 0xE67C], |c, _| {
        c.d[3] = 0;
        c.d[4] = 0x1234;
    });
    assert_eq!(c.d[4], 0x1234);
    assert!(c.x && !c.c);

    // lsl.l d5,d6 with d5 = 65: count is taken modulo 64
    let (c, _) = run(&[0xEBAE], |c, _| {
        c.d[5] = 65;
        c.d[6] = 1;
    });
    assert_eq!(c.d[6], 2);

    // asr.l #8,d0 on a negative value
    let (c, _) = run(&[0xE080], |c, _| c.d[0] = 0x8000_0000);
    assert_eq!(c.d[0], 0xFF80_0000);
}

#[test]
fn mul_div_word() {
    // mulu.w d1,d0 ; muls.w d1,d2
    let (c, _) = run(&[0xC0C1, 0xC5C1], |c, _| {
        c.d[0] = 0xFFFF;
        c.d[1] = 0xFFFF;
        c.d[2] = 0xFFFF;
    });
    assert_eq!(c.d[0], 0xFFFE_0001);
    assert_eq!(c.d[2], 1);

    // divu.w d4,d3 ; divs.w d4,d5 ; divu.w d4,d6 (overflow)
    let (c, _) = run(&[0x86C4, 0x8BC4, 0x8CC4], |c, _| {
        c.d[3] = 100_001;
        c.d[4] = 10;
        c.d[5] = (-7i32) as u32;
        c.d[6] = 0x0010_0000;
    });
    assert_eq!(c.d[3], 1 << 16 | 10_000);
    assert_eq!(c.d[5], 0xFFF9_0000); // -7 / 10 = 0 remainder -7
    assert!(c.v); // from the overflowing divu
    assert_eq!(c.d[6], 0x0010_0000);
}

#[test]
fn divs_word_signs() {
    // divs.w d4,d5 : -7 / 2 = -3 remainder -1
    let (c, _) = run(&[0x8BC4], |c, _| {
        c.d[4] = 2;
        c.d[5] = (-7i32) as u32;
    });
    assert_eq!(c.d[5], 0xFFFF_FFFD);
    assert!(c.n && !c.v);
}

#[test]
fn mul_div_long() {
    // mulu.l d1,d2:d3
    let (c, _) = run(&[0x4C01, 0x3402], |c, _| {
        c.d[1] = 0xFFFF_FFFF;
        c.d[3] = 0xFFFF_FFFF;
    });
    assert_eq!((c.d[2], c.d[3]), (0xFFFF_FFFE, 1));

    // muls.l d1,d4 overflowing 32 bits
    let (c, _) = run(&[0x4C01, 0x4800], |c, _| {
        c.d[1] = 0x10000;
        c.d[4] = 0x10000;
    });
    assert_eq!(c.d[4], 0);
    assert!(c.v);

    // divs.l d1,d5:d6 : -7 / 2 (64-bit dividend)
    let (c, _) = run(&[0x4C41, 0x6C05], |c, _| {
        c.d[1] = 2;
        c.d[5] = 0xFFFF_FFFF;
        c.d[6] = (-7i32) as u32;
    });
    assert_eq!(c.d[6] as i32, -3);
    assert_eq!(c.d[5] as i32, -1);

    // divul.l d1,d7:d0 : 100 / 7 -> q 14 r 2
    let (c, _) = run(&[0x4C41, 0x0007], |c, _| {
        c.d[0] = 100;
        c.d[1] = 7;
    });
    assert_eq!((c.d[0], c.d[7]), (14, 2));
}

#[test]
fn bcd() {
    // abcd d1,d0 ; sbcd d1,d2 ; nbcd d3
    let (c, _) = run(&[0xC101, 0x8501, 0x4803], |c, _| {
        c.d[0] = 0x45;
        c.d[1] = 0x38;
        c.d[2] = 0x45;
        c.d[3] = 0x45;
    });
    assert_eq!(c.d[0], 0x83);
    assert_eq!(c.d[2], 0x07);
    assert_eq!(c.d[3], 0x55);
    assert!(c.x && c.c);

    // abcd with carry out: $99 + $01 = $00, C set
    let (c, _) = run(&[0xC101], |c, _| {
        c.d[0] = 0x99;
        c.d[1] = 0x01;
    });
    assert_eq!(c.d[0], 0);
    assert!(c.c);
}

#[test]
fn pack_unpk() {
    // pack d0,d1,#0 : $0304 -> $34 ; unpk d1,d2,#$3030 : $34 -> $3334
    let (c, _) = run(&[0x8340, 0x0000, 0x8581, 0x3030], |c, _| c.d[0] = 0x0304);
    assert_eq!(c.d[1] & 0xFF, 0x34);
    assert_eq!(c.d[2] & 0xFFFF, 0x3334);
}

#[test]
fn bitfields() {
    // bfextu d0{4:8},d1 ; bfexts d3{0:4},d2 ; bfffo d4{0:0},d5
    let (c, _) = run(&[0xE9C0, 0x1108, 0xEBC3, 0x2004, 0xEDC4, 0x5000], |c, _| {
        c.d[0] = 0x1234_5678;
        c.d[3] = 0xF000_0000;
        c.d[4] = 0x0001_0000;
    });
    assert_eq!(c.d[1], 0x23);
    assert_eq!(c.d[2], 0xFFFF_FFFF);
    assert_eq!(c.d[5], 15);

    // bfins d6,(a0){12:8} across a byte boundary
    let (_, b) = run(&[0xEFD0, 0x6308], |c, _| {
        c.a[0] = 0x2000;
        c.d[6] = 0xAB;
    });
    assert_eq!(&b.mem[0x2000..0x2003], &[0x00, 0x0A, 0xB0]);

    // bfset (a0){d7:4} with a negative offset reaches the previous byte
    let (_, b) = run(&[0xEED0, 0x09C4], |c, _| {
        c.a[0] = 0x2000;
        c.d[7] = (-4i32) as u32;
    });
    assert_eq!(b.mem[0x1FFF], 0x0F);

    // bfchg d0{28:8} wraps around inside a data register
    let (c, _) = run(&[0xEAC0, 0x0708], |c, _| c.d[0] = 0);
    assert_eq!(c.d[0], 0xF000_000F);
}

#[test]
fn cas_and_cas2() {
    // cas.l d0,d1,(a0) twice: first succeeds, second fails and loads d0
    let (c, b) = run(&[0x0ED0, 0x0040, 0x0ED0, 0x0040], |c, b| {
        c.a[0] = 0x2000;
        b.poke32(0x2000, 5);
        c.d[0] = 5;
        c.d[1] = 9;
    });
    assert_eq!(b.peek32(0x2000), 9);
    assert_eq!(c.d[0], 9);
    assert!(!c.z);

    // cas2.l d0:d1,d2:d3,(a0):(a1)
    let (_, b) = run(&[0x0EFC, 0x8080, 0x90C1], |c, b| {
        c.a[0] = 0x2000;
        c.a[1] = 0x2010;
        b.poke32(0x2000, 1);
        b.poke32(0x2010, 2);
        c.d[0] = 1;
        c.d[1] = 2;
        c.d[2] = 11;
        c.d[3] = 22;
    });
    assert_eq!((b.peek32(0x2000), b.peek32(0x2010)), (11, 22));
}

#[test]
fn cmp2_chk2() {
    let bounds = |lo: u8, hi: u8, d0: u32| {
        run(&[0x00D0, 0x0000], move |c, b| {
            c.a[0] = 0x2000;
            b.mem[0x2000] = lo;
            b.mem[0x2001] = hi;
            c.d[0] = d0;
        })
        .0
    };
    let c = bounds(10, 20, 15);
    assert!(!c.c && !c.z);
    let c = bounds(10, 20, 20);
    assert!(!c.c && c.z);
    let c = bounds(10, 20, 25);
    assert!(c.c);
    // Signed pair -5..5
    let c = bounds(0xFB, 5, 0xFE);
    assert!(!c.c);
    let c = bounds(0xFB, 5, 6);
    assert!(c.c);

    // chk2.b (a0),d0 out of range -> vector 6 (format 2)
    let (c, b) = run(&[0x00D0, 0x0800], |c, b| {
        c.a[0] = 0x2000;
        b.mem[0x2000] = 10;
        b.mem[0x2001] = 20;
        c.d[0] = 30;
        b.poke32(6 * 4, 0x5000);
    });
    assert_eq!(c.pc, 0x5000);
    assert_eq!(b.peek16(c.a[7] + 6), 0x2018);
}

#[test]
fn movem() {
    // movem.l d0-d2/a0,-(a7) ; movem.l (a7)+,d3-d5/a1
    let (c, _) = run(&[0x48E7, 0xE080, 0x4CDF, 0x0238], |c, _| {
        c.d[0] = 1;
        c.d[1] = 2;
        c.d[2] = 3;
        c.a[0] = 4;
    });
    assert_eq!((c.d[3], c.d[4], c.d[5], c.a[1]), (1, 2, 3, 4));
    assert_eq!(c.a[7], STACK);

    // movem.w (a2)+,d6 sign-extends into the full register
    let (c, _) = run(&[0x4C9A, 0x0040], |c, b| {
        c.a[2] = 0x2000;
        b.poke16(0x2000, 0x8000);
    });
    assert_eq!(c.d[6], 0xFFFF_8000);
    assert_eq!(c.a[2], 0x2002);
}

#[test]
fn addressing_modes() {
    // move.l ([4,a0,d1.l*4],8),d2  (memory indirect, pre-indexed)
    let (c, _) = run(&[0x2430, 0x1D22, 0x0004, 0x0008], |c, b| {
        c.a[0] = 0x2000;
        c.d[1] = 1;
        b.poke32(0x2008, 0x3000);
        b.poke32(0x3008, 0xCAFE_BABE);
    });
    assert_eq!(c.d[2], 0xCAFE_BABE);

    // move.l ([a0],d1.l*4,8),d2  (memory indirect, post-indexed, no base displacement)
    let (c, _) = run(&[0x2430, 0x1D16, 0x0008], |c, b| {
        c.a[0] = 0x2000;
        c.d[1] = 1;
        b.poke32(0x2000, 0x3000);
        b.poke32(0x300C, 0x1122_3344);
    });
    assert_eq!(c.d[2], 0x1122_3344);

    // move.w (2,a0,d1.w*2),d3  (brief format with scale)
    let (c, _) = run(&[0x3630, 0x1202], |c, b| {
        c.a[0] = 0x2000;
        c.d[1] = 1;
        b.poke16(0x2004, 0x1234);
    });
    assert_eq!(c.d[3] & 0xFFFF, 0x1234);

    // lea 6(pc),a3
    let (c, _) = run(&[0x47FA, 0x0006], |_, _| {});
    assert_eq!(c.a[3], CODE + 2 + 6);
}

#[test]
fn branches_and_loops() {
    // moveq #4,d0 ; moveq #0,d1 ; loop: addq.l #1,d1 ; dbf d0,loop
    let (c, _) = run(&[0x7004, 0x7200, 0x5281, 0x51C8, 0xFFFC], |_, _| {});
    assert_eq!(c.d[1], 5);
    assert_eq!(c.d[0] & 0xFFFF, 0xFFFF);

    // bsr.s sub ; bra.s end ; sub: moveq #7,d0 ; rts ; end:
    let (c, _) = run(&[0x6102, 0x6004, 0x7007, 0x4E75], |_, _| {});
    assert_eq!(c.d[0], 7);
    assert_eq!(c.a[7], STACK);

    // bra.l over one word
    let (c, _) = run(&[0x60FF, 0x0000, 0x0006, 0x7001, 0x7202], |_, _| {});
    assert_eq!((c.d[0], c.d[1]), (0, 2));
}

#[test]
fn movep_link_unlk() {
    // movep.l d0,0(a0) ; movep.w 0(a0),d1
    let (c, b) = run(&[0x01C8, 0x0000, 0x0308, 0x0000], |c, _| {
        c.a[0] = 0x2000;
        c.d[0] = 0x1122_3344;
    });
    assert_eq!([b.mem[0x2000], b.mem[0x2002], b.mem[0x2004], b.mem[0x2006]], [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(c.d[1] & 0xFFFF, 0x1122);

    // link a6,#-8 ; unlk a6
    let (c, _) = run(&[0x4E56, 0xFFF8, 0x4E5E], |c, _| c.a[6] = 0xABCD);
    assert_eq!(c.a[6], 0xABCD);
    assert_eq!(c.a[7], STACK);
}

#[test]
fn trap_and_rte() {
    // trap #3 ; handler at $4000: rte
    let mut bus = Flat::new();
    bus.poke32(0, STACK);
    bus.poke32(4, CODE);
    bus.poke32(35 * 4, 0x4000);
    bus.poke16(CODE, 0x4E43);
    bus.poke16(0x4000, 0x4E73);
    let mut cpu = Cpu::new();
    cpu.reset(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, 0x4000);
    assert_eq!(cpu.a[7], STACK - 8);
    assert_eq!(bus.peek16(STACK - 8), 0x2700);
    assert_eq!(bus.peek32(STACK - 6), CODE + 2);
    assert_eq!(bus.peek16(STACK - 2), 35 * 4);
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, CODE + 2);
    assert_eq!(cpu.a[7], STACK);
}

#[test]
fn divide_by_zero_format2() {
    let (c, b) = run(&[0x80C7], |_, b| b.poke32(5 * 4, 0x5000));
    assert_eq!(c.pc, 0x5000);
    let sp = c.a[7];
    assert_eq!(sp, STACK - 12);
    assert_eq!(b.peek32(sp + 2), CODE + 2); // next instruction
    assert_eq!(b.peek16(sp + 6), 0x2000 | 5 * 4);
    assert_eq!(b.peek32(sp + 8), CODE); // faulting instruction
}

#[test]
fn privilege_violation_and_user_stack() {
    // move #0,sr (enter user mode) ; move #$2700,sr (privileged -> vector 8)
    let (c, b) = run(&[0x46FC, 0x0000, 0x46FC, 0x2700], |c, b| {
        c.usp = 0x8000;
        b.poke32(8 * 4, 0x5000);
    });
    assert_eq!(c.pc, 0x5000);
    assert!(c.s);
    assert_eq!(c.usp, 0x8000);
    assert_eq!(b.peek32(c.a[7] + 2), CODE + 4); // faulting instruction address
    assert_eq!(b.peek16(c.a[7]) & 0x2000, 0); // stacked SR was user mode
}

#[test]
fn interrupts_autovector_and_stop() {
    // move #$2000,sr ; stop #$2000
    let mut bus = Flat::new();
    bus.poke32(0, STACK);
    bus.poke32(4, CODE);
    bus.poke32(27 * 4, 0x6000);
    for (i, w) in [0x46FCu16, 0x2000, 0x4E72, 0x2000].iter().enumerate() {
        bus.poke16(CODE + 2 * i as u32, *w);
    }
    let mut cpu = Cpu::new();
    cpu.reset(&mut bus);
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert!(cpu.stopped);
    cpu.set_ipl(3);
    cpu.step(&mut bus);
    assert!(!cpu.stopped);
    assert_eq!(cpu.pc, 0x6000);
    assert_eq!(cpu.int_mask, 3);
    assert_eq!(bus.peek16(cpu.a[7] + 6), 27 * 4);
    // A lower level is masked now.
    cpu.set_ipl(2);
    bus.poke16(0x6000, 0x4E71);
    cpu.step(&mut bus);
    assert_eq!(cpu.pc, 0x6002);
}

#[test]
fn movec_vbr_and_line_f() {
    // movec d0,vbr ; fmove (FPU opcode) -> line F through the new VBR
    let (c, _) = run(&[0x4E7B, 0x0801, 0xF200, 0x0000], |c, b| {
        c.d[0] = 0x8000;
        b.poke32(0x8000 + 11 * 4, 0x5000);
    });
    assert_eq!(c.vbr, 0x8000);
    assert_eq!(c.pc, 0x5000);
}

#[test]
fn pmove_registers() {
    // pmove (a0),tc ; pmove tc,(a1) ; pmove (a0),crp
    let (c, b) = run(&[0xF010, 0x4000, 0xF011, 0x4200, 0xF010, 0x4C00], |c, b| {
        c.a[0] = 0x2000;
        c.a[1] = 0x2100;
        b.poke32(0x2000, 0x80C0_0000);
        b.poke32(0x2004, 0x1234_5678);
    });
    assert_eq!(c.mmu.tc, 0x80C0_0000);
    assert_eq!(b.peek32(0x2100), 0x80C0_0000);
    assert_eq!(c.mmu.crp, 0x80C0_0000_1234_5678);
}

#[test]
fn instruction_cache_hides_self_modifying_code() {
    let prog = |cacr_on: u16| {
        vec![
            0x7000 | cacr_on,  // moveq #EI,d0
            0x4E7B, 0x0002,    // movec d0,cacr
            0x4EB8, 0x1180,    // jsr $1180.w
            0x2401,            // move.l d1,d2
            0x31FC, 0x7207, 0x1180, // move.w #$7207,$1180.w
            0x4EB8, 0x1180,    // jsr $1180.w
            0x2601,            // move.l d1,d3
            0x7009,            // moveq #EI|CI,d0
            0x4E7B, 0x0002,    // movec d0,cacr
            0x4EB8, 0x1180,    // jsr $1180.w
            0x2801,            // move.l d1,d4
        ]
    };
    // The subroutine sits on cache line 8, away from the caller's lines 0-2
    // (the cache is direct-mapped, so sharing a line would evict it).
    let setup = |_: &mut Cpu, b: &mut Flat| {
        b.poke16(0x1180, 0x7205); // moveq #5,d1
        b.poke16(0x1182, 0x4E75); // rts
    };
    let (c, _) = run(&prog(1), setup);
    assert_eq!((c.d[2], c.d[3], c.d[4]), (5, 5, 7));
    // With the cache off the modification is seen immediately.
    let (c, _) = run(&prog(0), setup);
    assert_eq!(c.d[3], 7);
}

#[test]
fn trace_exception() {
    // move #$A700,sr (T1) ; nop -> trace after the nop
    let (c, b) = run(&[0x46FC, 0xA700, 0x4E71], |_, b| b.poke32(9 * 4, 0x5000));
    assert_eq!(c.pc, 0x5000);
    assert_eq!(b.peek16(c.a[7] + 6), 0x2000 | 9 * 4);
}
