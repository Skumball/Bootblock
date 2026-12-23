//! Motorola 68030 integer core.
//!
//! Fixed configuration for the A1200 with a generic 68030:
//! - full 68020/68030 integer instruction set, 32-bit addressing
//! - no FPU: every coprocessor instruction other than the MMU raises the F-line exception
//! - MMU instructions (PMOVE/PFLUSH/PLOAD/PTEST) are accepted and the registers keep
//!   their values, but address translation is never performed
//! - 256-byte instruction cache emulated; data cache not emulated
//! - one-longword prefetch buffer ("more compatible" prefetch behaviour)
//!
//! Timing: the core counts CPU clocks in `Cpu::cycles`. Each bus access is charged by
//! the [`Bus`] implementation (which knows about chip-RAM contention); the core adds an
//! approximate internal cost per instruction.

mod bus;
mod cache;
mod cpu;
mod decode;
pub mod disasm;
mod ea;
mod fast;
mod ops;
mod size;

pub use bus::Bus;
pub use cpu::{Cpu, ExceptionRecord, MmuRegs, EXCEPTION_LOG_MAX};
pub use size::Size;

/// Exception vector numbers used by the core.
pub mod vector {
    pub const ACCESS_FAULT: u8 = 2;
    pub const ADDRESS_ERROR: u8 = 3;
    pub const ILLEGAL: u8 = 4;
    pub const ZERO_DIVIDE: u8 = 5;
    pub const CHK: u8 = 6;
    pub const TRAPCC: u8 = 7;
    pub const PRIVILEGE: u8 = 8;
    pub const TRACE: u8 = 9;
    pub const LINE_A: u8 = 10;
    pub const LINE_F: u8 = 11;
    pub const FORMAT_ERROR: u8 = 14;
    pub const SPURIOUS: u8 = 24;
    pub const AUTOVECTOR_BASE: u8 = 24;
    pub const TRAP_BASE: u8 = 32;
}
