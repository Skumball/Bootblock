/// The CPU's view of the system bus.
///
/// `clock` is the CPU clock counter. An implementation advances it by the number of
/// CPU clocks the access takes, including any wait for chipset DMA slots. Misaligned
/// word and long accesses are legal on the 68030; the bus is responsible for splitting
/// them if the underlying device needs it.
pub trait Bus: 'static {
    fn read8(&mut self, addr: u32, clock: &mut u64) -> u8;
    fn read16(&mut self, addr: u32, clock: &mut u64) -> u16;
    fn read32(&mut self, addr: u32, clock: &mut u64) -> u32;
    fn write8(&mut self, addr: u32, val: u8, clock: &mut u64);
    fn write16(&mut self, addr: u32, val: u16, clock: &mut u64);
    fn write32(&mut self, addr: u32, val: u32, clock: &mut u64);

    /// Instruction-stream long fetch at a long-aligned address. Defaults to `read32`.
    fn fetch32(&mut self, addr: u32, clock: &mut u64) -> u32 {
        self.read32(addr, clock)
    }

    /// The instruction cache drops what the CPU's own writes change, so code that
    /// changes itself runs without flushing the cache. The real 68030 doesn't (software
    /// that relies on stale code is rare); a machine that wants it says so.
    const COHERENT_CODE: bool = false;

    /// Asserted by the RESET instruction.
    fn reset_devices(&mut self, _clock: &mut u64) {}

    /// Interrupt acknowledge. The Amiga always autovectors.
    fn int_ack(&mut self, level: u8) -> u8 {
        crate::vector::AUTOVECTOR_BASE + level
    }
}
