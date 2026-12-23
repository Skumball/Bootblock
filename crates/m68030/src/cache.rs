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

const TAG: u32 = 0xFFFF_FF00;
const VALID: u32 = 1;
const SUP: u32 = 2;

/// Each longword's tag, supervisor bit and valid bit are kept together, so a lookup is one
/// comparison. (A line's longwords share a tag: filling one drops those with another.)
#[derive(Clone)]
pub struct ICache {
    /// Address bits 31..8, SUP and VALID; 0 for an invalid longword.
    key: [u32; 64],
    data: [u32; 64],
}

impl Default for ICache {
    fn default() -> Self {
        Self { key: [0; 64], data: [0; 64] }
    }
}

impl ICache {
    #[inline(always)]
    fn index(addr: u32) -> usize {
        ((addr >> 2) & 63) as usize
    }

    #[inline(always)]
    fn key(addr: u32, sup: bool) -> u32 {
        addr & TAG | (sup as u32 * SUP) | VALID
    }

    #[inline(always)]
    pub fn lookup(&self, addr: u32, sup: bool) -> Option<u32> {
        let i = Self::index(addr);
        if self.key[i] == Self::key(addr, sup) { Some(self.data[i]) } else { None }
    }

    pub fn fill(&mut self, addr: u32, sup: bool, value: u32) {
        let i = Self::index(addr);
        let key = Self::key(addr, sup);
        for k in &mut self.key[i & !3..(i & !3) + 4] {
            if *k != key {
                *k = 0;
            }
        }
        self.key[i] = key;
        self.data[i] = value;
    }

    /// A CPU write of `len` bytes at `addr`: drop the cached longwords it touches (see
    /// `Bus::COHERENT_CODE`).
    #[inline(always)]
    pub fn snoop(&mut self, addr: u32, len: u32) {
        self.drop_long(addr);
        if (addr & 3) + len > 4 {
            self.drop_long(addr.wrapping_add(4));
        }
    }

    #[inline(always)]
    fn drop_long(&mut self, addr: u32) {
        let k = &mut self.key[Self::index(addr)];
        if *k & TAG == addr & TAG {
            *k = 0;
        }
    }

    pub fn invalidate_all(&mut self) {
        self.key = [0; 64];
    }

    pub fn invalidate_entry(&mut self, caar: u32) {
        self.key[Self::index(caar)] = 0;
    }
}

/// Snapshots hold the cache as the 68030 has it: a tag and supervisor bit for each line,
/// a valid bit for each longword.
impl snap::Snap for ICache {
    fn save(&self, w: &mut snap::Writer) {
        let line = |l: usize| self.key[l * 4..l * 4 + 4].iter().copied().find(|&k| k != 0).unwrap_or(0);
        let tag: [u32; 16] = std::array::from_fn(|l| line(l) & TAG);
        let sup: [bool; 16] = std::array::from_fn(|l| line(l) & SUP != 0);
        let valid: [[bool; 4]; 16] = std::array::from_fn(|l| std::array::from_fn(|n| self.key[l * 4 + n] != 0));
        let data: [[u32; 4]; 16] = std::array::from_fn(|l| std::array::from_fn(|n| self.data[l * 4 + n]));
        tag.save(w);
        sup.save(w);
        valid.save(w);
        data.save(w);
    }

    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let (mut tag, mut sup, mut valid, mut data) = ([0u32; 16], [false; 16], [[false; 4]; 16], [[0u32; 4]; 16]);
        tag.load(r)?;
        sup.load(r)?;
        valid.load(r)?;
        data.load(r)?;
        for i in 0..64 {
            let (l, n) = (i / 4, i % 4);
            self.key[i] = if valid[l][n] { Self::key(tag[l], sup[l]) } else { 0 };
            self.data[i] = data[l][n];
        }
        Ok(())
    }
}
