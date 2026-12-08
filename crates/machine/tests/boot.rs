//! Machine-level tests with a synthetic Kickstart: reset through the overlay, clearing
//! OVL via CIA-A, vertical-blank interrupts through Paula, Autoconfig, and memory layout.

use m68030::Bus;
use machine::rom::{fix_checksum, validate_kickstart, KICK_SIZE};
use machine::Machine;

struct Asm(Vec<u16>);
impl Asm {
    fn w(&mut self, words: &[u16]) -> &mut Self {
        self.0.extend_from_slice(words);
        self
    }
    fn l(&mut self, v: u32) -> &mut Self {
        self.0.push((v >> 16) as u16);
        self.0.push(v as u16);
        self
    }
    fn pos(&self) -> u32 {
        0xF8_0000 + 2 * self.0.len() as u32
    }
}

/// A tiny "Kickstart": switch off the overlay, write a marker into chip RAM, install a
/// level-3 handler that counts vertical blanks in D7, enable VERTB and wait.
fn synthetic_kick() -> Vec<u8> {
    let mut a = Asm(Vec::new());
    a.l(0x0008_0000); // initial SSP
    a.l(0x00F8_0010); // initial PC
    a.w(&[0, 0, 40, 68]); // version 40.68 at offset 12
    assert_eq!(a.pos(), 0xF8_0010);
    a.w(&[0x13FC, 0x0003]).l(0x00BF_E201); // move.b #3,$bfe201  (DDRA)
    a.w(&[0x13FC, 0x0002]).l(0x00BF_E001); // move.b #2,$bfe001  (OVL off)
    a.w(&[0x21FC]).l(0xDEAD_BEEF).w(&[0x0100]); // move.l #$deadbeef,$100.w
    let handler_fixup = a.0.len() + 1;
    a.w(&[0x21FC]).l(0).w(&[0x006C]); // move.l #handler,$6c.w
    a.w(&[0x33FC, 0xC020]).l(0x00DF_F09A); // move.w #$c020,$dff09a (INTENA)
    a.w(&[0x46FC, 0x2000]); // move #$2000,sr
    a.w(&[0x60FE]); // bra.s *
    let handler = a.pos();
    a.w(&[0x5287]); // addq.l #1,d7
    a.w(&[0x33FC, 0x0020]).l(0x00DF_F09C); // move.w #$0020,$dff09c (clear VERTB)
    a.w(&[0x4E73]); // rte
    a.0[handler_fixup] = (handler >> 16) as u16;
    a.0[handler_fixup + 1] = handler as u16;

    let mut rom = vec![0u8; KICK_SIZE];
    for (i, w) in a.0.iter().enumerate() {
        rom[2 * i..2 * i + 2].copy_from_slice(&w.to_be_bytes());
    }
    fix_checksum(&mut rom);
    rom
}

#[test]
fn boots_through_overlay_and_counts_vblanks() {
    let kick = synthetic_kick();
    validate_kickstart(&kick).expect("synthetic ROM must validate");
    let mut m = Machine::new(kick);
    assert_eq!(m.cpu.pc, 0x00F8_0010);
    assert_eq!(m.cpu.a[7], 0x0008_0000);

    for _ in 0..5 {
        m.run_frame();
    }
    assert!(!m.cpu.halted);
    // Overlay is off: address 0 now reads chip RAM, and the marker is there.
    assert_eq!(m.bus.peek32(0x100), 0xDEAD_BEEF);
    assert_eq!(m.bus.chip[0x100..0x104], [0xDE, 0xAD, 0xBE, 0xEF]);
    assert_ne!(m.bus.peek32(0), 0x0008_0000);
    // One interrupt per frame (the first frame may end before INTENA is set).
    assert!((4..=5).contains(&m.cpu.d[7]), "vblanks counted: {}", m.cpu.d[7]);
    // 5 frames at 313 lines x 227 colour clocks x 8.
    assert!(m.cpu.cycles >= 5 * 313 * 227 * 8);
}

#[test]
fn autoconfig_chain_and_memory_windows() {
    let mut m = Machine::new(synthetic_kick());
    let mut clk = 0u64;
    let bus = &mut m.bus;

    // The only board: 8 MB Zorro II RAM. er_Type high nibble 1110 (Zorro II + memlist).
    assert_eq!(bus.read8(0xE8_0000, &mut clk) >> 4, 0xE);
    assert_eq!(bus.read8(0xE8_0002, &mut clk) >> 4, 0x0); // size code 000 = 8 MB
    // Manufacturer (inverted nibbles) = 2011 = $07DB.
    let nib = |b: &mut machine::AmigaBus, off: u32, c: &mut u64| (b.read8(0xE8_0000 + off, c) >> 4) ^ 0xF;
    let manu = (nib(bus, 0x10, &mut clk) as u16) << 12
        | (nib(bus, 0x12, &mut clk) as u16) << 8
        | (nib(bus, 0x14, &mut clk) as u16) << 4
        | nib(bus, 0x16, &mut clk) as u16;
    assert_eq!(manu, 2011);
    bus.write8(0xE8_004A, 0x00, &mut clk);
    bus.write8(0xE8_0048, 0x20, &mut clk);
    bus.write32(0x20_0000, 0x1234_5678, &mut clk);
    bus.write32(0x9F_FFFC, 0xAABB_CCDD, &mut clk);
    assert_eq!(bus.read32(0x20_0000, &mut clk), 0x1234_5678);
    assert_eq!(bus.read32(0x9F_FFFC, &mut clk), 0xAABB_CCDD);
    assert_eq!(bus.read8(0xE8_0000, &mut clk), 0x00, "chain exhausted");

    // Nothing above 16 MB.
    for probe in [0x0100_0000u32, 0x0800_0000, 0x4800_0000, 0x6800_0000] {
        bus.write32(probe, 0x2468_ACE0, &mut clk);
        assert_eq!(bus.read32(probe, &mut clk), 0, "{probe:08X} must not be RAM");
    }

    // Misaligned long access straddling a 64 KB page in chip RAM (above the 512 KB
    // overlay, which is still active because no code has run).
    bus.write32(0x9_FFFE, 0x0102_0304, &mut clk);
    assert_eq!(bus.read32(0x9_FFFE, &mut clk), 0x0102_0304);
    // Inside the overlay, reads come from Kickstart while writes reach chip RAM.
    bus.write32(0x1_0000, 0x5555_AAAA, &mut clk);
    assert_eq!(bus.read32(0x1_0000, &mut clk), 0);
    assert_eq!(bus.chip[0x1_0000..0x1_0004], [0x55, 0x55, 0xAA, 0xAA]);
}

#[test]
fn chip_ram_access_waits_for_colour_clock() {
    let mut m = Machine::new(synthetic_kick());
    let bus = &mut m.bus;
    let mut clk = 3u64;
    bus.read16(0x1000, &mut clk);
    // Aligned up to 8, then two colour clocks.
    assert_eq!(clk, 8 + 16);
    // Fast RAM: 32-bit, no wait for the chip bus.
    bus.write8(0xE8_004A, 0x00, &mut clk);
    bus.write8(0xE8_0048, 0x20, &mut clk);
    let mut clk = 0u64;
    bus.read32(0x20_0000, &mut clk);
    assert_eq!(clk, 4);
}

/// Kickstart stand-in that runs CIA-A timer A continuously with latch 1000 and counts
/// level-2 interrupts in D6.
fn cia_timer_kick() -> Vec<u8> {
    let mut a = Asm(Vec::new());
    a.l(0x0008_0000).l(0x00F8_0010).w(&[0, 0, 40, 68]);
    a.w(&[0x13FC, 0x0003]).l(0x00BF_E201); // DDRA
    a.w(&[0x13FC, 0x0002]).l(0x00BF_E001); // OVL off
    let fix = a.0.len() + 1;
    a.w(&[0x21FC]).l(0).w(&[0x0068]); // move.l #handler,$68.w (level 2)
    a.w(&[0x13FC, 0x0081]).l(0x00BF_ED01); // ICR: enable TA
    a.w(&[0x13FC, 0x00E8]).l(0x00BF_E401); // TALO
    a.w(&[0x13FC, 0x0003]).l(0x00BF_E501); // TAHI -> latch 1000
    a.w(&[0x13FC, 0x0001]).l(0x00BF_EE01); // CRA: start, continuous
    a.w(&[0x33FC, 0xC008]).l(0x00DF_F09A); // INTENA: INTEN | PORTS
    a.w(&[0x46FC, 0x2000, 0x60FE]); // move #$2000,sr ; bra.s *
    let handler = a.pos();
    a.w(&[0x1039]).l(0x00BF_ED01); // move.b $bfed01,d0 (acknowledge ICR)
    a.w(&[0x33FC, 0x0008]).l(0x00DF_F09C); // clear PORTS
    a.w(&[0x5286, 0x4E73]); // addq.l #1,d6 ; rte
    a.0[fix] = (handler >> 16) as u16;
    a.0[fix + 1] = handler as u16;
    let mut rom = vec![0u8; KICK_SIZE];
    for (i, w) in a.0.iter().enumerate() {
        rom[2 * i..2 * i + 2].copy_from_slice(&w.to_be_bytes());
    }
    fix_checksum(&mut rom);
    rom
}

#[test]
fn cia_timer_interrupts_reach_level_2() {
    let mut m = Machine::new(cia_timer_kick());
    m.run_frame();
    m.run_frame();
    // Period: 1001 E-clock ticks = 40,040 CPU clocks; two frames = 1,136,976 clocks.
    let n = m.cpu.d[6];
    assert!((27..=29).contains(&n), "timer interrupts: {n}");
    // TOD on CIA-A counts frames.
    assert_eq!(m.bus.cia_a.tod, 2);
    // CIA-B TOD counts lines.
    assert_eq!(m.bus.cia_b.tod, 2 * 313);
}
