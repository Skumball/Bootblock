//! Compression for snapshots: LZ77 with an optional dictionary, then Huffman coding.
//!
//! The dictionary is data the reader will also have (a game's own files): wherever the
//! snapshot repeats part of it (WHDLoad preloads files into memory, and the hard disk
//! holds them), only a reference is stored.

/// Shortest match worth a reference.
const MIN_MATCH: usize = 6;
const HASH_BITS: u32 = 20;
/// Granularity of the record of which parts of the dictionary were used.
pub const USED_CHUNK: usize = 4096;

fn hash(b: &[u8]) -> usize {
    let v = u64::from_le_bytes(b[..8].try_into().unwrap()) & 0xFFFF_FFFF_FFFF;
    (v.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - HASH_BITS)) as usize
}

fn put_varint(out: &mut Vec<u8>, mut v: usize) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(data: &[u8], pos: &mut usize) -> Option<usize> {
    let mut v = 0usize;
    for shift in (0..64).step_by(7) {
        let b = *data.get(*pos)?;
        *pos += 1;
        v |= ((b & 0x7F) as usize) << shift;
        if b < 0x80 {
            return Some(v);
        }
    }
    None
}

/// LZ77 pass: a stream of (literals, match) records over `dict` followed by `data`.
/// Record: varint literal count, the literals, varint distance (0 = end), varint
/// match length - MIN_MATCH.
/// `used` gets a flag per USED_CHUNK bytes of `dict`: whether any match copied from it.
fn lz(data: &[u8], dict: &[u8], used: &mut Vec<bool>) -> Vec<u8> {
    used.clear();
    used.resize(dict.len().div_ceil(USED_CHUNK), false);
    let mark = |from: usize, len: usize, used: &mut Vec<bool>| {
        if from < dict.len() {
            let last = (from + len).min(dict.len()) - 1;
            for c in from / USED_CHUNK..=last / USED_CHUNK {
                used[c] = true;
            }
        }
    };
    let mut buf = Vec::with_capacity(dict.len() + data.len() + 8);
    buf.extend_from_slice(dict);
    buf.extend_from_slice(data);
    let start = dict.len();
    let end = buf.len();
    let mut table = vec![u32::MAX; 1 << HASH_BITS];
    let mut i = 0;
    while i + 8 <= start {
        table[hash(&buf[i..])] = i as u32;
        i += 1;
    }
    let mut out = Vec::with_capacity(data.len() / 3);
    let mut lit_from = start;
    let mut i = start;
    let mut misses = 0usize;
    while i + 8 <= end {
        let h = hash(&buf[i..]);
        let cand = table[h];
        table[h] = i as u32;
        let mut len = 0;
        if cand != u32::MAX {
            let c = cand as usize;
            while i + len < end && buf[c + len] == buf[i + len] {
                len += 1;
            }
        }
        // A run of one byte value: the previous byte is the best match.
        if len < MIN_MATCH && i > 0 && buf[i - 1] == buf[i] {
            let mut l = 0;
            while i + l < end && buf[i - 1 + l] == buf[i + l] {
                l += 1;
            }
            if l >= MIN_MATCH {
                len = l;
                mark(i - 1, len, used);
                table[h] = i as u32;
                // Distance 1 below.
                emit(&mut out, &buf[lit_from..i], 1, len);
                i += len;
                lit_from = i;
                misses = 0;
                continue;
            }
        }
        if len >= MIN_MATCH {
            mark(cand as usize, len, used);
            emit(&mut out, &buf[lit_from..i], i - cand as usize, len);
            // Index a few positions inside the match so later data can find it.
            let stop = (i + len).min(end.saturating_sub(8));
            let mut j = i + 1;
            while j < stop {
                table[hash(&buf[j..])] = j as u32;
                j += 7;
            }
            i += len;
            lit_from = i;
            misses = 0;
        } else {
            // Skip ahead faster through data that doesn't repeat.
            misses += 1;
            i += 1 + (misses >> 6);
        }
    }
    put_varint(&mut out, end - lit_from);
    out.extend_from_slice(&buf[lit_from..end]);
    put_varint(&mut out, 0);
    out
}

fn emit(out: &mut Vec<u8>, lits: &[u8], dist: usize, len: usize) {
    put_varint(out, lits.len());
    out.extend_from_slice(lits);
    put_varint(out, dist);
    put_varint(out, len - MIN_MATCH);
}

fn unlz(stream: &[u8], dict: &[u8], max_len: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(dict.len() + max_len.min(1 << 28));
    buf.extend_from_slice(dict);
    let mut pos = 0;
    loop {
        let n = get_varint(stream, &mut pos)?;
        buf.extend_from_slice(stream.get(pos..pos.checked_add(n)?)?);
        pos += n;
        let dist = get_varint(stream, &mut pos)?;
        if dist == 0 {
            break;
        }
        let len = get_varint(stream, &mut pos)? + MIN_MATCH;
        let from = buf.len().checked_sub(dist)?;
        if buf.len() + len - dict.len() > max_len {
            return None;
        }
        for k in 0..len {
            let b = buf[from + k];
            buf.push(b);
        }
    }
    Some(buf.split_off(dict.len()))
}

// ------------------------------------------------------------------ Huffman

const MAX_BITS: u32 = 15;
const BLOCK: usize = 1 << 20;

/// Code lengths (at most MAX_BITS) for the byte frequencies `freq`.
fn code_lengths(freq: &[u64; 256]) -> [u8; 256] {
    let mut scale = 0;
    loop {
        // Build a Huffman tree with frequencies coarsened until the depth fits.
        let f: Vec<u64> = freq.iter().map(|&c| if c == 0 { 0 } else { (c >> scale).max(1) }).collect();
        let mut nodes: Vec<(u64, usize)> = f.iter().enumerate().filter(|(_, &c)| c > 0).map(|(s, &c)| (c, s)).collect();
        let mut len = [0u8; 256];
        if nodes.len() == 1 {
            len[nodes[0].1] = 1;
            return len;
        }
        // parent[] over leaves 0..256 and internal nodes 256..
        let mut parent: Vec<usize> = vec![usize::MAX; 512];
        let mut heap = std::collections::BinaryHeap::new();
        for &(c, s) in &nodes {
            heap.push(std::cmp::Reverse((c, s)));
        }
        let mut next = 256;
        while heap.len() > 1 {
            let std::cmp::Reverse((c1, a)) = heap.pop().unwrap();
            let std::cmp::Reverse((c2, b)) = heap.pop().unwrap();
            parent[a] = next;
            parent[b] = next;
            heap.push(std::cmp::Reverse((c1 + c2, next)));
            next += 1;
        }
        let mut ok = true;
        for &(_, s) in &nodes {
            let mut d = 0;
            let mut n = s;
            while parent[n] != usize::MAX {
                n = parent[n];
                d += 1;
            }
            if d > MAX_BITS {
                ok = false;
            }
            len[s] = d as u8;
        }
        nodes.clear();
        if ok {
            return len;
        }
        scale += 1;
    }
}

/// Canonical codes for the lengths: (code, length) per symbol.
fn canonical(len: &[u8; 256]) -> [(u16, u8); 256] {
    let mut count = [0u16; 16];
    for &l in len {
        if l > 0 {
            count[l as usize] += 1;
        }
    }
    let mut next = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..16 {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    let mut out = [(0u16, 0u8); 256];
    for s in 0..256 {
        let l = len[s] as usize;
        if l > 0 {
            out[s] = (next[l], l as u8);
            next[l] += 1;
        }
    }
    out
}

fn huff_encode(data: &[u8], out: &mut Vec<u8>) {
    put_varint(out, data.len());
    for block in data.chunks(BLOCK) {
        let mut freq = [0u64; 256];
        for &b in block {
            freq[b as usize] += 1;
        }
        let len = code_lengths(&freq);
        for pair in len.chunks(2) {
            out.push(pair[0] | pair[1] << 4);
        }
        let codes = canonical(&len);
        let (mut acc, mut nbits) = (0u64, 0u32);
        for &b in block {
            let (c, l) = codes[b as usize];
            acc = acc << l | c as u64;
            nbits += l as u32;
            while nbits >= 8 {
                nbits -= 8;
                out.push((acc >> nbits) as u8);
            }
        }
        if nbits > 0 {
            out.push((acc << (8 - nbits)) as u8);
        }
    }
}

fn huff_decode(data: &[u8], pos: &mut usize, max_len: usize) -> Option<Vec<u8>> {
    let total = get_varint(data, pos)?;
    if total > max_len {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    while out.len() < total {
        let n = (total - out.len()).min(BLOCK);
        let mut len = [0u8; 256];
        let lens = data.get(*pos..*pos + 128)?;
        *pos += 128;
        for (i, &b) in lens.iter().enumerate() {
            len[2 * i] = b & 15;
            len[2 * i + 1] = b >> 4;
        }
        let codes = canonical(&len);
        // Lookup by the next MAX_BITS bits: (symbol, length).
        let mut table = vec![(0u8, 0u8); 1 << MAX_BITS];
        for (s, &(c, l)) in codes.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let shift = MAX_BITS - l as u32;
            let first = (c as usize) << shift;
            for e in &mut table[first..first + (1 << shift)] {
                *e = (s as u8, l);
            }
        }
        let (mut acc, mut nbits) = (0u64, 0u32);
        for _ in 0..n {
            while nbits < MAX_BITS {
                acc = acc << 8 | *data.get(*pos).unwrap_or(&0) as u64;
                *pos += 1;
                nbits += 8;
            }
            let (s, l) = table[((acc >> (nbits - MAX_BITS)) & ((1 << MAX_BITS) - 1)) as usize];
            if l == 0 {
                return None;
            }
            out.push(s);
            nbits -= l as u32;
        }
        // Give back whole bytes read ahead of this block's end.
        *pos -= (nbits / 8) as usize;
        if *pos > data.len() {
            return None;
        }
    }
    Some(out)
}

/// Compress `data`, which may repeat parts of `dict` (the reader must have the same).
pub fn compress(data: &[u8], dict: &[u8]) -> Vec<u8> {
    compress_tracked(data, dict).0
}

/// As `compress`, also saying which USED_CHUNK-sized parts of `dict` the result needs.
pub fn compress_tracked(data: &[u8], dict: &[u8]) -> (Vec<u8>, Vec<bool>) {
    let mut out = Vec::new();
    let mut used = Vec::new();
    put_varint(&mut out, data.len());
    huff_encode(&lz(data, dict, &mut used), &mut out);
    (out, used)
}

/// Undo `compress`; None if the data is damaged or `dict` isn't the one it was made with
/// (detected by the caller's own checks; here only structure is checked).
pub fn decompress(comp: &[u8], dict: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0;
    let n = get_varint(comp, &mut pos)?;
    if n > 1 << 30 {
        return None;
    }
    let stream = huff_decode(comp, &mut pos, n * 2 + (1 << 20))?;
    let out = unlz(&stream, dict, n)?;
    (out.len() == n).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    #[test]
    fn round_trips() {
        for data in [vec![], vec![7u8], vec![0u8; 100_000], b"abcabcabcabcabcabc hello hello hello".to_vec(), noise(300_000, 1)] {
            let c = compress(&data, &[]);
            assert_eq!(decompress(&c, &[]).unwrap(), data);
        }
        // Text-like data shrinks.
        let text: Vec<u8> = (0..20000).flat_map(|i| format!("line {} of the file\n", i % 97).into_bytes()).collect();
        let c = compress(&text, &[]);
        assert!(c.len() < text.len() / 5, "{} of {}", c.len(), text.len());
        assert_eq!(decompress(&c, &[]).unwrap(), text);
    }

    #[test]
    fn the_dictionary_makes_copies_of_it_nearly_free() {
        let dict = noise(1_000_000, 2);
        let mut data = vec![0u8; 2_000_000];
        data[100_000..600_000].copy_from_slice(&dict[300_000..800_000]);
        data[1_000_000..1_000_100].copy_from_slice(&noise(100, 3));
        let c = compress(&data, &dict);
        assert!(c.len() < 2_000, "{}", c.len());
        assert_eq!(decompress(&c, &dict).unwrap(), data);
        // Only the part copied is recorded as needed.
        let (_, used) = compress_tracked(&data, &dict);
        assert!(!used[0] && used[300_000 / USED_CHUNK + 1] && !used[900_000 / USED_CHUNK]);
        // Without it, the copy costs its full size.
        assert!(compress(&data, &[]).len() > 400_000);
        // Damage is caught, not a panic.
        let mut bad = c.clone();
        bad.truncate(c.len() / 2);
        let _ = decompress(&bad, &dict);
    }
}
