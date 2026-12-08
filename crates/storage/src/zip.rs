//! Reading .zip archives (stored and deflated members): floppy images are usually passed
//! around zipped, one .adf per archive.

/// A member of a zip archive.
pub struct Member {
    pub name: String,
    pub data: Vec<u8>,
}

fn le16(d: &[u8], o: usize) -> Option<u32> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?) as u32)
}

fn le32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

/// The files in a zip archive (directories left out), from its central directory.
pub fn read(zip: &[u8]) -> Result<Vec<Member>, String> {
    // End of central directory: the last "PK\5\6" (a comment may follow it).
    let eocd = (0..zip.len().saturating_sub(21)).rev().take(65536 + 22).find(|&i| zip[i..].starts_with(b"PK\x05\x06")).ok_or("not a zip archive")?;
    let bad = || "damaged zip archive".to_string();
    let count = le16(zip, eocd + 10).ok_or_else(bad)? as usize;
    let mut at = le32(zip, eocd + 16).ok_or_else(bad)? as usize;
    let mut out = Vec::new();
    for _ in 0..count {
        if le32(zip, at) != Some(0x0201_4B50) {
            return Err(bad());
        }
        let method = le16(zip, at + 10).ok_or_else(bad)?;
        let csize = le32(zip, at + 20).ok_or_else(bad)? as usize;
        let usize_ = le32(zip, at + 24).ok_or_else(bad)? as usize;
        let nlen = le16(zip, at + 28).ok_or_else(bad)? as usize;
        let xlen = le16(zip, at + 30).ok_or_else(bad)? as usize;
        let clen = le16(zip, at + 32).ok_or_else(bad)? as usize;
        let local = le32(zip, at + 42).ok_or_else(bad)? as usize;
        let name = String::from_utf8_lossy(zip.get(at + 46..at + 46 + nlen).ok_or_else(bad)?).into_owned();
        at += 46 + nlen + xlen + clen;
        if name.ends_with('/') {
            continue;
        }
        if le32(zip, local) != Some(0x0403_4B50) {
            return Err(bad());
        }
        let start = local + 30 + le16(zip, local + 26).ok_or_else(bad)? as usize + le16(zip, local + 28).ok_or_else(bad)? as usize;
        let raw = zip.get(start..start + csize).ok_or_else(bad)?;
        let data = match method {
            0 => raw.to_vec(),
            8 => inflate(raw, usize_)?,
            m => return Err(format!("{name}: unsupported zip compression (method {m})")),
        };
        if data.len() != usize_ {
            return Err(bad());
        }
        out.push(Member { name, data });
    }
    Ok(out)
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u32,
    nbits: u32,
}

impl Bits<'_> {
    fn need(&mut self, n: u32) -> Result<(), String> {
        while self.nbits < n {
            let b = *self.d.get(self.pos).ok_or("deflate data is cut short")?;
            self.pos += 1;
            self.bit |= (b as u32) << self.nbits;
            self.nbits += 8;
        }
        Ok(())
    }

    fn get(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.need(n)?;
        let v = self.bit & ((1 << n) - 1);
        self.bit >>= n;
        self.nbits -= n;
        Ok(v)
    }
}

/// A canonical Huffman code: symbols ordered by code length.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + counts[i - 1];
        }
        let mut symbols = vec![0; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Huffman { counts, symbols }
    }

    fn decode(&self, b: &mut Bits) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.get(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return self.symbols.get((index + code - first) as usize).copied().ok_or_else(|| "bad deflate code".into());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("bad deflate code".into())
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Raw deflate (RFC 1951) data, expected to unpack to about `size_hint` bytes.
pub fn inflate(data: &[u8], size_hint: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(size_hint);
    let mut b = Bits { d: data, pos: 0, bit: 0, nbits: 0 };
    loop {
        let last = b.get(1)?;
        match b.get(2)? {
            0 => {
                b.bit = 0;
                b.nbits = 0;
                let len = le16(data, b.pos).ok_or("deflate data is cut short")? as usize;
                b.pos += 4;
                out.extend_from_slice(data.get(b.pos..b.pos + len).ok_or("deflate data is cut short")?);
                b.pos += len;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                block(&mut b, &mut out, &Huffman::new(&l), &Huffman::new(&[5; 30]))?;
            }
            2 => {
                let hlit = b.get(5)? as usize + 257;
                let hdist = b.get(5)? as usize + 1;
                let hclen = b.get(4)? as usize + 4;
                const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                let mut cl = [0u8; 19];
                for &o in &ORDER[..hclen] {
                    cl[o] = b.get(3)? as u8;
                }
                let clh = Huffman::new(&cl);
                let mut lens = Vec::with_capacity(hlit + hdist);
                while lens.len() < hlit + hdist {
                    let (v, n) = match clh.decode(&mut b)? {
                        s @ 0..=15 => (s as u8, 1),
                        16 => (*lens.last().ok_or("bad deflate lengths")?, 3 + b.get(2)?),
                        17 => (0, 3 + b.get(3)?),
                        _ => (0, 11 + b.get(7)?),
                    };
                    lens.extend(std::iter::repeat(v).take(n as usize));
                }
                if lens.len() != hlit + hdist {
                    return Err("bad deflate lengths".into());
                }
                block(&mut b, &mut out, &Huffman::new(&lens[..hlit]), &Huffman::new(&lens[hlit..]))?;
            }
            _ => return Err("bad deflate block".into()),
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

fn block(b: &mut Bits, out: &mut Vec<u8>, lit: &Huffman, dist: &Huffman) -> Result<(), String> {
    loop {
        let s = lit.decode(b)? as usize;
        if s < 256 {
            out.push(s as u8);
        } else if s == 256 {
            return Ok(());
        } else {
            let i = s - 257;
            if i >= 29 {
                return Err("bad deflate length".into());
            }
            let len = LEN_BASE[i] as usize + b.get(LEN_EXTRA[i] as u32)? as usize;
            let d = dist.decode(b)? as usize;
            if d >= 30 {
                return Err("bad deflate distance".into());
            }
            let back = DIST_BASE[d] as usize + b.get(DIST_EXTRA[d] as u32)? as usize;
            if back > out.len() {
                return Err("bad deflate distance".into());
            }
            let from = out.len() - back;
            for k in 0..len {
                out.push(out[from + k]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_and_fixed_blocks() {
        // "hello hello hello" with fixed Huffman codes (from zlib, raw).
        let fixed = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00];
        assert_eq!(inflate(&fixed, 0).unwrap(), b"hello hello hello");
        // A stored block.
        let stored = [0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        assert_eq!(inflate(&stored, 0).unwrap(), b"abc");
    }
}
