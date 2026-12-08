//! 68030 on-chip instruction cache: 16 lines x 4 longwords, tagged by address bits
//! 31..8 and the supervisor function-code bit, with a valid bit per longword.
//!
//! Burst fill (CACR.IBE) is not modelled yet: misses fill only the requested longword.

pub const CACR_EI: u32 = 1 << 0;
pub const CACR_FI: u32 = 1 << 1;
pub const CACR_CEI: u32 = 1 << 2;
pub const CACR_CI: u32 = 1 << 3;
/// Bits of CACR that are stored (the clear bits always read as zero).
pub const CACR_MASK: u32 = 0x3313;

#[derive(Clone)]
pub struct ICache {
    tag: [u32; 16],
    sup: [bool; 16],
    valid: [[bool; 4]; 16],
    data: [[u32; 4]; 16],
}

impl Default for ICache {
    fn default() -> Self {
        Self { tag: [0; 16], sup: [false; 16], valid: [[false; 4]; 16], data: [[0; 4]; 16] }
    }
}

impl ICache {
    #[inline]
    fn index(addr: u32) -> (usize, usize) {
        (((addr >> 4) & 15) as usize, ((addr >> 2) & 3) as usize)
    }

    #[inline]
    pub fn lookup(&self, addr: u32, sup: bool) -> Option<u32> {
        let (line, long) = Self::index(addr);
        if self.tag[line] == (addr & 0xFFFF_FF00) && self.sup[line] == sup && self.valid[line][long] {
            Some(self.data[line][long])
        } else {
            None
        }
    }

    pub fn fill(&mut self, addr: u32, sup: bool, value: u32) {
        let (line, long) = Self::index(addr);
        if self.tag[line] != (addr & 0xFFFF_FF00) || self.sup[line] != sup {
            self.tag[line] = addr & 0xFFFF_FF00;
            self.sup[line] = sup;
            self.valid[line] = [false; 4];
        }
        self.valid[line][long] = true;
        self.data[line][long] = value;
    }

    /// A CPU write of `len` bytes at `addr`: drop the cached longwords it touches (see
    /// `Bus::COHERENT_CODE`).
    #[inline]
    pub fn snoop(&mut self, addr: u32, len: u32) {
        let first = addr & !3;
        let last = addr.wrapping_add(len - 1) & !3;
        self.drop_long(first);
        if last != first {
            self.drop_long(last);
        }
    }

    #[inline]
    fn drop_long(&mut self, addr: u32) {
        let (line, long) = Self::index(addr);
        if self.tag[line] == (addr & 0xFFFF_FF00) {
            self.valid[line][long] = false;
        }
    }

    pub fn invalidate_all(&mut self) {
        self.valid = [[false; 4]; 16];
    }

    pub fn invalidate_entry(&mut self, caar: u32) {
        let (line, long) = Self::index(caar);
        self.valid[line][long] = false;
    }
}

snap::fields!(ICache { tag, sup, valid, data });
