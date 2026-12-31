//! Putting in the disk a game asks for.
//!
//! A game on several floppies that uses AmigaOS to load asks for the next disk by its
//! volume name: opening "CaptiveII_Disk2:data" with another disk in makes DOS ask for
//! it. That request goes through dos.library's ErrorReport (even when the game has
//! turned DOS's requesters off and shows its own message), and DOS's or the game's
//! requester through intuition.library. The machine watches for the CPU reaching these
//! functions, reads what is asked for from their arguments, and swaps the disk in (see
//! `floppies::wanted_disk`); DOS sees the new disk and carries on, closing its
//! requester by itself. Nothing in the guest is changed.
//!
//! A file asked for without a disk's name ("Game", "LIBS:x.library") normally says
//! nothing about disks. But when a person has just swapped disks and the file is needed
//! from another (see `floppies::disk_needed`), a plain "file not found" would end the
//! game's start-up. That disk goes in, and the call waits at its first instruction until
//! the system has seen the change (see `Machine::disk_wanted`): it can have missed it
//! altogether while a game or an intro had the machine to itself.

use crate::inspect;
use crate::AmigaBus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// dos ErrorReport(code D1, type D2, arg1 D3, device D4).
    ErrorReport,
    /// A dos function given a path in D1 (Open, Lock, LoadSeg, GetDeviceProc...): a path
    /// on one of the game's volumes ("CaptiveII_Disk2:data") asks for that disk.
    DosPath,
    /// intuition EasyRequestArgs / BuildEasyRequestArgs (easyStruct A1, args A3).
    EasyRequest,
    /// intuition AutoRequest / BuildSysRequest (body IntuiText A1).
    AutoRequest,
}

/// The library functions watched: (library, LVO offset, kind).
const WATCHED: [(&str, u32, Kind); 12] = [
    ("dos.library", 480, Kind::ErrorReport),
    ("dos.library", 30, Kind::DosPath),
    ("dos.library", 84, Kind::DosPath),
    ("dos.library", 150, Kind::DosPath),
    ("dos.library", 174, Kind::DosPath),
    ("dos.library", 642, Kind::DosPath),
    ("dos.library", 708, Kind::DosPath),
    ("dos.library", 756, Kind::DosPath),
    ("intuition.library", 588, Kind::EasyRequest),
    ("intuition.library", 594, Kind::EasyRequest),
    ("intuition.library", 348, Kind::AutoRequest),
    ("intuition.library", 360, Kind::AutoRequest),
];

#[derive(Clone, Debug, Default)]
pub struct Hooks {
    /// Entry points found so far: (address, kind).
    pub pcs: Vec<(u32, Kind)>,
    /// Which of WATCHED have been found.
    found: [bool; 12],
    /// Where dos Open is.
    open: u32,
}

impl Hooks {
    /// Whether dos Open is at `pc`.
    pub fn is_open(&self, pc: u32) -> bool {
        self.open == pc
    }

    /// Look for the functions not found yet (the libraries open as the system starts).
    pub fn resolve(&mut self, bus: &AmigaBus) {
        if self.found.iter().all(|&f| f) {
            return;
        }
        let Some(eb) = inspect::exec_base(bus) else { return };
        let libs = inspect::lib_list(bus, eb);
        for (i, &(name, lvo, kind)) in WATCHED.iter().enumerate() {
            if self.found[i] {
                continue;
            }
            let Some(l) = libs.iter().find(|l| l.name == name) else { continue };
            // The jump table entry: JMP abs.l.
            let at = l.base.wrapping_sub(lvo);
            if bus.peek32(at) >> 16 != 0x4EF9 {
                continue;
            }
            let target = (bus.peek32(at) << 16) | (bus.peek32(at + 4) >> 16);
            self.found[i] = true;
            if (name, lvo) == ("dos.library", 30) {
                self.open = target;
            }
            if target != 0 && target & 1 == 0 && !self.pcs.iter().any(|&(p, _)| p == target) {
                self.pcs.push((target, kind));
            }
        }
    }
}

/// What the function the CPU has reached asks for, as text (None: nothing to go by).
pub fn request_text(kind: Kind, d: &[u32; 8], a: &[u32; 8], bus: &AmigaBus) -> Option<String> {
    match kind {
        Kind::ErrorReport => {
            // ERROR_DEVICE_NOT_MOUNTED: a volume that isn't in a drive.
            const NOT_MOUNTED: u32 = 218;
            if d[1] != NOT_MOUNTED {
                return None;
            }
            let name = match d[2] {
                // REPORT_INSERT: arg1 is the volume's name (BSTR).
                4 => bstr(bus, d[3]),
                // REPORT_VOLUME: arg1 is its DosList entry; REPORT_LOCK: a lock on it.
                3 => bstr(bus, bus.peek32((d[3] << 2) + 40)),
                2 => {
                    let vol = bus.peek32((d[3] << 2) + 16);
                    bstr(bus, bus.peek32((vol << 2) + 40))
                }
                _ => return None,
            };
            (!name.is_empty()).then_some(name)
        }
        Kind::DosPath => {
            let path = cstr(bus, d[1], 256);
            let (volume, _) = path.split_once(':')?;
            (!volume.is_empty()).then(|| format!("{volume}:"))
        }
        Kind::EasyRequest => {
            let es = a[1];
            if es == 0 || es & 1 != 0 {
                return None;
            }
            let fmt = cstr(bus, bus.peek32(es + 12), 256);
            Some(format(bus, &fmt, a[3]))
        }
        Kind::AutoRequest => {
            let mut it = a[1];
            let mut out = String::new();
            for _ in 0..16 {
                if it == 0 || it & 1 != 0 {
                    break;
                }
                out.push_str(&cstr(bus, bus.peek32(it + 12), 128));
                out.push('\n');
                it = bus.peek32(it + 16);
            }
            (!out.is_empty()).then_some(out)
        }
    }
}

pub fn cstr(bus: &AmigaBus, mut a: u32, max: usize) -> String {
    let mut s = String::new();
    if a == 0 {
        return s;
    }
    for _ in 0..max {
        match bus.peek8(a) {
            Some(0) | None => break,
            Some(c) => s.push(c as char),
        }
        a = a.wrapping_add(1);
    }
    s
}

/// A BCPL string at BPTR `b`: a length byte, then the characters.
fn bstr(bus: &AmigaBus, b: u32) -> String {
    let a = b << 2;
    if b == 0 {
        return String::new();
    }
    let n = bus.peek8(a).unwrap_or(0) as usize;
    (1..=n).filter_map(|i| bus.peek8(a + i as u32)).map(|c| c as char).collect()
}

/// exec's RawDoFmt formatting of `fmt` with the arguments at `args` (words unless the
/// conversion has an 'l'; %s a string, %b a BCPL string).
fn format(bus: &AmigaBus, fmt: &str, mut args: u32) -> String {
    let mut out = String::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        while chars.peek().is_some_and(|c| matches!(c, '-' | '0'..='9' | '.')) {
            chars.next();
        }
        let long = chars.peek() == Some(&'l');
        if long {
            chars.next();
        }
        let mut arg = |long: bool| {
            let v = if long { bus.peek32(args) } else { bus.peek32(args) >> 16 };
            args = args.wrapping_add(if long { 4 } else { 2 });
            v
        };
        match chars.next() {
            Some('s') => out.push_str(&cstr(bus, arg(true), 128)),
            Some('b') => out.push_str(&bstr(bus, arg(true))),
            Some('d' | 'u' | 'x' | 'X' | 'c') => out.push_str(&arg(long).to_string()),
            Some('%') => out.push('%'),
            _ => {}
        }
    }
    out
}
