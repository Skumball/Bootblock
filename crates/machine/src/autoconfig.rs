//! Zorro II Autoconfig chain for the fixed machine: one 8 MB fast RAM board.
//!
//! Kickstart reads the configuration space at $E80000, then writes the base address:
//! A19..A16 to $E8004A (data bits 7..4) and A23..A20 to $E80048, which commits the board.
//! A write to $E8004C tells the board to shut up.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardKind {
    Z2Ram,
}

/// Manufacturer ID of the plain RAM board (2011, a hobbyist ID).
const RAM_MANUFACTURER: u16 = 2011;

pub enum WriteResult {
    None,
    Configured(BoardKind, u32),
    ShutUp(BoardKind),
}

#[derive(Debug)]
pub struct Autoconfig {
    pending: Vec<BoardKind>,
    lo: u8,
    pub configured: Vec<(BoardKind, u32)>,
}

impl Autoconfig {
    pub fn new() -> Self {
        let mut a = Self { pending: Vec::new(), lo: 0, configured: Vec::new() };
        a.reset();
        a
    }

    pub fn reset(&mut self) {
        self.pending = vec![BoardKind::Z2Ram];
        self.configured.clear();
        self.lo = 0;
    }

    pub fn current(&self) -> Option<BoardKind> {
        self.pending.first().copied()
    }

    /// Logical configuration registers of the 8 MB RAM board, before inversion.
    fn z2ram_regs() -> [u8; 16] {
        let mut r = [0u8; 16];
        r[0] = 0xC0 | 0x20; // Zorro II, link into free memory list, size code 000 = 8 MB
        r[1] = 1; // product
        r[2] = 0; // flags
        r[4] = (RAM_MANUFACTURER >> 8) as u8;
        r[5] = RAM_MANUFACTURER as u8;
        r
    }

    pub fn read8(&self, off: u32) -> u8 {
        match self.current() {
            None => 0x00, // empty: er_Type reads as zero and the scan stops
            Some(BoardKind::Z2Ram) => {
                if off & 1 != 0 || off >= 0x40 {
                    return 0xFF;
                }
                let regs = Self::z2ram_regs();
                let val = regs[(off >> 2) as usize];
                let mut nib = if off & 2 == 0 { val >> 4 } else { val & 0xF };
                if off >= 4 {
                    nib ^= 0xF;
                }
                nib << 4 | 0x0F
            }
        }
    }

    pub fn write8(&mut self, off: u32, v: u8) -> WriteResult {
        let Some(board) = self.current() else { return WriteResult::None };
        match off {
            0x4A => {
                self.lo = v & 0xF0;
                WriteResult::None
            }
            0x48 => {
                let base = ((v & 0xF0) as u32 | (self.lo >> 4) as u32) << 16;
                self.pending.remove(0);
                self.configured.push((board, base));
                self.lo = 0;
                WriteResult::Configured(board, base)
            }
            0x4C => {
                self.pending.remove(0);
                WriteResult::ShutUp(board)
            }
            _ => WriteResult::None,
        }
    }
}

impl snap::Snap for BoardKind {
    fn save(&self, w: &mut snap::Writer) {
        w.put(&0u8);
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut k = 0u8;
        r.get(&mut k)?;
        *self = match k {
            0 => BoardKind::Z2Ram,
            _ => return Err(snap::Error("snapshot is damaged (expansion)".into())),
        };
        Ok(())
    }
}

impl Default for BoardKind {
    fn default() -> Self {
        BoardKind::Z2Ram
    }
}

snap::fields!(Autoconfig { pending, lo, configured });
