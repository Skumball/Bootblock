//! A1200 AGA chipset.
//!
//! Paula (interrupts and audio), 8520 CIAs, custom registers, copper, blitter, AGA
//! display with sprites and collisions, and Gayle with an IDE drive. No floppy DMA:
//! games run from the hard disk under WHDLoad.

pub mod blitter;
pub mod cia;
pub mod custom;
pub mod display;
pub mod gayle;
pub mod ide;
pub mod intc;
pub mod paula;

/// PAL timing constants (colour clocks, CCK = 3.546895 MHz).
pub mod timing {
    pub const CCK_HZ: f64 = 3_546_895.0;
    /// The CPU runs at 8x the colour clock (28.375160 MHz).
    pub const CPU_PER_CCK: u64 = 8;
    pub const CCK_PER_LINE: u64 = 227;
    /// PAL: a long frame of 313 lines (49.92 Hz), the usual kind. Short frames have
    /// 312: every other frame with interlace on, or all of them if a program clears LOF
    /// with interlace off.
    pub const LINES_PER_FRAME: u64 = 313;
    pub const CPU_PER_LINE: u64 = CCK_PER_LINE * CPU_PER_CCK;
    pub const CPU_PER_FRAME: u64 = CPU_PER_LINE * LINES_PER_FRAME;
    /// E clock = CCK / 5 (CIA bus timing).
    pub const CPU_PER_ECLOCK: u64 = 5 * CPU_PER_CCK;
}
