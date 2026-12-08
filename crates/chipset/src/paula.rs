//! Paula audio: four 8-bit DMA channels mixed to 48 kHz stereo.
//!
//! Channels are stepped in colour clocks. Each output sample is the average of the
//! channel levels over its 1/48000 s interval (box filter), which removes most of the
//! aliasing a plain sample-and-hold would add. Channels 0 and 3 go left, 1 and 2 right.
//! When the power LED is on, the A1200's 12 dB/octave ~3.3 kHz "LED filter" is applied.

use crate::intc::Intc;

pub const SAMPLE_RATE: u32 = 48_000;
/// PAL colour clock.
pub const CCK_HZ: f64 = 3_546_895.0;
/// Keep at most this many stereo frames buffered (the frontend normally drains it).
const MAX_BUFFER_FRAMES: usize = SAMPLE_RATE as usize;
/// Share of each side's sound mixed into the other (0.15 = 70% stereo separation).
const CROSSFEED: f64 = 0.15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Idle,
    Dma,
    /// Playing a word the CPU wrote to AUDxDAT with DMA off.
    Manual,
    /// DMA switched off while playing: the word in progress plays out, and at its end
    /// Paula asks for the next one with the channel's interrupt (unless that is still
    /// pending), as it does whenever DMA is off. Games stop a channel and then wait for
    /// that interrupt to start the next sound (Pipe Mania's jingle and sound effects).
    Draining,
}

#[derive(Clone, Copy, Debug, Default)]
struct Channel {
    state: State,
    ptr: u32,
    len: u32,
    dat: u16,
    low_byte: bool,
    counter: u32,
    cur: i8,
}

#[derive(Clone, Debug)]
pub struct Paula {
    ch: [Channel; 4],
    /// AUDxDAT written by the CPU since the last step (bit per channel).
    pub dat_written: u8,
    /// Output position within the current sample, in CCK, and accumulated levels.
    phase: f64,
    acc: [f64; 2],
    acc_len: f64,
    filter: [[f64; 2]; 2],
    pub out: Vec<i16>,
}

impl Default for Paula {
    fn default() -> Self {
        Paula { ch: Default::default(), dat_written: 0, phase: 0.0, acc: [0.0; 2], acc_len: 0.0, filter: [[0.0; 2]; 2], out: Vec::new() }
    }
}

fn chip_word(chip: &[u8], addr: u32) -> u16 {
    let a = (addr as usize) & (chip.len() - 1) & !1;
    (chip[a] as u16) << 8 | chip[a + 1] as u16
}

fn reg(regs: &[u16; 256], off: u32) -> u16 {
    regs[(off >> 1) as usize]
}

impl Paula {
    pub fn reset(&mut self) {
        *self = Paula::default();
    }

    /// Run `ccks` colour clocks of audio. `led` is true when the power LED (and so the
    /// audio filter) is on.
    pub fn run(&mut self, ccks: u32, regs: &[u16; 256], dmacon: u16, chip: &[u8], intc: &mut Intc, led: bool) {
        let cck_per_sample = CCK_HZ / SAMPLE_RATE as f64;
        // DMA start/stop and CPU-fed words take effect at the start of the slice.
        for n in 0..4 {
            let base = 0xA0 + 0x10 * n as u32;
            let dma = dmacon & 0x200 != 0 && dmacon & (1 << n) != 0;
            let written = self.dat_written & (1 << n) != 0;
            let c = &mut self.ch[n];
            match (c.state, dma) {
                (State::Dma, false) => c.state = State::Draining,
                (State::Idle | State::Manual | State::Draining, true) => {
                    c.state = State::Dma;
                    c.ptr = ((reg(regs, base) as u32) << 16 | reg(regs, base + 2) as u32) & 0x1F_FFFE;
                    c.len = match reg(regs, base + 4) {
                        0 => 0x1_0000,
                        l => l as u32,
                    };
                    Self::fetch(c, regs, base, chip, intc, n);
                    // The first block's interrupt fires as soon as the channel starts.
                    intc.request(0x80 << n);
                }
                (State::Idle, false) if written => {
                    c.state = State::Manual;
                    c.dat = reg(regs, base + 0xA);
                    c.low_byte = false;
                    c.cur = (c.dat >> 8) as i8;
                    c.counter = Self::period(regs, base);
                    intc.request(0x80 << n);
                }
                _ => {}
            }
        }
        self.dat_written = 0;

        let mut left = ccks;
        while left > 0 {
            // Whole colour clocks up to (or just past) the next output sample.
            let chunk = ((cck_per_sample - self.phase).ceil().max(1.0) as u32).min(left);
            let mut lv = [0.0f64; 4];
            for (n, l) in lv.iter_mut().enumerate() {
                *l = self.advance(n, chunk, regs, chip, intc);
            }
            self.acc[0] += (lv[0] + lv[3]) * chunk as f64;
            self.acc[1] += (lv[1] + lv[2]) * chunk as f64;
            self.phase += chunk as f64;
            self.acc_len += chunk as f64;
            left -= chunk;
            if self.phase >= cck_per_sample {
                self.phase -= cck_per_sample;
                let mut s = [self.acc[0] / self.acc_len, self.acc[1] / self.acc_len];
                self.acc = [0.0; 2];
                self.acc_len = 0.0;
                if led {
                    // Two one-pole sections at ~3.3 kHz approximate the LED filter.
                    let a = 1.0 - (-2.0 * std::f64::consts::PI * 3300.0 / SAMPLE_RATE as f64).exp();
                    for (side, v) in s.iter_mut().enumerate() {
                        let f = &mut self.filter[side];
                        f[0] += a * (*v - f[0]);
                        f[1] += a * (f[0] - f[1]);
                        *v = f[1];
                    }
                } else {
                    self.filter = [[s[0]; 2], [s[1]; 2]];
                }
                // Paula pans hard left and right; for a 70% stereo separation, blend
                // a little of each side into the other so headphones don't hear
                // the two halves of the music as separate, overlapping streams.
                let mixed = [s[0] * (1.0 - CROSSFEED) + s[1] * CROSSFEED, s[1] * (1.0 - CROSSFEED) + s[0] * CROSSFEED];
                for v in mixed {
                    // Two full-scale channels at volume 64 just fit in 16 bits.
                    self.out.push((v * 2.0).clamp(-32768.0, 32767.0) as i16);
                }
                if self.out.len() > MAX_BUFFER_FRAMES * 2 {
                    let excess = self.out.len() - MAX_BUFFER_FRAMES * 2;
                    self.out.drain(..excess);
                }
            }
        }
    }

    fn period(regs: &[u16; 256], base: u32) -> u32 {
        match reg(regs, base + 6) {
            0 => 0x1_0000,
            p => (p as u32).max(124),
        }
    }

    fn volume(regs: &[u16; 256], base: u32) -> f64 {
        let v = reg(regs, base + 8);
        if v & 0x40 != 0 { 64.0 } else { (v & 0x3F) as f64 }
    }

    /// Fetch the next DMA word; reload and interrupt at the end of the block.
    fn fetch(c: &mut Channel, regs: &[u16; 256], base: u32, chip: &[u8], intc: &mut Intc, n: usize) {
        c.dat = chip_word(chip, c.ptr);
        c.ptr = (c.ptr + 2) & 0x1F_FFFE;
        c.len -= 1;
        if c.len == 0 {
            c.ptr = ((reg(regs, base) as u32) << 16 | reg(regs, base + 2) as u32) & 0x1F_FFFE;
            c.len = match reg(regs, base + 4) {
                0 => 0x1_0000,
                l => l as u32,
            };
            intc.request(0x80 << n);
        }
        c.low_byte = false;
        c.cur = (c.dat >> 8) as i8;
        c.counter = Self::period(regs, base);
    }

    /// Advance channel `n` by `ccks` and return its average level times volume.
    fn advance(&mut self, n: usize, ccks: u32, regs: &[u16; 256], chip: &[u8], intc: &mut Intc) -> f64 {
        let base = 0xA0 + 0x10 * n as u32;
        let vol = Self::volume(regs, base);
        let c = &mut self.ch[n];
        if c.state == State::Idle {
            return 0.0;
        }
        let mut sum = 0.0;
        let mut left = ccks;
        while left > 0 {
            let t = left.min(c.counter);
            sum += c.cur as f64 * t as f64;
            c.counter -= t;
            left -= t;
            if c.counter == 0 {
                if !c.low_byte {
                    c.low_byte = true;
                    c.cur = c.dat as i8;
                    c.counter = Self::period(regs, base);
                } else if c.state == State::Dma {
                    Self::fetch(c, regs, base, chip, intc, n);
                } else if c.state == State::Draining {
                    // The word is used up with no DMA to fetch the next: Paula requests
                    // it from the CPU, unless its earlier request is still pending.
                    if intc.intreq & (0x80 << n) == 0 {
                        intc.request(0x80 << n);
                    }
                    c.state = State::Idle;
                    c.cur = 0;
                    break;
                } else {
                    // Manual mode: the CPU's word is used up; hold silence until the next.
                    c.state = State::Idle;
                    c.cur = 0;
                    break;
                }
            }
        }
        sum / ccks as f64 * vol
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_square_wave_and_interrupts() {
        let mut chip = vec![0u8; 0x20_0000];
        // One word: +127, -128.
        chip[0x100] = 0x7F;
        chip[0x101] = 0x80;
        let mut regs = [0u16; 256];
        regs[0xA0 >> 1] = 0;
        regs[0xA2 >> 1] = 0x100;
        regs[0xA4 >> 1] = 1;
        regs[0xA6 >> 1] = 400;
        regs[0xA8 >> 1] = 64;
        let mut intc = Intc::default();
        let mut p = Paula::default();
        p.run(227, &regs, 0x201, &chip, &mut intc, false);
        assert_ne!(intc.intreq & 0x80, 0, "start interrupt");
        intc.intreq = 0;
        p.run(227 * 100, &regs, 0x201, &chip, &mut intc, false);
        assert_ne!(intc.intreq & 0x80, 0, "block-end interrupt");
        let left: Vec<i16> = p.out.iter().step_by(2).copied().collect();
        assert!(left.iter().any(|&v| v > 10000) && left.iter().any(|&v| v < -10000));
        // Channel 0 is on the left; the right only gets the 15% blended across.
        let right: Vec<i16> = p.out.iter().skip(1).step_by(2).copied().collect();
        let peak = |v: &[i16]| v.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0) as f64;
        assert!((peak(&right) / peak(&left) - CROSSFEED / (1.0 - CROSSFEED)).abs() < 0.01, "right side quiet");
        // DMA off: the word in progress plays out (two samples of period 400, under
        // 17 output samples), then silence.
        p.out.clear();
        p.run(227 * 10, &regs, 0x000, &chip, &mut intc, false);
        assert!(p.out.iter().skip(2 * 17).all(|&v| v == 0), "silent after the word in progress");
    }

    /// Stopping a channel's DMA makes it ask for its next word with its interrupt once
    /// the word in progress ends, unless that interrupt is still pending.
    #[test]
    fn dma_off_requests_the_next_word() {
        let mut chip = vec![0u8; 0x20_0000];
        chip[0x100] = 0x40;
        let mut regs = [0u16; 256];
        regs[0xA2 >> 1] = 0x100;
        regs[0xA4 >> 1] = 4;
        regs[0xA6 >> 1] = 200;
        regs[0xA8 >> 1] = 64;
        let mut intc = Intc::default();
        let mut p = Paula::default();
        p.run(227, &regs, 0x201, &chip, &mut intc, false);
        intc.intreq = 0;
        p.run(1, &regs, 0x000, &chip, &mut intc, false);
        assert_eq!(intc.intreq & 0x80, 0, "not before the word ends");
        p.run(227 * 4, &regs, 0x000, &chip, &mut intc, false);
        assert_ne!(intc.intreq & 0x80, 0, "requested when it ends");
        // With the request still pending, a stop asks for nothing more.
        p.run(227, &regs, 0x201, &chip, &mut intc, false);
        intc.intreq = 0x80;
        p.run(227 * 4, &regs, 0x000, &chip, &mut intc, false);
        assert_eq!(intc.intreq & 0x80, 0x80);
    }
}

impl snap::Snap for State {
    fn save(&self, w: &mut snap::Writer) {
        w.put(&(*self as u8));
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut k = 0u8;
        r.get(&mut k)?;
        *self = match k {
            0 => State::Idle,
            1 => State::Dma,
            2 => State::Manual,
            3 => State::Draining,
            _ => return Err(snap::Error("snapshot is damaged (audio)".into())),
        };
        Ok(())
    }
}

snap::fields!(Channel { state, ptr, len, dat, low_byte, counter, cur });
// `out` is sound already handed to the PC: not state.
snap::fields!(Paula { ch, dat_written, phase, acc, acc_len, filter });
