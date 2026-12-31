//! The A1200's internal floppy drive (DF0:) and Paula's disk DMA.
//!
//! The drive holds one of a game's floppy images (.adf: 80 cylinders x 2 sides x 11
//! sectors of 512 bytes) at a time. Its tracks are shown to the disk DMA as the
//! AmigaDOS MFM stream a real disk gives (sync words, odd/even encoded headers,
//! checksums and a gap), so trackdisk.device and games' own loaders read them as they
//! would a real disk. Tracks written back are decoded into the image.
//!
//! Loading is turbo: a disk transfer completes at the end of the line it was started
//! on rather than over the 200 ms a real revolution takes, and stepping and the motor
//! need no settling time. The index pulse still comes once per revolution.
//!
//! DF1:-DF3: are absent (all lines inactive, which reads as drive ID $FFFFFFFF).

/// CIA-A port A inputs driven by the selected drive (active low).
const RDY: u8 = 0x20;
const TRK0: u8 = 0x10;
const WPRO: u8 = 0x08;
const CHNG: u8 = 0x04;
const DRIVE_LINES: u8 = RDY | TRK0 | WPRO | CHNG;

pub const SECTORS: usize = 11;
pub const CYLINDERS: usize = 80;
pub const ADF_SIZE: usize = CYLINDERS * 2 * SECTORS * 512;
/// MFM words in one revolution (100,000 bit cells of 2 us at 300 rpm).
pub const TRACK_WORDS: usize = 6250;
/// Words in one encoded sector.
const SECTOR_WORDS: usize = 544;
/// Lines per revolution (200 ms).
const REVOLUTION_LINES: u32 = 3125;
pub const SYNC: u16 = 0x4489;

/// One floppy image of the game.
#[derive(Clone, Debug, Default)]
pub struct Disk {
    /// Volume name (from the root block) or the file's name.
    pub name: String,
    pub data: Vec<u8>,
    /// Written to since it was inserted (to be saved).
    pub dirty: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Dma {
    ptr: u32,
    words: u32,
    write: bool,
    /// Wait for the sync word first (ADKCON WORDSYNC).
    sync: bool,
}

/// A person's disk swap.
#[derive(Clone, Debug)]
pub struct ByHand {
    /// The disk that was in before.
    pub before: Option<usize>,
    /// The files on each disk (see `floppies::file_lists`).
    pub files: Vec<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct Floppy {
    cylinder: u8,
    motor: bool,
    selected: bool,
    last_prb: u8,
    /// Head 1 (upper) selected.
    upper: bool,
    /// Disk-change latch: set while no disk is in, cleared by a step with one in.
    changed: bool,
    pub disks: Vec<Disk>,
    pub inserted: Option<usize>,
    /// DSKLEN as last written (the transfer starts on the second write with bit 15 set).
    dsklen: u16,
    /// A transfer armed by DSKLEN: done at the end of the line (turbo).
    dma: Option<Dma>,
    /// Position in the track's revolution, in words.
    pos: u32,
    /// Lines until the next index pulse.
    index_in: u32,
    /// Lines a removed disk stays out before the next goes in (see `insert`).
    swap_in: u32,
    swap_to: Option<usize>,
    /// Disk swaps made (for the frontend to show).
    pub swaps: u32,
    /// From when a person swaps disks until the game is seen to use a file on the one they
    /// put in (see `insert_by_hand`).
    pub by_hand: Option<ByHand>,
    /// A disk a person has picked, waiting for the game to finish loading, and the lines it
    /// has waited.
    hand_next: Option<(usize, u32)>,
    /// The track last read, and the lines since a transfer moved on to another.
    last_track: Option<u8>,
    still: u32,
    /// The disk a person put in that turned out to be the wrong one: put in again, it stays.
    overruled: Option<usize>,
    /// Lines since the drive was last busy: a transfer, or a change the system hasn't seen.
    quiet: u32,
    /// The disk that is in needs no more waiting for (see `settled`).
    seen: bool,
}

impl Default for Floppy {
    fn default() -> Self {
        Floppy {
            cylinder: 0,
            motor: false,
            selected: false,
            last_prb: 0xFF,
            upper: false,
            changed: true,
            disks: Vec::new(),
            inserted: None,
            dsklen: 0,
            dma: None,
            pos: 0,
            index_in: REVOLUTION_LINES,
            swap_in: 0,
            swap_to: None,
            swaps: 0,
            by_hand: None,
            hand_next: None,
            last_track: None,
            still: 0,
            overruled: None,
            quiet: 0,
            seen: false,
        }
    }
}

/// What the end of a line asks of the bus.
#[derive(Default)]
pub struct LineResult {
    /// Index pulse: CIA-B FLAG.
    pub index: bool,
    /// Transfer finished: INTREQ DSKBLK.
    pub done: bool,
    /// The sync word went by: INTREQ DSKSYN.
    pub sync: bool,
}

impl Floppy {
    /// Back to power-on state; the disks stay (a reset doesn't eject them).
    pub fn reset(&mut self) {
        let disks = std::mem::take(&mut self.disks);
        let inserted = self.inserted;
        let swaps = self.swaps;
        *self = Floppy { disks, inserted, swaps, changed: inserted.is_none(), ..Default::default() };
    }

    /// Give the drive the game's disks, the first one in.
    pub fn load(&mut self, disks: Vec<Disk>) {
        self.inserted = (!disks.is_empty()).then_some(0);
        self.changed = disks.is_empty();
        self.disks = disks;
    }

    /// Put disk `i` in (taking out the one in). The drive is left empty for a moment, as
    /// a person swapping disks would, so the system sees the change.
    pub fn insert(&mut self, i: usize) {
        if i >= self.disks.len() || self.inserted == Some(i) || self.swap_to == Some(i) {
            return;
        }
        if std::env::var_os("AMIGA_DISK_TRACE").is_some() {
            eprintln!("DISK swap {:?} -> {i}", self.inserted);
        }
        self.inserted = None;
        self.changed = true;
        self.swap_to = Some(i);
        // A quarter of a second: trackdisk.device looks for changes every couple of
        // seconds, by stepping the head, and only once the drive is empty sees it
        // (the latch says so either way).
        self.swap_in = 3 * REVOLUTION_LINES / 2;
        self.swaps += 1;
        self.quiet = 0;
        self.seen = false;
        self.by_hand = None;
        self.hand_next = None;
    }

    /// `insert`, as picked by a person: possibly not the disk the game needs next, which
    /// is watched for (see `diskswap`).
    /// It goes in once the game isn't loading, as a person would wait for the drive's light.
    pub fn insert_by_hand(&mut self, i: usize) {
        self.hand_next = (i < self.disks.len() && self.in_drive() != Some(i)).then_some((i, 0));
        self.hand_swap();
    }

    /// Put in the disk a person picked, if it's time to.
    fn hand_swap(&mut self) {
        // Loading: moving on from track to track (not reading one over and over, as a game
        // waiting for a disk may), with gaps of up to half a second.
        const GAP: u32 = 5 * REVOLUTION_LINES / 2;
        const LONGEST: u32 = 50 * REVOLUTION_LINES;
        let Some((i, waited)) = self.hand_next.as_mut() else { return };
        *waited += 1;
        if self.last_track.is_some() && self.still < GAP && *waited < LONGEST {
            return;
        }
        let i = *i;
        // Swapped more than once: the one from before the first counts.
        let before = self.by_hand.take().map_or(self.in_drive(), |h| h.before);
        self.insert(i);
        // Before anything was read, it's simply the disk to start from.
        if self.overruled != Some(i) && self.last_track.is_some() {
            self.by_hand = Some(ByHand { before, files: crate::floppies::file_lists(&self.disks) });
        }
        self.overruled = None;
    }

    /// The disk put in by hand is the wrong one: put in `i` instead.
    pub fn overrule(&mut self, i: usize) {
        let was = self.in_drive();
        self.insert(i);
        self.overruled = was;
    }

    /// The system has noticed the disk that is in, and may be reading it still.
    pub fn being_read(&self) -> bool {
        !self.changed && !self.settled()
    }

    /// Take the disk that is in as seen (see `settled`).
    pub fn set_seen(&mut self) {
        self.seen = true;
    }

    /// The system has seen the disk that is in, and finished reading what it wants of it.
    pub fn settled(&self) -> bool {
        // The file system looks at a new disk about half a second after the drive says so.
        self.seen || self.quiet >= 5 * REVOLUTION_LINES
    }

    /// The disk in the drive, or on its way in (see `insert`).
    pub fn in_drive(&self) -> Option<usize> {
        self.swap_to.or(self.inserted)
    }

    /// `in_drive`, or the one a person has picked to go in next.
    pub fn disk_in(&self) -> Option<usize> {
        self.hand_next.map(|(i, _)| i).or(self.in_drive())
    }

    /// CIA-B port B changed: /MTR (7), /SEL3-0 (6-3), /SIDE (2), DIR (1), /STEP (0).
    pub fn port_b(&mut self, prb: u8) {
        let sel = prb & 0x08 == 0;
        let was_sel = self.last_prb & 0x08 == 0;
        if sel && !was_sel {
            // The motor state is latched when the drive is selected.
            self.motor = prb & 0x80 == 0;
        }
        self.selected = sel;
        self.upper = prb & 0x04 == 0;
        // Step on the falling edge of /STEP while selected; DIR = 1 steps outwards.
        if sel && self.last_prb & 1 != 0 && prb & 1 == 0 {
            if prb & 2 != 0 {
                self.cylinder = self.cylinder.saturating_sub(1);
            } else if self.cylinder < 83 {
                self.cylinder += 1;
            }
            if self.inserted.is_some() {
                self.changed = false;
            }
        }
        self.last_prb = prb;
    }

    /// Update the drive bits of CIA-A port A input (other bits untouched).
    pub fn port_a_in(&self, pa: u8) -> u8 {
        let mut lines = DRIVE_LINES;
        if self.selected {
            if self.motor {
                lines &= !RDY;
            }
            if self.cylinder == 0 {
                lines &= !TRK0;
            }
            if self.inserted.is_none() {
                // No disk reads as write protected.
                lines &= !WPRO;
            }
            if self.changed {
                lines &= !CHNG;
            }
        }
        (pa & !DRIVE_LINES) | lines
    }

    /// DSKLEN written: a transfer starts on the second write in a row with bit 15 set,
    /// any write without it stops one. `dsksync`: ADKCON's WORDSYNC.
    pub fn write_dsklen(&mut self, v: u16, ptr: u32, wordsync: bool) {
        if v & 0x8000 == 0 {
            self.dma = None;
        } else if self.dsklen & 0x8000 != 0 {
            self.dma = Some(Dma { ptr: ptr & 0x1F_FFFE, words: (v & 0x3FFF) as u32, write: v & 0x4000 != 0, sync: wordsync && v & 0x4000 == 0 });
        }
        self.dsklen = v;
    }

    /// DSKBYTR: the byte under the head (always ready), DMA on and writing.
    pub fn dskbytr(&self) -> u16 {
        let byte = match self.track_stream() {
            Some(t) => (t[(self.pos as usize) % TRACK_WORDS] >> 8) as u8,
            None => 0,
        };
        let mut v = 0x8000 | byte as u16;
        if let Some(d) = &self.dma {
            v |= 0x4000 | if d.write { 0x2000 } else { 0 };
        }
        v
    }

    fn track_index(&self) -> usize {
        self.cylinder as usize * 2 + self.upper as usize
    }

    /// The MFM words of the track under the head, if a disk is in.
    fn track_stream(&self) -> Option<Vec<u16>> {
        let d = self.disks.get(self.inserted?)?;
        let t = self.track_index();
        if (self.cylinder as usize) < CYLINDERS && d.data.len() >= (t + 1) * SECTORS * 512 {
            Some(encode_track(&d.data[t * SECTORS * 512..(t + 1) * SECTORS * 512], t as u8))
        } else {
            Some(vec![0xAAAA; TRACK_WORDS])
        }
    }

    /// The end of a line: the disk turns, an armed transfer runs to its end (when disk
    /// DMA is on: `dma_on`), and the index pulse comes once a revolution. `chip` is chip
    /// RAM, for the transfer.
    pub fn end_line(&mut self, dma_on: bool, chip: &mut [u8]) -> LineResult {
        let mut r = LineResult::default();
        if self.swap_to.is_some() {
            self.swap_in = self.swap_in.saturating_sub(1);
            if self.swap_in == 0 {
                self.inserted = self.swap_to.take();
            }
        }
        self.still = self.still.saturating_add(1);
        self.hand_swap();
        let busy = self.changed || self.dma.is_some();
        self.quiet = if busy { 0 } else { self.quiet.saturating_add(1) };
        let spinning = self.motor && self.inserted.is_some();
        // Two words go by a line (6250 a revolution of 3125 lines).
        self.pos = (self.pos + 2) % TRACK_WORDS as u32;
        self.index_in = self.index_in.saturating_sub(1);
        if self.index_in == 0 {
            self.index_in = REVOLUTION_LINES;
            r.index = spinning;
        }
        if !dma_on {
            return r;
        }
        let Some(dma) = self.dma.take() else { return r };
        // A disk transfer waits for the disk (and a read for its sync word) and only then
        // runs: without a disk it never ends.
        let Some(track) = self.track_stream() else {
            self.dma = Some(dma);
            return r;
        };
        if std::env::var_os("AMIGA_DISK_TRACE").is_some() {
            eprintln!("DISK {} cyl {} head {} pos {} ptr {:06X} words {} sync {} disk {:?} motor {}", if dma.write { "write" } else { "read" }, self.cylinder, self.upper as u8, self.pos, dma.ptr, dma.words, dma.sync, self.inserted, self.motor);
        }
        let index = self.track_index() as u8;
        if dma.write || self.last_track != Some(index) {
            self.last_track = Some(index);
            self.still = 0;
        }
        let mask = chip.len() - 1;
        let mut ptr = dma.ptr as usize;
        if dma.write {
            let words: Vec<u16> = (0..dma.words as usize).map(|i| {
                let a = (ptr + 2 * i) & mask;
                u16::from_be_bytes([chip[a], chip[(a + 1) & mask]])
            }).collect();
            self.write_track(&words);
            self.pos = (self.pos + dma.words) % TRACK_WORDS as u32;
            r.done = true;
            return r;
        }
        let mut p = self.pos as usize;
        if dma.sync {
            // The next sync word round the track (a track without one never syncs).
            match (0..TRACK_WORDS).find(|i| track[(p + i) % TRACK_WORDS] == SYNC) {
                Some(i) => p += i + 1,
                None => {
                    self.dma = Some(dma);
                    return r;
                }
            }
            r.sync = true;
        }
        for i in 0..dma.words as usize {
            let w = track[(p + i) % TRACK_WORDS];
            chip[ptr & mask] = (w >> 8) as u8;
            chip[(ptr + 1) & mask] = w as u8;
            ptr += 2;
        }
        self.pos = ((p + dma.words as usize) % TRACK_WORDS) as u32;
        r.done = true;
        r
    }

    /// Decode written MFM into the image: every AmigaDOS sector found for this track.
    fn write_track(&mut self, words: &[u16]) {
        let t = self.track_index();
        let Some(d) = self.inserted.and_then(|i| self.disks.get_mut(i)) else { return };
        if t >= CYLINDERS * 2 || d.data.len() < ADF_SIZE {
            return;
        }
        let long = |i: usize| -> u32 { (*words.get(i).unwrap_or(&0) as u32) << 16 | *words.get(i + 1).unwrap_or(&0) as u32 };
        let decode = |odd: u32, even: u32| ((odd & 0x5555_5555) << 1) | (even & 0x5555_5555);
        let mut i = 0;
        while i + SECTOR_WORDS - 4 <= words.len() {
            if words[i] != SYNC {
                i += 1;
                continue;
            }
            // Skip the second sync word if there is one.
            let s = if words.get(i + 1) == Some(&SYNC) { i + 2 } else { i + 1 };
            let info = decode(long(s), long(s + 2));
            let [format, track, sector, _] = info.to_be_bytes();
            if format != 0xFF || track as usize != t || sector as usize >= SECTORS || s + 540 > words.len() {
                i += 1;
                continue;
            }
            let data = s + 28;
            let mut out = [0u8; 512];
            for k in 0..128 {
                let v = decode(long(data + 2 * k), long(data + 256 + 2 * k));
                out[4 * k..4 * k + 4].copy_from_slice(&v.to_be_bytes());
            }
            let at = (t * SECTORS + sector as usize) * 512;
            if d.data[at..at + 512] != out {
                d.data[at..at + 512].copy_from_slice(&out);
                d.dirty = true;
            }
            i = data + 512;
        }
    }
}

/// Encode one track's 11 sectors (5632 bytes) as AmigaDOS MFM, sector 0 first, the gap
/// at the end; `track` is cylinder * 2 + side.
pub fn encode_track(sectors: &[u8], track: u8) -> Vec<u16> {
    // Data bits only (the clock bits are worked out at the end), and which words are
    // sync marks (kept as they are).
    let mut words: Vec<u16> = Vec::with_capacity(TRACK_WORDS);
    let mut raw: Vec<bool> = Vec::with_capacity(TRACK_WORDS);
    let longs = |words: &mut Vec<u16>, raw: &mut Vec<bool>, v: &[u32]| {
        for &l in v {
            words.push((l >> 16) as u16);
            words.push(l as u16);
            raw.extend([false, false]);
        }
    };
    let odd_even = |v: &[u32]| -> Vec<u32> { v.iter().map(|x| (x >> 1) & 0x5555_5555).chain(v.iter().map(|x| x & 0x5555_5555)).collect() };
    let checksum = |v: &[u32]| v.iter().fold(0, |a, x| a ^ x) & 0x5555_5555;
    for s in 0..SECTORS {
        words.extend([0, 0]);
        raw.extend([false, false]);
        words.extend([SYNC, SYNC]);
        raw.extend([true, true]);
        let info = 0xFF00_0000 | (track as u32) << 16 | (s as u32) << 8 | (SECTORS - s) as u32;
        let mut head = odd_even(&[info]);
        head.extend(odd_even(&[0; 4]));
        let data: Vec<u32> = sectors[s * 512..(s + 1) * 512].chunks(4).map(|c| u32::from_be_bytes(c.try_into().unwrap())).collect();
        let data = odd_even(&data);
        longs(&mut words, &mut raw, &head);
        longs(&mut words, &mut raw, &odd_even(&[checksum(&head)]));
        longs(&mut words, &mut raw, &odd_even(&[checksum(&data)]));
        longs(&mut words, &mut raw, &data);
    }
    words.resize(TRACK_WORDS, 0);
    raw.resize(TRACK_WORDS, false);
    // Clock bits: set between two zero data bits.
    let mut prev_bit = 0u16;
    for (w, &r) in words.iter_mut().zip(&raw) {
        if !r {
            let d = *w & 0x5555;
            let mut c = 0u16;
            for b in (1..16).step_by(2) {
                let hi = if b == 15 { prev_bit } else { (d >> (b + 1)) & 1 };
                let lo = (d >> (b - 1)) & 1;
                if hi == 0 && lo == 0 {
                    c |= 1 << b;
                }
            }
            *w = d | c;
        }
        prev_bit = *w & 1;
    }
    words
}

impl snap::Snap for Floppy {
    fn save(&self, w: &mut snap::Writer) {
        w.put(&(self.cylinder, self.motor, self.selected, self.last_prb, self.upper, self.changed));
        w.put(&(self.inserted.map_or(u32::MAX, |i| i as u32), self.dsklen, self.pos, self.index_in, self.swap_in, self.swap_to.map_or(u32::MAX, |i| i as u32)));
        w.put(&self.dma.as_ref().map(|d| (d.ptr, d.words, d.write, d.sync)));
        // Disks written to are kept whole; the others are the game's files.
        let dirty: Vec<(u32, Vec<u8>)> = self.disks.iter().enumerate().filter(|(_, d)| d.dirty).map(|(i, d)| (i as u32, d.data.clone())).collect();
        w.put(&dirty);
    }

    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut a = (0u8, false, false, 0u8, false, false);
        r.get(&mut a)?;
        (self.cylinder, self.motor, self.selected, self.last_prb, self.upper, self.changed) = a;
        let mut b = (0u32, 0u16, 0u32, 0u32, 0u32, 0u32);
        r.get(&mut b)?;
        let idx = |v: u32| (v != u32::MAX).then_some(v as usize);
        self.inserted = idx(b.0).filter(|&i| i < self.disks.len());
        (self.dsklen, self.pos, self.index_in, self.swap_in) = (b.1, b.2 % TRACK_WORDS as u32, b.3, b.4);
        self.swap_to = idx(b.5).filter(|&i| i < self.disks.len());
        (self.by_hand, self.hand_next, self.overruled, self.quiet) = (None, None, None, 0);
        (self.last_track, self.still) = (Some(0), 0);
        let mut dma: Option<(u32, u32, bool, bool)> = None;
        r.get(&mut dma)?;
        self.dma = dma.map(|(ptr, words, write, sync)| Dma { ptr, words, write, sync });
        let mut dirty: Vec<(u32, Vec<u8>)> = Vec::new();
        r.get(&mut dirty)?;
        for (i, data) in dirty {
            if let Some(d) = self.disks.get_mut(i as usize) {
                d.data = data;
                d.dirty = true;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_to_track_zero_and_reports_no_disk() {
        let mut f = Floppy { cylinder: 3, ..Default::default() };
        // Not selected: everything inactive.
        assert_eq!(f.port_a_in(0xFF), 0xFF);
        // Select DF0 with motor on.
        f.port_b(0x7F & !0x08);
        let pa = f.port_a_in(0xFF);
        assert_eq!(pa & (RDY | CHNG | WPRO), 0);
        assert_ne!(pa & TRK0, 0);
        for _ in 0..3 {
            f.port_b(0x77 & !0x01 | 0x02 & 0xFF); // /STEP low, DIR out
            f.port_b(0x77 | 0x02);
        }
        assert_eq!(f.port_a_in(0xFF) & TRK0, 0);
        // Fire buttons (bits 6, 7) and the LED/overlay bits are kept.
        assert_eq!(f.port_a_in(0x3F) & 0xC3, 0x03);
    }

    fn disk() -> Vec<u8> {
        (0..ADF_SIZE).map(|i| (i * 7 + i / 512) as u8).collect()
    }

    #[test]
    fn mfm_track_is_valid() {
        let d = disk();
        let t = encode_track(&d[3 * 5632..4 * 5632], 3);
        assert_eq!(t.len(), TRACK_WORDS);
        // No two 1 bits in a row and no more than three 0s, sync words apart.
        let bits: Vec<u8> = t.iter().flat_map(|w| (0..16).rev().map(move |b| (w >> b) as u8 & 1)).collect();
        let syncs = t.iter().filter(|&&w| w == SYNC).count();
        assert_eq!(syncs, 2 * SECTORS);
        assert!(bits.windows(2).all(|w| w != [1, 1]));
        // Header checksum of sector 0 matches.
        let l = |i: usize| (t[i] as u32) << 16 | t[i + 1] as u32;
        let head: u32 = (0..10).map(|k| l(4 + 2 * k)).fold(0, |a, x| a ^ x) & 0x5555_5555;
        let stored = ((l(24) & 0x5555_5555) << 1) | (l(26) & 0x5555_5555);
        assert_eq!(head, stored);
    }

    #[test]
    fn reads_with_sync_and_writes_back() {
        let mut f = Floppy::default();
        f.load(vec![Disk { name: "D".into(), data: disk(), dirty: false }]);
        f.port_b(0x77); // select, motor on, lower head, at cylinder 0
        let mut chip = vec![0u8; 0x20000];
        f.write_dsklen(0x8000 | 6000, 0x1000, true);
        f.write_dsklen(0x8000 | 6000, 0x1000, true);
        let r = f.end_line(true, &mut chip);
        assert!(r.done && r.sync);
        // The read starts after a sync word: the second one, then the header.
        let w = |a: usize| u16::from_be_bytes([chip[a], chip[a + 1]]);
        assert_eq!(w(0x1000), SYNC);
        // Write the read data back, changed: a sector changes on the disk.
        let mut img = f.disks[0].data[..5632].to_vec();
        img[512 * 2 + 5] ^= 0xFF;
        let words = encode_track(&img, 0);
        for (i, w) in words.iter().enumerate() {
            chip[0x4000 + 2 * i..0x4000 + 2 * i + 2].copy_from_slice(&w.to_be_bytes());
        }
        f.write_dsklen(0xC000 | TRACK_WORDS as u16, 0x4000, true);
        f.write_dsklen(0xC000 | TRACK_WORDS as u16, 0x4000, true);
        assert!(f.end_line(true, &mut chip).done);
        assert!(f.disks[0].dirty);
        assert_eq!(f.disks[0].data[..5632], img[..]);
    }
}
