//! FFS (`DOS\1`, 512-byte blocks) writer and reader.
//!
//! Layout written: boot blocks 0-1, root block in the middle of the partition, bitmap blocks
//! right after the root, everything else allocated upwards from block 2.

use crate::{Error, Node};

pub const BSIZE: usize = 512;
const HT_SIZE: usize = 72;
const T_HEADER: u32 = 2;
const T_LIST: u32 = 16;
const ST_ROOT: u32 = 1;
const ST_USERDIR: u32 = 2;
const ST_FILE: u32 = (-3i32) as u32;
pub const DOS1: u32 = 0x444F_5301;
/// Header block field offsets (BSIZE 512).
const PROTECT: usize = 0x140;
const BYTE_SIZE: usize = 0x144;
/// 20 November 2026 in AmigaDOS days (since 1 January 1978).
const DAYS: u32 = 17855;

fn put(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

fn get(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn bcpl(b: &mut [u8], off: usize, s: &str, max: usize) {
    let bytes: Vec<u8> = s.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).take(max).collect();
    b[off] = bytes.len() as u8;
    b[off + 1..off + 1 + bytes.len()].copy_from_slice(&bytes);
}

fn read_bcpl(b: &[u8], off: usize) -> String {
    let len = (b[off] as usize).min(31);
    b[off + 1..off + 1 + len].iter().map(|&c| c as char).collect()
}

/// AmigaDOS hash for non-international FFS.
pub fn hash(name: &str) -> usize {
    let bytes: Vec<u8> = name.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).take(30).collect();
    let mut h = bytes.len() as u32;
    for c in bytes {
        h = (h.wrapping_mul(13).wrapping_add(c.to_ascii_uppercase() as u32)) & 0x7FF;
    }
    (h % HT_SIZE as u32) as usize
}

/// Set the standard header checksum (offset 20) so that all longs sum to zero.
fn checksum(b: &mut [u8], off: usize) {
    put(b, off, 0);
    let sum = b.chunks_exact(4).fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]])));
    put(b, off, sum.wrapping_neg());
}

struct Writer {
    img: Vec<u8>,
    nblocks: u32,
    used: Vec<bool>,
    next: u32,
    /// Header, directory and extension blocks (checksummed at the end).
    headers: Vec<u32>,
}

impl Writer {
    fn block(&mut self, n: u32) -> &mut [u8] {
        let s = n as usize * BSIZE;
        &mut self.img[s..s + BSIZE]
    }

    fn alloc(&mut self) -> Result<u32, Error> {
        while (self.next as usize) < self.used.len() && self.used[self.next as usize] {
            self.next += 1;
        }
        if self.next >= self.nblocks {
            return Err(Error::DiskFull);
        }
        self.used[self.next as usize] = true;
        Ok(self.next)
    }

    fn dates(b: &mut [u8], off: usize) {
        put(b, off, DAYS);
        put(b, off + 4, 12 * 60);
        put(b, off + 8, 0);
    }

    /// Write `children` into directory block `dir` (whose hash table lives at offset 24).
    fn fill_dir(&mut self, dir: u32, children: &[Node]) -> Result<(), Error> {
        let mut table = [0u32; HT_SIZE];
        for child in children {
            let key = self.alloc()?;
            match child {
                Node::Dir { name, children } => {
                    self.headers.push(key);
                    let b = self.block(key);
                    b.fill(0);
                    put(b, 0, T_HEADER);
                    put(b, 4, key);
                    bcpl(b, 432, name, 30);
                    Self::dates(b, 420);
                    put(b, 500, dir);
                    put(b, BSIZE - 4, ST_USERDIR);
                    self.fill_dir(key, children)?;
                }
                Node::File { name, data, protect } => self.write_file(key, dir, name, data, *protect)?,
            }
            // Hash chain: append to the end of the bucket.
            let h = hash(child.name());
            if table[h] == 0 {
                table[h] = key;
            } else {
                let mut cur = table[h];
                loop {
                    let next = get(self.block(cur), 496);
                    if next == 0 {
                        break;
                    }
                    cur = next;
                }
                put(self.block(cur), 496, key);
            }
        }
        let b = self.block(dir);
        for (i, k) in table.iter().enumerate() {
            put(b, 24 + 4 * i, *k);
        }
        Ok(())
    }

    fn write_file(&mut self, key: u32, parent: u32, name: &str, data: &[u8], protect: u32) -> Result<(), Error> {
        let nblocks = data.len().div_ceil(BSIZE);
        let mut data_blocks = Vec::with_capacity(nblocks);
        for i in 0..nblocks {
            let blk = self.alloc()?;
            let chunk = &data[i * BSIZE..((i + 1) * BSIZE).min(data.len())];
            let b = self.block(blk);
            b.fill(0);
            b[..chunk.len()].copy_from_slice(chunk);
            data_blocks.push(blk);
        }
        // Header + extension blocks, each holding up to 72 data block pointers.
        let groups: Vec<&[u32]> = if data_blocks.is_empty() { vec![&[]] } else { data_blocks.chunks(HT_SIZE).collect() };
        let mut ext_keys = vec![key];
        for _ in 1..groups.len() {
            ext_keys.push(self.alloc()?);
        }
        self.headers.extend_from_slice(&ext_keys);
        for (gi, group) in groups.iter().enumerate() {
            let blk = ext_keys[gi];
            let next_ext = ext_keys.get(gi + 1).copied().unwrap_or(0);
            let b = self.block(blk);
            b.fill(0);
            put(b, 0, if gi == 0 { T_HEADER } else { T_LIST });
            put(b, 4, blk);
            put(b, 8, group.len() as u32);
            if let Some(&first) = data_blocks.first() {
                if gi == 0 {
                    put(b, 16, first);
                }
            }
            for (i, d) in group.iter().enumerate() {
                put(b, 24 + 4 * (HT_SIZE - 1 - i), *d);
            }
            put(b, 500, if gi == 0 { parent } else { key });
            put(b, 504, next_ext);
            put(b, BSIZE - 4, ST_FILE);
            if gi == 0 {
                put(b, PROTECT, protect);
                put(b, BYTE_SIZE, data.len() as u32);
                Self::dates(b, 420);
                bcpl(b, 432, name, 30);
            }
        }
        Ok(())
    }
}

/// Build an FFS partition of `nblocks` blocks containing `children` in its root.
pub fn build(volume: &str, children: &[Node], nblocks: u32) -> Result<Vec<u8>, Error> {
    let root = (nblocks + 1) / 2;
    let bits = (nblocks - 2) as usize;
    let per_bm = (BSIZE / 4 - 1) * 32;
    let nbm = bits.div_ceil(per_bm);
    if nbm > 25 {
        return Err(Error::DiskFull); // bitmap extension blocks not needed for our sizes
    }
    let mut w = Writer {
        img: vec![0; nblocks as usize * BSIZE],
        nblocks,
        used: vec![false; nblocks as usize],
        next: 2,
        headers: vec![root],
    };
    w.used[0] = true;
    w.used[1] = true;
    w.used[root as usize] = true;
    let bm_keys: Vec<u32> = (0..nbm as u32).map(|i| root + 1 + i).collect();
    for k in &bm_keys {
        w.used[*k as usize] = true;
    }
    // Boot block.
    put(w.block(0), 0, DOS1);
    // Root block skeleton.
    {
        let b = w.block(root);
        put(b, 0, T_HEADER);
        put(b, 12, HT_SIZE as u32);
        put(b, BSIZE - 200, 0xFFFF_FFFF); // bitmap valid
        for (i, k) in bm_keys.iter().enumerate() {
            put(b, BSIZE - 196 + 4 * i, *k);
        }
        Writer::dates(b, BSIZE - 92);
        bcpl(b, BSIZE - 80, volume, 30);
        Writer::dates(b, BSIZE - 40);
        Writer::dates(b, BSIZE - 28);
        put(b, BSIZE - 4, ST_ROOT);
    }
    w.fill_dir(root, children)?;

    for blk in std::mem::take(&mut w.headers) {
        checksum(w.block(blk), 20);
    }
    // Bitmap: set bits are free blocks; bit n covers block n+2.
    for (i, k) in bm_keys.iter().enumerate() {
        let mut bm = vec![0u8; BSIZE];
        for word in 0..BSIZE / 4 - 1 {
            let mut v = 0u32;
            for bit in 0..32 {
                let n = i * per_bm + word * 32 + bit;
                if n < bits && !w.used[n + 2] {
                    v |= 1 << bit;
                }
            }
            put(&mut bm, 4 + 4 * word, v);
        }
        checksum(&mut bm, 0);
        w.block(*k).copy_from_slice(&bm);
    }
    Ok(w.img)
}

/// Blocks needed for `node`'s contents, with headroom for the filesystem's own blocks.
pub fn blocks_needed(children: &[Node]) -> u32 {
    let mut n = 0usize;
    fn walk(n: &mut usize, node: &Node) {
        match node {
            Node::File { data, .. } => {
                let d = data.len().div_ceil(BSIZE);
                *n += d + 1 + d.saturating_sub(1) / HT_SIZE;
            }
            Node::Dir { children, .. } => {
                *n += 1;
                children.iter().for_each(|c| walk(n, c));
            }
        }
    }
    children.iter().for_each(|c| walk(&mut n, c));
    n as u32
}

// ------------------------------------------------------------------ reader

struct Reader<'a> {
    img: &'a [u8],
    /// The Old File System: data blocks carry a 24-byte header (488 bytes of data each).
    ofs: bool,
}

impl Reader<'_> {
    fn block(&self, n: u32) -> Result<&[u8], Error> {
        let s = n as usize * BSIZE;
        self.img.get(s..s + BSIZE).ok_or(Error::Corrupt("block out of range"))
    }

    fn dir(&self, key: u32, depth: usize) -> Result<Vec<Node>, Error> {
        if depth > 32 {
            return Err(Error::Corrupt("directory too deep"));
        }
        let b = self.block(key)?;
        let mut out = Vec::new();
        for i in 0..HT_SIZE {
            let mut k = get(b, 24 + 4 * i);
            let mut guard = 0;
            while k != 0 {
                guard += 1;
                if guard > 10_000 {
                    return Err(Error::Corrupt("hash chain loop"));
                }
                let e = self.block(k)?;
                let name = read_bcpl(e, 432);
                match get(e, BSIZE - 4) {
                    ST_USERDIR => out.push(Node::Dir { name, children: self.dir(k, depth + 1)? }),
                    ST_FILE => out.push(Node::File { name, data: self.file(k)?, protect: get(e, PROTECT) }),
                    _ => {} // links and unknown types are skipped
                }
                k = get(e, 496);
            }
        }
        out.sort_by(|a, b| a.name().to_ascii_lowercase().cmp(&b.name().to_ascii_lowercase()));
        Ok(out)
    }

    fn file(&self, key: u32) -> Result<Vec<u8>, Error> {
        let h = self.block(key)?;
        let size = get(h, BYTE_SIZE) as usize;
        let mut data = Vec::with_capacity(size);
        let mut blk = key;
        let mut guard = 0;
        while data.len() < size {
            guard += 1;
            if guard > 100_000 {
                return Err(Error::Corrupt("extension loop"));
            }
            let b = self.block(blk)?;
            let count = get(b, 8) as usize;
            for i in 0..count.min(HT_SIZE) {
                let d = get(b, 24 + 4 * (HT_SIZE - 1 - i));
                let db = self.block(d)?;
                let payload = if self.ofs { &db[24..24 + (get(db, 12) as usize).min(BSIZE - 24)] } else { db };
                let take = (size - data.len()).min(payload.len());
                data.extend_from_slice(&payload[..take]);
                if data.len() >= size {
                    break;
                }
            }
            blk = get(b, 504);
            if blk == 0 {
                break;
            }
        }
        if data.len() != size {
            return Err(Error::Corrupt("file shorter than its size"));
        }
        Ok(data)
    }
}

/// Read an FFS partition back into a tree (volume name, root entries).
pub fn read(img: &[u8]) -> Result<(String, Vec<Node>), Error> {
    let nblocks = (img.len() / BSIZE) as u32;
    let root = (nblocks + 1) / 2;
    let r = Reader { img, ofs: false };
    let b = r.block(root)?;
    if get(b, 0) != T_HEADER || get(b, BSIZE - 4) != ST_ROOT {
        return Err(Error::Corrupt("no root block"));
    }
    Ok((read_bcpl(b, BSIZE - 80), r.dir(root, 0)?))
}

/// Read an Amiga floppy image (.adf, double or high density; OFS or FFS, as its boot
/// block's DOS type says) into a tree (volume name, root entries).
pub fn read_adf(img: &[u8]) -> Result<(String, Vec<Node>), Error> {
    let nblocks = (img.len() / BSIZE) as u32;
    if img.len() % BSIZE != 0 || !(1760..=3520).contains(&nblocks) || img.get(0..3) != Some(b"DOS") {
        return Err(Error::Corrupt("not an AmigaDOS floppy image"));
    }
    let root = nblocks / 2;
    let r = Reader { img, ofs: img[3] & 1 == 0 };
    let b = r.block(root)?;
    if get(b, 0) != T_HEADER || get(b, BSIZE - 4) != ST_ROOT {
        return Err(Error::Corrupt("no root block"));
    }
    Ok((read_bcpl(b, BSIZE - 80), r.dir(root, 0)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floppy image, FFS or OFS, reads back as the files it holds.
    #[test]
    fn reads_adf_floppies() {
        let big: Vec<u8> = (0..1400u32).map(|i| (i * 7) as u8).collect();
        let tree = vec![Node::dir("C", vec![Node::file("Assign", big.clone())]), Node::file("Disk.info", vec![1, 2, 3])];
        let ffs = build("Workbench3.1", &tree, 1760).unwrap();
        let (name, read) = read_adf(&ffs).unwrap();
        assert_eq!(name, "Workbench3.1");
        assert_eq!(read, tree);
        // The same disk as OFS: each data block's 512 bytes become a 24-byte header
        // (type 8, header key, sequence, data size, next block) and 488 bytes of data.
        // Built by laying the file's bytes out again in OFS blocks over its FFS ones
        // (the FFS data blocks are enough for the 488-byte pieces).
        let mut ofs = ffs.clone();
        ofs[3] = 0;
        let fixup = |img: &mut Vec<u8>, header: u32, data: &[u8]| {
            let h = header as usize * BSIZE;
            let count = get(&img[h..h + BSIZE], 8) as usize;
            let keys: Vec<u32> = (0..count).map(|i| get(&img[h..h + BSIZE], 24 + 4 * (HT_SIZE - 1 - i))).collect();
            let pieces: Vec<&[u8]> = data.chunks(488).collect();
            for (i, k) in keys.iter().enumerate() {
                let b = &mut img[*k as usize * BSIZE..(*k as usize + 1) * BSIZE];
                b.fill(0);
                if let Some(p) = pieces.get(i) {
                    put(b, 0, 8);
                    put(b, 4, header);
                    put(b, 8, i as u32 + 1);
                    put(b, 12, p.len() as u32);
                    put(b, 16, keys.get(i + 1).copied().unwrap_or(0));
                    b[24..24 + p.len()].copy_from_slice(p);
                }
            }
        };
        // Find the file headers by name.
        let root = 880usize;
        let find = |img: &[u8], dir: usize, name: &str| -> u32 {
            let b = &img[dir * BSIZE..(dir + 1) * BSIZE];
            let mut k = get(b, 24 + 4 * hash(name));
            while k != 0 {
                let e = &img[k as usize * BSIZE..(k as usize + 1) * BSIZE];
                if read_bcpl(e, 432).eq_ignore_ascii_case(name) {
                    return k;
                }
                k = get(e, 496);
            }
            panic!("{name} not found")
        };
        let c = find(&ofs, root, "C");
        let assign = find(&ofs, c as usize, "Assign");
        let info = find(&ofs, root, "Disk.info");
        fixup(&mut ofs, assign, &big);
        fixup(&mut ofs, info, &[1, 2, 3]);
        assert_eq!(read_adf(&ofs).unwrap().1, tree);
        assert!(read_adf(&ffs[..1000]).is_err(), "not a floppy");
    }

    #[test]
    fn hash_matches_amigados() {
        // Known values from the FFS documentation's hash function.
        assert_eq!(hash("S"), ((1 * 13 + b'S' as u32) & 0x7FF) as usize % 72);
        assert_eq!(hash("startup-sequence"), hash("Startup-Sequence"));
    }

    #[test]
    fn round_trip_with_extension_blocks() {
        let big: Vec<u8> = (0..100_000u32).map(|i| (i * 7 + i / 300) as u8).collect();
        let tree = vec![
            Node::dir("S", vec![Node::file("Startup-Sequence", b"Echo hello\n".to_vec())]),
            Node::dir("Games", vec![Node::dir("Game", vec![Node::file("Disk.1", big.clone()), Node::file("empty", vec![])])]),
            Node::file("a", vec![1]),
        ];
        let img = build("Work", &tree, 2048).unwrap();
        let (vol, back) = read(&img).unwrap();
        assert_eq!(vol, "Work");
        let root = Node::dir("", back);
        assert_eq!(root.find("Games/Game/Disk.1"), Some(&Node::file("Disk.1", big)));
        assert_eq!(root.find("s/startup-sequence"), Some(&Node::file("Startup-Sequence", b"Echo hello\n".to_vec())));
        assert_eq!(root.find("Games/Game/empty"), Some(&Node::file("empty", vec![])));
    }

    #[test]
    fn checksums_and_bitmap_are_consistent() {
        let tree = vec![Node::file("x", vec![9u8; 3000])];
        let img = build("V", &tree, 1000).unwrap();
        let root = 500usize;
        let sum = |blk: usize| {
            img[blk * BSIZE..(blk + 1) * BSIZE].chunks_exact(4).fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]])))
        };
        assert_eq!(sum(root), 0, "root checksum");
        let bm = get(&img[root * BSIZE..], BSIZE - 196) as usize;
        assert_eq!(bm, 501);
        assert_eq!(sum(bm), 0, "bitmap checksum");
        // Blocks 2.. used by header + 6 data blocks: bits 0..6 clear, bit 7 set (free).
        let first = get(&img[bm * BSIZE..], 4);
        assert_eq!(first & 0x7F, 0);
        assert_ne!(first & 0x80, 0);
    }

    #[test]
    fn disk_full_is_reported() {
        let tree = vec![Node::file("x", vec![0u8; 600_000])];
        assert!(matches!(build("V", &tree, 1000), Err(Error::DiskFull)));
    }
}
