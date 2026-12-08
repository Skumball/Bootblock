//! ATA hard drive on the A1200 Gayle IDE port (master only).
//!
//! Register access: Gayle decodes the command block at $DA2000 + reg*4 and the control
//! block at $DA3000 + reg*4 (reg 6: alternate status / device control). The data register
//! is 16 bits wide and wired byte-swapped: the drive's low byte appears on the 68000's high
//! byte lane. Sector data therefore appears in image order (byte 2n is the high byte of
//! word n), while drive-generated IDENTIFY words read byte-swapped, which is what the A1200
//! scsi.device expects.
//!
//! Commands complete immediately. Interrupts: INTRQ is raised when a command completes or a
//! data block is ready, unless nIEN is set in device control; reading the status register
//! clears it.

pub const ST_ERR: u8 = 0x01;
pub const ST_DRQ: u8 = 0x08;
pub const ST_DSC: u8 = 0x10;
pub const ST_DRDY: u8 = 0x40;
pub const ST_BSY: u8 = 0x80;

const ER_ABRT: u8 = 0x04;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Xfer {
    None,
    /// Sending data to the host; `remaining` sectors still to deliver after this buffer.
    Read { remaining: u32, multiple: u32 },
    /// Receiving data from the host.
    Write { remaining: u32, multiple: u32 },
}

pub struct AtaDrive {
    pub image: Vec<u8>,
    pub cylinders: u16,
    pub heads: u8,
    pub sectors: u8,
    /// Sectors written since the last `take_dirty` (for write-back).
    pub dirty: std::collections::BTreeSet<u32>,

    error: u8,
    feature: u8,
    count: u8,
    sector: u8,
    cyl_lo: u8,
    cyl_hi: u8,
    select: u8,
    status: u8,
    devctl: u8,
    pub intrq: bool,

    buf: Vec<u8>,
    buf_pos: usize,
    lba: u32,
    xfer: Xfer,
    multiple: u32,
    /// Geometry set by INITIALIZE DEVICE PARAMETERS.
    cur_heads: u8,
    cur_sectors: u8,
}

impl AtaDrive {
    pub fn new(image: Vec<u8>, cylinders: u16, heads: u8, sectors: u8) -> Self {
        AtaDrive {
            image,
            cylinders,
            heads,
            sectors,
            dirty: Default::default(),
            error: 1,
            feature: 0,
            count: 1,
            sector: 1,
            cyl_lo: 0,
            cyl_hi: 0,
            select: 0xA0,
            status: ST_DRDY | ST_DSC,
            devctl: 0,
            intrq: false,
            buf: Vec::new(),
            buf_pos: 0,
            lba: 0,
            xfer: Xfer::None,
            multiple: 1,
            cur_heads: heads,
            cur_sectors: sectors,
        }
    }

    pub fn total_sectors(&self) -> u32 {
        (self.image.len() / 512) as u32
    }

    fn slave_selected(&self) -> bool {
        self.select & 0x10 != 0
    }

    fn raise_irq(&mut self) {
        if self.devctl & 2 == 0 {
            self.intrq = true;
        }
    }

    fn address(&self) -> u32 {
        if self.select & 0x40 != 0 {
            ((self.select & 0x0F) as u32) << 24 | (self.cyl_hi as u32) << 16 | (self.cyl_lo as u32) << 8 | self.sector as u32
        } else {
            let cyl = (self.cyl_hi as u32) << 8 | self.cyl_lo as u32;
            let head = (self.select & 0x0F) as u32;
            let (h, s) = (self.cur_heads.max(1) as u32, self.cur_sectors.max(1) as u32);
            (cyl * h + head) * s + (self.sector as u32).saturating_sub(1)
        }
    }

    fn set_address(&mut self, lba: u32) {
        if self.select & 0x40 != 0 {
            self.sector = lba as u8;
            self.cyl_lo = (lba >> 8) as u8;
            self.cyl_hi = (lba >> 16) as u8;
            self.select = (self.select & 0xF0) | ((lba >> 24) & 0x0F) as u8;
        } else {
            let (h, s) = (self.cur_heads.max(1) as u32, self.cur_sectors.max(1) as u32);
            let cyl = lba / (h * s);
            let rem = lba % (h * s);
            self.cyl_lo = cyl as u8;
            self.cyl_hi = (cyl >> 8) as u8;
            self.select = (self.select & 0xF0) | (rem / s) as u8;
            self.sector = (rem % s + 1) as u8;
        }
    }

    fn abort(&mut self) {
        self.error = ER_ABRT;
        self.status = ST_DRDY | ST_DSC | ST_ERR;
        self.xfer = Xfer::None;
        self.raise_irq();
    }

    fn count_sectors(&self) -> u32 {
        if self.count == 0 { 256 } else { self.count as u32 }
    }

    /// Load up to `n` sectors at the current address into the transfer buffer.
    fn fill_read(&mut self, n: u32) -> bool {
        let start = self.lba as usize * 512;
        let end = start + n as usize * 512;
        if end > self.image.len() {
            return false;
        }
        self.buf = self.image[start..end].to_vec();
        self.buf_pos = 0;
        true
    }

    fn identify(&mut self) {
        let mut w = [0u16; 256];
        w[0] = 0x0040; // fixed device
        w[1] = self.cylinders;
        w[3] = self.heads as u16;
        w[4] = 512 * self.sectors as u16;
        w[5] = 512;
        w[6] = self.sectors as u16;
        let put_str = |w: &mut [u16; 256], at: usize, len: usize, s: &str| {
            let mut b = s.as_bytes().to_vec();
            b.resize(len * 2, b' ');
            for i in 0..len {
                w[at + i] = (b[2 * i] as u16) << 8 | b[2 * i + 1] as u16;
            }
        };
        put_str(&mut w, 10, 10, "A1200EMU0001");
        put_str(&mut w, 23, 4, "1.0");
        put_str(&mut w, 27, 20, "A1200 EMULATED HARDDISK");
        w[47] = 0x8010; // READ/WRITE MULTIPLE up to 16 sectors
        w[49] = 0x0200; // LBA supported
        w[53] = 0x0001;
        w[54] = self.cylinders;
        w[55] = self.cur_heads as u16;
        w[56] = self.cur_sectors as u16;
        let cap = self.cylinders as u32 * self.cur_heads as u32 * self.cur_sectors as u32;
        w[57] = cap as u16;
        w[58] = (cap >> 16) as u16;
        if self.multiple > 1 {
            w[59] = 0x0100 | self.multiple as u16;
        }
        let total = self.total_sectors();
        w[60] = total as u16;
        w[61] = (total >> 16) as u16;
        // ATA order: low byte first; the swapped wiring presents it as the high byte.
        self.buf = w.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.buf_pos = 0;
        self.xfer = Xfer::Read { remaining: 0, multiple: 1 };
        self.status = ST_DRDY | ST_DSC | ST_DRQ;
        self.raise_irq();
    }

    fn command(&mut self, cmd: u8) {
        if IDE_TRACE.with(|t| *t) {
            eprintln!(
                "IDE cmd {cmd:02X} sel {:02X} cnt {} sec {} cyl {} -> lba {}",
                self.select,
                self.count,
                self.sector,
                (self.cyl_hi as u32) << 8 | self.cyl_lo as u32,
                self.address()
            );
        }
        if self.slave_selected() {
            return; // no slave drive: nothing answers
        }
        self.error = 0;
        self.intrq = false;
        match cmd {
            0xEC => self.identify(),
            0x20 | 0x21 | 0xC4 => {
                let multiple = if cmd == 0xC4 { self.multiple } else { 1 };
                self.lba = self.address();
                let total = self.count_sectors();
                let n = multiple.min(total);
                if !self.fill_read(n) {
                    return self.abort();
                }
                self.xfer = Xfer::Read { remaining: total - n, multiple };
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                self.raise_irq();
            }
            0x30 | 0x31 | 0xC5 => {
                let multiple = if cmd == 0xC5 { self.multiple } else { 1 };
                self.lba = self.address();
                let total = self.count_sectors();
                if (self.lba + total) as usize * 512 > self.image.len() {
                    return self.abort();
                }
                let n = multiple.min(total);
                self.buf = vec![0; n as usize * 512];
                self.buf_pos = 0;
                self.xfer = Xfer::Write { remaining: total - n, multiple };
                // No interrupt before the first block of a write.
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
            }
            0xC6 => {
                let n = self.count as u32;
                if n == 0 || n > 16 || !n.is_power_of_two() {
                    return self.abort();
                }
                self.multiple = n;
                self.status = ST_DRDY | ST_DSC;
                self.raise_irq();
            }
            0x91 => {
                self.cur_sectors = self.count;
                self.cur_heads = (self.select & 0x0F) + 1;
                self.status = ST_DRDY | ST_DSC;
                self.raise_irq();
            }
            0x10..=0x1F | 0x70..=0x7F | 0xE0..=0xE7 | 0xEF | 0x40 | 0x41 => {
                // Recalibrate, seek, power management, flush cache, set features, verify.
                self.status = ST_DRDY | ST_DSC;
                self.raise_irq();
            }
            0x90 => {
                // Execute device diagnostic: no error, no slave.
                self.error = 0x01;
                self.status = ST_DRDY | ST_DSC;
                self.raise_irq();
            }
            _ => self.abort(),
        }
    }

    /// Data register read (16 bits).
    pub fn read_data(&mut self) -> u16 {
        if !matches!(self.xfer, Xfer::Read { .. }) || self.buf_pos >= self.buf.len() {
            return 0xFFFF;
        }
        let v = (self.buf[self.buf_pos] as u16) << 8 | self.buf[self.buf_pos + 1] as u16;
        self.buf_pos += 2;
        if self.buf_pos >= self.buf.len() {
            let done = self.buf.len() as u32 / 512;
            self.lba += done;
            self.set_address(self.lba);
            if let Xfer::Read { remaining, multiple } = self.xfer {
                if remaining == 0 {
                    self.xfer = Xfer::None;
                    self.status = ST_DRDY | ST_DSC;
                    self.count = 0;
                } else {
                    let n = multiple.min(remaining);
                    if self.fill_read(n) {
                        self.xfer = Xfer::Read { remaining: remaining - n, multiple };
                        self.raise_irq();
                    } else {
                        self.abort();
                    }
                }
            }
        }
        v
    }

    /// Data register write (16 bits).
    pub fn write_data(&mut self, v: u16) {
        if !matches!(self.xfer, Xfer::Write { .. }) || self.buf_pos >= self.buf.len() {
            return;
        }
        self.buf[self.buf_pos] = (v >> 8) as u8;
        self.buf[self.buf_pos + 1] = v as u8;
        self.buf_pos += 2;
        if self.buf_pos >= self.buf.len() {
            let n = self.buf.len() / 512;
            let start = self.lba as usize * 512;
            self.image[start..start + self.buf.len()].copy_from_slice(&self.buf);
            for i in 0..n as u32 {
                self.dirty.insert(self.lba + i);
            }
            self.lba += n as u32;
            self.set_address(self.lba);
            if let Xfer::Write { remaining, multiple } = self.xfer {
                if remaining == 0 {
                    self.xfer = Xfer::None;
                    self.status = ST_DRDY | ST_DSC;
                    self.count = 0;
                } else {
                    let n = multiple.min(remaining);
                    self.buf = vec![0; n as usize * 512];
                    self.buf_pos = 0;
                    self.xfer = Xfer::Write { remaining: remaining - n, multiple };
                }
                self.raise_irq();
            }
        }
    }

    /// Command-block register read (reg 1..7). Reading status clears INTRQ.
    pub fn read_reg(&mut self, reg: usize) -> u8 {
        if self.slave_selected() && reg >= 1 {
            return 0;
        }
        match reg {
            1 => self.error,
            2 => self.count,
            3 => self.sector,
            4 => self.cyl_lo,
            5 => self.cyl_hi,
            6 => self.select,
            7 => {
                self.intrq = false;
                self.status
            }
            _ => 0xFF,
        }
    }

    pub fn write_reg(&mut self, reg: usize, v: u8) {
        match reg {
            1 => self.feature = v,
            2 => self.count = v,
            3 => self.sector = v,
            4 => self.cyl_lo = v,
            5 => self.cyl_hi = v,
            6 => self.select = v | 0xA0,
            7 => self.command(v),
            _ => {}
        }
    }

    /// Control block: alternate status (does not clear INTRQ).
    pub fn read_altstatus(&self) -> u8 {
        if self.slave_selected() { 0 } else { self.status }
    }

    pub fn write_devctl(&mut self, v: u8) {
        if v & 4 != 0 && self.devctl & 4 == 0 {
            // Software reset.
            self.xfer = Xfer::None;
            self.error = 1;
            self.status = ST_DRDY | ST_DSC;
            self.count = 1;
            self.sector = 1;
            self.cyl_lo = 0;
            self.cyl_hi = 0;
            self.select = 0xA0;
            self.intrq = false;
        }
        self.devctl = v;
    }

    pub fn take_dirty(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.dirty).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive() -> AtaDrive {
        let mut img = vec![0u8; 512 * 64];
        for s in 0..64 {
            img[s * 512] = s as u8;
            img[s * 512 + 511] = 0xA5;
        }
        AtaDrive::new(img, 4, 2, 8)
    }

    #[test]
    fn identify_reports_geometry_and_model() {
        let mut d = drive();
        d.write_reg(7, 0xEC);
        assert!(d.intrq);
        assert_eq!(d.read_reg(7) & ST_DRQ, ST_DRQ);
        let w: Vec<u16> = (0..256).map(|_| d.read_data().swap_bytes()).collect();
        assert_eq!((w[1], w[3], w[6]), (4, 2, 8));
        assert_eq!(w[27], u16::from_be_bytes(*b"A1")); // ATA strings: first char in bits 15-8
        assert_eq!(w[60], 64);
        assert_eq!(d.read_reg(7) & ST_DRQ, 0);
    }

    #[test]
    fn lba_read_two_sectors() {
        let mut d = drive();
        d.write_reg(6, 0xE0); // LBA
        d.write_reg(3, 5);
        d.write_reg(4, 0);
        d.write_reg(5, 0);
        d.write_reg(2, 2);
        d.write_reg(7, 0x20);
        let first = d.read_data();
        assert_eq!(first >> 8, 5);
        for _ in 1..256 {
            d.read_data();
        }
        assert_eq!(d.read_reg(7) & ST_DRQ, ST_DRQ, "second sector pending");
        assert_eq!(d.read_data() >> 8, 6);
        for _ in 1..256 {
            d.read_data();
        }
        assert_eq!(d.read_reg(7) & ST_DRQ, 0);
        assert_eq!(d.read_reg(3), 7, "address advanced");
    }

    #[test]
    fn chs_write_then_read_back() {
        let mut d = drive();
        // Cylinder 1, head 1, sector 3 -> LBA (1*2+1)*8+2 = 26
        d.write_reg(6, 0xA1);
        d.write_reg(4, 1);
        d.write_reg(5, 0);
        d.write_reg(3, 3);
        d.write_reg(2, 1);
        d.write_reg(7, 0x30);
        for i in 0..256u16 {
            d.write_data(i);
        }
        assert!(d.intrq);
        assert_eq!(d.image[26 * 512 + 2..26 * 512 + 4], [0, 1]);
        assert_eq!(d.take_dirty(), vec![26]);
    }
}

thread_local! {
    /// Diagnostic logging, enabled with the AMIGA_IDE_TRACE environment variable.
    static IDE_TRACE: bool = std::env::var_os("AMIGA_IDE_TRACE").is_some();
}

impl snap::Snap for Xfer {
    fn save(&self, w: &mut snap::Writer) {
        match *self {
            Xfer::None => w.put(&0u8),
            Xfer::Read { remaining, multiple } => w.put(&(1u8, remaining, multiple)),
            Xfer::Write { remaining, multiple } => w.put(&(2u8, remaining, multiple)),
        }
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut k = 0u8;
        r.get(&mut k)?;
        if k == 0 {
            *self = Xfer::None;
            return Ok(());
        }
        let mut v = (0u32, 0u32);
        r.get(&mut v)?;
        *self = match k {
            1 => Xfer::Read { remaining: v.0, multiple: v.1 },
            2 => Xfer::Write { remaining: v.0, multiple: v.1 },
            _ => return Err(snap::Error("snapshot is damaged (IDE)".into())),
        };
        Ok(())
    }
}

impl snap::Snap for AtaDrive {
    fn save(&self, w: &mut snap::Writer) {
        // The whole disk: the game's files as the game has left them (saves included).
        snap::Bytes::save(&self.image, w);
        w.put(&(self.cylinders, self.heads, self.sectors));
        w.put(&self.dirty);
        w.put(&[self.error, self.feature, self.count, self.sector, self.cyl_lo, self.cyl_hi, self.select, self.status, self.devctl]);
        w.put(&self.intrq);
        snap::Bytes::save(&self.buf, w);
        w.put(&(self.buf_pos, self.lba, self.multiple));
        w.put(&self.xfer);
        w.put(&(self.cur_heads, self.cur_sectors));
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        snap::Bytes::load(&mut self.image, r)?;
        let mut g = (0u16, 0u8, 0u8);
        r.get(&mut g)?;
        (self.cylinders, self.heads, self.sectors) = g;
        r.get(&mut self.dirty)?;
        let mut regs = [0u8; 9];
        r.get(&mut regs)?;
        [self.error, self.feature, self.count, self.sector, self.cyl_lo, self.cyl_hi, self.select, self.status, self.devctl] = regs;
        r.get(&mut self.intrq)?;
        snap::Bytes::load(&mut self.buf, r)?;
        let mut p = (0usize, 0u32, 0u32);
        r.get(&mut p)?;
        (self.buf_pos, self.lba, self.multiple) = p;
        r.get(&mut self.xfer)?;
        let mut c = (0u8, 0u8);
        r.get(&mut c)?;
        (self.cur_heads, self.cur_sectors) = c;
        Ok(())
    }
}
