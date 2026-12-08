//! Rigid Disk Block (RDSK + PART) for an IDE hard disk holding FFS partitions.

use crate::ffs::{BSIZE, DOS1};

/// Disk geometry used for every image: 16 heads, 32 sectors (256 KB per cylinder).
pub const HEADS: u32 = 16;
pub const SECTORS: u32 = 32;
pub const CYL_BLOCKS: u32 = HEADS * SECTORS;
/// Cylinders reserved for the RDB.
pub const RDB_CYLS: u32 = 2;

pub struct Partition {
    pub drive: String,
    pub boot_pri: i32,
    pub bootable: bool,
    /// FFS partition image; its size must be a multiple of CYL_BLOCKS * 512.
    pub image: Vec<u8>,
}

pub struct Disk {
    pub image: Vec<u8>,
    pub cylinders: u32,
    /// First block of each partition.
    pub part_start: Vec<u32>,
}

fn put(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

fn rdb_checksum(b: &mut [u8]) {
    put(b, 8, 0);
    let longs = u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as usize;
    let sum = b[..longs * 4].chunks_exact(4).fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]])));
    put(b, 8, sum.wrapping_neg());
}

/// Round a block count up to whole cylinders.
pub fn round_to_cyls(blocks: u32) -> u32 {
    blocks.div_ceil(CYL_BLOCKS) * CYL_BLOCKS
}

pub fn build(parts: &[Partition]) -> Disk {
    let part_cyls: Vec<u32> = parts.iter().map(|p| (p.image.len() / BSIZE) as u32 / CYL_BLOCKS).collect();
    let cylinders = RDB_CYLS + part_cyls.iter().sum::<u32>();
    let mut img = vec![0u8; (cylinders * CYL_BLOCKS) as usize * BSIZE];

    // RDSK at block 0.
    {
        let b = &mut img[0..BSIZE];
        b[0..4].copy_from_slice(b"RDSK");
        put(b, 4, 64);
        put(b, 12, 7); // host ID
        put(b, 16, BSIZE as u32);
        put(b, 20, 0x07); // last disk, last LUN, last target
        put(b, 24, 0xFFFF_FFFF); // bad block list
        put(b, 28, 1); // partition list
        put(b, 32, 0xFFFF_FFFF); // filesystem header list
        put(b, 36, 0xFFFF_FFFF); // drive init
        for i in 0..6 {
            put(b, 40 + 4 * i, 0xFFFF_FFFF);
        }
        put(b, 64, cylinders);
        put(b, 68, SECTORS);
        put(b, 72, HEADS);
        put(b, 76, 1);
        put(b, 80, cylinders);
        put(b, 96, cylinders);
        put(b, 100, cylinders);
        put(b, 104, 3);
        put(b, 128, 0);
        put(b, 132, RDB_CYLS * CYL_BLOCKS - 1);
        put(b, 136, RDB_CYLS);
        put(b, 140, cylinders - 1);
        put(b, 144, CYL_BLOCKS);
        put(b, 152, parts.len() as u32);
        b[160..168].copy_from_slice(b"A1200EMU");
        b[168..184].copy_from_slice(b"VIRTUAL HARDDISK");
        b[184..188].copy_from_slice(b"1.0 ");
        rdb_checksum(b);
    }

    let mut start_cyl = RDB_CYLS;
    let mut part_start = Vec::new();
    for (i, (p, cyls)) in parts.iter().zip(&part_cyls).enumerate() {
        let blk = 1 + i;
        let b = &mut img[blk * BSIZE..(blk + 1) * BSIZE];
        b[0..4].copy_from_slice(b"PART");
        put(b, 4, 64);
        put(b, 12, 7);
        put(b, 16, if i + 1 < parts.len() { (blk + 1) as u32 } else { 0xFFFF_FFFF });
        put(b, 20, if p.bootable { 1 } else { 0 });
        put(b, 24, 0xFFFF_FFFF);
        put(b, 28, 0xFFFF_FFFF);
        let name = p.drive.as_bytes();
        b[36] = name.len() as u8;
        b[37..37 + name.len()].copy_from_slice(name);
        let env = [
            16,              // table size
            128,             // longs per block
            0,               // sector origin
            HEADS,           // surfaces
            1,               // sectors per block
            SECTORS,         // blocks per track
            2,               // reserved
            0,               // prealloc
            0,               // interleave
            start_cyl,       // low cylinder
            start_cyl + cyls - 1,
            30,              // buffers
            0,               // buffer memory type
            0x0001_FE00,     // max transfer
            0x7FFF_FFFE,     // mask
            p.boot_pri as u32,
            DOS1,
        ];
        for (j, v) in env.iter().enumerate() {
            put(b, 128 + 4 * j, *v);
        }
        rdb_checksum(b);
        let first = start_cyl * CYL_BLOCKS;
        let s = first as usize * BSIZE;
        img[s..s + p.image.len()].copy_from_slice(&p.image);
        part_start.push(first);
        start_cyl += cyls;
    }
    Disk { image: img, cylinders, part_start }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdb_layout_and_checksums() {
        let part = crate::ffs::build("Boot", &[crate::Node::file("x", vec![1, 2, 3])], CYL_BLOCKS * 4).unwrap();
        let d = build(&[Partition { drive: "DH0".into(), boot_pri: 0, bootable: true, image: part }]);
        assert_eq!(d.cylinders, 6);
        assert_eq!(&d.image[0..4], b"RDSK");
        assert_eq!(&d.image[512..516], b"PART");
        for blk in 0..2 {
            let b = &d.image[blk * 512..blk * 512 + 256];
            let sum = b.chunks_exact(4).fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]])));
            assert_eq!(sum, 0, "block {blk}");
        }
        let start = d.part_start[0] as usize * 512;
        assert_eq!(&d.image[start..start + 4], &DOS1.to_be_bytes());
        let (_, files) = crate::ffs::read(&d.image[start..]).unwrap();
        assert_eq!(files[0].name(), "x");
    }
}
