//! Snapshot (save state) encoding.
//!
//! Each part of the machine writes its state with [`Snap::save`] and reads it back in
//! place with [`Snap::load`], field by field in a fixed order, so a snapshot is a plain
//! byte stream with no names in it. Loading in place means a part can leave out what
//! isn't state (lookup tables, logs, scratch buffers): those keep their current values.
//! [`pack`] and [`unpack`] shrink the stream (memory is mostly runs of one byte).

pub mod lz;

use std::collections::{BTreeSet, VecDeque};

/// Why a snapshot couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// A snapshot being written.
#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// A section marker, checked on reading: a mismatch means the parts are out of step
    /// (or the snapshot is from a different version), not silently wrong state.
    pub fn tag(&mut self, t: &[u8; 4]) {
        self.bytes(t);
    }

    pub fn put<T: Snap + ?Sized>(&mut self, v: &T) {
        v.save(self);
    }
}

/// A snapshot being read.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len()).ok_or_else(|| Error("snapshot is cut short".into()))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    pub fn tag(&mut self, t: &[u8; 4]) -> Result<()> {
        let got = self.bytes(4)?;
        if got != t {
            return Err(Error(format!("snapshot doesn't match this version (expected {}, found {:?})", String::from_utf8_lossy(t), got)));
        }
        Ok(())
    }

    pub fn get<T: Snap + ?Sized>(&mut self, v: &mut T) -> Result<()> {
        v.load(self)
    }

    /// A length, checked against what is left so a damaged file can't ask for gigabytes.
    pub fn len(&mut self) -> Result<usize> {
        let mut n = 0u64;
        n.load(self)?;
        if n as usize > self.buf.len() - self.pos + (1 << 20) && n > 1 << 26 {
            return Err(Error("snapshot is damaged (impossible length)".into()));
        }
        Ok(n as usize)
    }

    pub fn at_end(&self) -> bool {
        self.pos == self.buf.len()
    }
}

/// State that goes into a snapshot.
pub trait Snap {
    fn save(&self, w: &mut Writer);
    fn load(&mut self, r: &mut Reader) -> Result<()>;
}

macro_rules! num {
    ($($t:ty),*) => {$(
        impl Snap for $t {
            fn save(&self, w: &mut Writer) {
                w.bytes(&self.to_le_bytes());
            }
            fn load(&mut self, r: &mut Reader) -> Result<()> {
                *self = <$t>::from_le_bytes(r.bytes(std::mem::size_of::<$t>())?.try_into().unwrap());
                Ok(())
            }
        }
    )*};
}
num!(u8, u16, u32, u64, i8, i16, i32, i64, f64);

impl Snap for usize {
    fn save(&self, w: &mut Writer) {
        (*self as u64).save(w);
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        let mut v = 0u64;
        v.load(r)?;
        *self = v as usize;
        Ok(())
    }
}

impl Snap for bool {
    fn save(&self, w: &mut Writer) {
        w.bytes(&[*self as u8]);
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        *self = r.bytes(1)?[0] != 0;
        Ok(())
    }
}

impl<T: Snap, const N: usize> Snap for [T; N] {
    fn save(&self, w: &mut Writer) {
        for v in self {
            v.save(w);
        }
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        for v in self {
            v.load(r)?;
        }
        Ok(())
    }
}

impl<T: Snap + Default> Snap for Vec<T> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for v in self {
            v.save(w);
        }
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        let n = r.len()?;
        self.clear();
        self.resize_with(n, T::default);
        for v in self.iter_mut() {
            v.load(r)?;
        }
        Ok(())
    }
}

/// Bytes, written in one piece (memory, disk images).
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct Bytes;

impl Bytes {
    pub fn save(v: &[u8], w: &mut Writer) {
        v.len().save(w);
        w.bytes(v);
    }

    /// Into a buffer of any length (replaced).
    pub fn load(v: &mut Vec<u8>, r: &mut Reader) -> Result<()> {
        let n = r.len()?;
        v.clear();
        v.extend_from_slice(r.bytes(n)?);
        Ok(())
    }

    /// Into a buffer whose length is fixed (RAM): the snapshot must have the same length.
    pub fn load_exact(v: &mut [u8], r: &mut Reader) -> Result<()> {
        let n = r.len()?;
        if n != v.len() {
            return Err(Error(format!("snapshot memory size {n} doesn't match {}", v.len())));
        }
        v.copy_from_slice(r.bytes(n)?);
        Ok(())
    }
}

impl<T: Snap + Default> Snap for Option<T> {
    fn save(&self, w: &mut Writer) {
        match self {
            None => false.save(w),
            Some(v) => {
                true.save(w);
                v.save(w);
            }
        }
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        let mut some = false;
        some.load(r)?;
        if some {
            let mut v = T::default();
            v.load(r)?;
            *self = Some(v);
        } else {
            *self = None;
        }
        Ok(())
    }
}

impl<T: Snap + Default> Snap for VecDeque<T> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for v in self {
            v.save(w);
        }
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        let n = r.len()?;
        self.clear();
        for _ in 0..n {
            let mut v = T::default();
            v.load(r)?;
            self.push_back(v);
        }
        Ok(())
    }
}

impl<T: Snap + Default + Ord> Snap for BTreeSet<T> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for v in self {
            v.save(w);
        }
    }
    fn load(&mut self, r: &mut Reader) -> Result<()> {
        let n = r.len()?;
        self.clear();
        for _ in 0..n {
            let mut v = T::default();
            v.load(r)?;
            self.insert(v);
        }
        Ok(())
    }
}

macro_rules! tuple {
    ($($n:tt $t:ident),*) => {
        impl<$($t: Snap),*> Snap for ($($t,)*) {
            fn save(&self, w: &mut Writer) {
                $(self.$n.save(w);)*
            }
            fn load(&mut self, r: &mut Reader) -> Result<()> {
                $(self.$n.load(r)?;)*
                Ok(())
            }
        }
    };
}
tuple!(0 A, 1 B);
tuple!(0 A, 1 B, 2 C);
tuple!(0 A, 1 B, 2 C, 3 D);
tuple!(0 A, 1 B, 2 C, 3 D, 4 E);
tuple!(0 A, 1 B, 2 C, 3 D, 4 E, 5 F);

/// `impl Snap` for a struct by listing the fields that are its state, in order. Fields
/// left out keep their values on loading.
#[macro_export]
macro_rules! fields {
    ($t:ty { $($f:ident),* $(,)? }) => {
        impl $crate::Snap for $t {
            fn save(&self, w: &mut $crate::Writer) {
                $($crate::Snap::save(&self.$f, w);)*
            }
            fn load(&mut self, r: &mut $crate::Reader) -> $crate::Result<()> {
                $($crate::Snap::load(&mut self.$f, r)?;)*
                Ok(())
            }
        }
    };
}

/// Shrink a snapshot: runs of 16 or more equal bytes are stored once. Format: chunks,
/// each a u32 header; the top bit set means a run of (header & 0x7FFF_FFFF) copies of
/// the next byte, else that many literal bytes follow.
pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 4);
    let mut lit_start = 0;
    let mut i = 0;
    let flush_lit = |out: &mut Vec<u8>, from: usize, to: usize| {
        if to > from {
            out.extend_from_slice(&((to - from) as u32).to_le_bytes());
            out.extend_from_slice(&data[from..to]);
        }
    };
    while i < data.len() {
        let b = data[i];
        let mut j = i + 1;
        while j < data.len() && data[j] == b && j - i < 0x7FFF_FFFF {
            j += 1;
        }
        if j - i >= 16 {
            flush_lit(&mut out, lit_start, i);
            out.extend_from_slice(&((j - i) as u32 | 0x8000_0000).to_le_bytes());
            out.push(b);
            lit_start = j;
        }
        i = j;
    }
    flush_lit(&mut out, lit_start, data.len());
    out
}

pub fn unpack(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 2);
    let mut i = 0;
    let bad = || Error("snapshot is damaged".into());
    while i < data.len() {
        let h = u32::from_le_bytes(data.get(i..i + 4).ok_or_else(bad)?.try_into().unwrap());
        i += 4;
        let n = (h & 0x7FFF_FFFF) as usize;
        if out.len() + n > 1 << 30 {
            return Err(bad());
        }
        if h & 0x8000_0000 != 0 {
            let b = *data.get(i).ok_or_else(bad)?;
            i += 1;
            out.resize(out.len() + n, b);
        } else {
            out.extend_from_slice(data.get(i..i + n).ok_or_else(bad)?);
            i += n;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default, Debug, PartialEq)]
    struct S {
        a: u32,
        b: bool,
        c: [u16; 3],
        d: Vec<u8>,
        e: Option<(u64, i8)>,
        skip: u32,
    }
    fields!(S { a, b, c, d, e });

    #[test]
    fn round_trip() {
        let s = S { a: 7, b: true, c: [1, 2, 3], d: vec![9, 8], e: Some((5, -1)), skip: 99 };
        let mut w = Writer::default();
        w.put(&s);
        let mut t = S { skip: 42, ..Default::default() };
        let mut r = Reader::new(&w.buf);
        r.get(&mut t).unwrap();
        assert!(r.at_end());
        assert_eq!(t, S { skip: 42, ..s });
        // Cut short: an error, not a panic.
        let mut r = Reader::new(&w.buf[..5]);
        assert!(r.get(&mut t).is_err());
    }

    #[test]
    fn pack_round_trip() {
        let mut data = vec![0u8; 100_000];
        data[500..520].copy_from_slice(&[7; 20]);
        data[90_000] = 1;
        data.extend_from_slice(b"some literal text");
        let p = pack(&data);
        assert!(p.len() < 200, "{}", p.len());
        assert_eq!(unpack(&p).unwrap(), data);
        assert_eq!(unpack(&pack(&[])).unwrap(), Vec::<u8>::new());
        assert!(unpack(&[1, 0, 0]).is_err());
    }
}
