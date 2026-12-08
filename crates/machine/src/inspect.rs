//! Read AmigaOS structures out of emulated memory (diagnostics only, no side effects).

use crate::AmigaBus;

pub struct MemRegion {
    pub header: u32,
    pub name: String,
    pub attributes: u16,
    pub lower: u32,
    pub upper: u32,
    pub free: u32,
}

pub struct Library {
    pub base: u32,
    pub name: String,
    pub version: u16,
    pub revision: u16,
}

fn peek16(bus: &AmigaBus, a: u32) -> u16 {
    (bus.peek32(a) >> 16) as u16
}

/// NUL-terminated string, at most 40 characters.
pub fn string(bus: &AmigaBus, mut a: u32) -> String {
    let mut s = String::new();
    if a == 0 {
        return "(null)".into();
    }
    for _ in 0..40 {
        match bus.peek8(a) {
            Some(0) => break,
            Some(c) if (0x20..0x7F).contains(&c) => s.push(c as char),
            Some(_) => s.push('?'),
            None => return format!("(unreadable at {a:08X})"),
        }
        a = a.wrapping_add(1);
    }
    s
}

/// ExecBase from AbsExecBase ($4), if it looks valid (complement check at offset $26).
pub fn exec_base(bus: &AmigaBus) -> Option<u32> {
    let eb = bus.peek32(4);
    if eb == 0 || eb & 1 != 0 {
        return None;
    }
    let check = bus.peek32(eb + 0x26);
    if check == !eb { Some(eb) } else { None }
}

/// Walk an Exec List starting at `list` (lh_Head), at most `max` nodes.
fn nodes(bus: &AmigaBus, list: u32, max: usize) -> Vec<u32> {
    let mut out = Vec::new();
    let mut n = bus.peek32(list);
    while n != 0 && out.len() < max {
        let succ = bus.peek32(n);
        if succ == 0 {
            break; // reached the list's tail node
        }
        out.push(n);
        n = succ;
    }
    out
}

pub fn mem_list(bus: &AmigaBus, eb: u32) -> Vec<MemRegion> {
    nodes(bus, eb + 0x142, 32)
        .into_iter()
        .map(|h| MemRegion {
            header: h,
            name: string(bus, bus.peek32(h + 10)),
            attributes: peek16(bus, h + 14),
            lower: bus.peek32(h + 20),
            upper: bus.peek32(h + 24),
            free: bus.peek32(h + 28),
        })
        .collect()
}

pub fn lib_list(bus: &AmigaBus, eb: u32) -> Vec<Library> {
    nodes(bus, eb + 0x17A, 64)
        .into_iter()
        .map(|l| Library {
            base: l,
            name: string(bus, bus.peek32(l + 10)),
            version: peek16(bus, l + 20),
            revision: peek16(bus, l + 22),
        })
        .collect()
}

pub fn attr_names(a: u16) -> String {
    let mut v = Vec::new();
    if a & 2 != 0 { v.push("CHIP"); }
    if a & 4 != 0 { v.push("FAST"); }
    if a & 1 != 0 { v.push("PUBLIC"); }
    if a & 0x400 != 0 { v.push("KICK"); }
    if a & 0x800 != 0 { v.push("24BITDMA"); }
    v.join("|")
}

pub struct Task {
    pub tcb: u32,
    pub name: String,
    pub pri: i8,
    pub state: u8,
    pub sig_wait: u32,
    pub sig_recvd: u32,
    pub sp: u32,
}

/// Named nodes of an exec list (devices, resources, ports...).
pub fn named_list(bus: &AmigaBus, list: u32) -> Vec<(u32, String)> {
    nodes(bus, list, 64).into_iter().map(|n| (n, string(bus, bus.peek32(n + 10)))).collect()
}

fn task(bus: &AmigaBus, t: u32) -> Task {
    Task {
        tcb: t,
        name: string(bus, bus.peek32(t + 10)),
        pri: bus.peek8(t + 9).unwrap_or(0) as i8,
        state: bus.peek8(t + 15).unwrap_or(0),
        sig_wait: bus.peek32(t + 22),
        sig_recvd: bus.peek32(t + 26),
        sp: bus.peek32(t + 54),
    }
}

/// (running task, ready tasks, waiting tasks)
pub fn tasks(bus: &AmigaBus, eb: u32) -> (Option<Task>, Vec<Task>, Vec<Task>) {
    let running = bus.peek32(eb + 0x114);
    let run = if running != 0 { Some(task(bus, running)) } else { None };
    let ready = nodes(bus, eb + 0x196, 64).into_iter().map(|t| task(bus, t)).collect();
    let wait = nodes(bus, eb + 0x1A4, 64).into_iter().map(|t| task(bus, t)).collect();
    (run, ready, wait)
}
