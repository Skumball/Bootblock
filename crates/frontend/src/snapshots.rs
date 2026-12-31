//! Snapshot files: three slots per game, in `snapshot\<game folder>\` beside the program.
//!
//! A slot file holds a small header (when it was made and a thumbnail of the picture, so
//! the menu can show them without reading the rest) and then the machine's state, which
//! refers to the game's own files rather than storing them again (`machine::snapref`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The folder beside the program that holds one folder per game.
pub const FOLDER: &str = "snapshot";
pub const SLOTS: usize = 3;
/// Inside a game's snapshot folder: old versions of game files the game has since
/// overwritten (saves, high scores) that snapshots may refer to.
pub const KEPT: &str = "Kept files";

const MAGIC: &[u8; 8] = b"BBSLOT\x02\x1A";

/// What the menu shows for a used slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    /// When it was made, as shown ("Mon 30 Nov 19:54").
    pub when: String,
    pub thumb_w: u32,
    pub thumb_h: u32,
    /// 0x00RRGGBB, top row first.
    pub thumb: Vec<u32>,
}

/// The game's snapshot folder (named after its folder, which is unique in a games folder).
pub fn game_dir(exe_dir: &Path, game: &machine::whdload::Game) -> PathBuf {
    let name = game.dir.file_name().and_then(|n| n.to_str()).unwrap_or("Game").to_string();
    exe_dir.join(FOLDER).join(name)
}

pub fn slot_path(dir: &Path, slot: usize) -> PathBuf {
    dir.join(format!("Slot{}.snap", slot + 1))
}

/// Where the player left the game, saved as they leave it: a slot file like the others.
pub fn place_path(dir: &Path) -> PathBuf {
    dir.join("Continue.snap")
}

/// The slot's header, or None for an empty (or unreadable) slot.
pub fn read_info(path: &Path) -> Option<SlotInfo> {
    let mut f = std::fs::File::open(path).ok()?;
    read_header(&mut f).ok()
}

fn read_header(f: &mut impl Read) -> std::io::Result<SlotInfo> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "not a Bootblock snapshot");
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(bad());
    }
    let mut n = [0u8; 2];
    f.read_exact(&mut n)?;
    let mut when = vec![0u8; u16::from_le_bytes(n) as usize];
    f.read_exact(&mut when)?;
    let mut wh = [0u8; 4];
    f.read_exact(&mut wh)?;
    let (tw, th) = (u16::from_le_bytes([wh[0], wh[1]]) as u32, u16::from_le_bytes([wh[2], wh[3]]) as u32);
    if tw > 1024 || th > 1024 {
        return Err(bad());
    }
    let mut n = [0u8; 4];
    f.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    if n > (tw * th * 4) as usize + 1024 {
        return Err(bad());
    }
    let mut packed = vec![0u8; n];
    f.read_exact(&mut packed)?;
    let px = snap::lz::decompress(&packed, &[]).filter(|p| p.len() == (tw * th * 4) as usize).ok_or_else(bad)?;
    Ok(SlotInfo {
        when: String::from_utf8_lossy(&when).into_owned(),
        thumb_w: tw,
        thumb_h: th,
        thumb: px.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect(),
    })
}

/// Write a slot: header, then `state` (from `Machine::save_state`). Written beside the
/// old file and then moved over it, so a failed write never loses the old snapshot.
pub fn save(path: &Path, info: &SlotInfo, state: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        f.write_all(MAGIC)?;
        let when = info.when.as_bytes();
        f.write_all(&(when.len() as u16).to_le_bytes())?;
        f.write_all(when)?;
        f.write_all(&(info.thumb_w as u16).to_le_bytes())?;
        f.write_all(&(info.thumb_h as u16).to_le_bytes())?;
        let px: Vec<u8> = info.thumb.iter().flat_map(|p| p.to_le_bytes()).collect();
        let packed = snap::lz::compress(&px, &[]);
        f.write_all(&(packed.len() as u32).to_le_bytes())?;
        f.write_all(&packed)?;
        f.write_all(state)?;
        f.flush()?;
    }
    std::fs::rename(&tmp, path)
}

/// Delete the snapshot in `slot` of the game whose snapshot folder is `dir`. With no
/// snapshots left (nor the place the player left) the whole folder goes (its kept files only
/// served them).
pub fn delete_slot(dir: &Path, slot: usize) -> std::io::Result<()> {
    delete(dir, &slot_path(dir, slot))
}

/// Delete the place the player left, as `delete_slot`.
pub fn delete_place(dir: &Path) -> std::io::Result<()> {
    delete(dir, &place_path(dir))
}

fn delete(dir: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)?;
    if (0..SLOTS).all(|i| !slot_path(dir, i).exists()) && !place_path(dir).exists() {
        std::fs::remove_dir_all(dir)?;
    } else {
        prune_kept(dir);
    }
    Ok(())
}

/// Delete the kept files in `dir` that none of its snapshots refer to any more (the place
/// left is saved again and again, each time leaving some behind). If one can't be read,
/// nothing goes.
pub fn prune_kept(dir: &Path) {
    let kept = dir.join(KEPT);
    if !kept.is_dir() {
        return;
    }
    let mut wanted = Vec::new();
    for path in (0..SLOTS).map(|i| slot_path(dir, i)).chain([place_path(dir)]) {
        if !path.exists() {
            continue;
        }
        let Ok(state) = read_state(&path) else { return };
        let Ok(files) = machine::Machine::snapshot_refs(&state).and_then(machine::snapref::decode) else { return };
        wanted.extend(files.iter().filter(|f| f.used).map(|f| machine::snapref::kept_name(f.hash)));
    }
    for e in std::fs::read_dir(&kept).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".kept") && !wanted.contains(&name) {
            std::fs::remove_file(e.path()).ok();
        }
    }
}

/// The machine state stored in a slot.
pub fn read_state(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut f = std::io::BufReader::new(std::fs::File::open(path)?);
    read_header(&mut f)?;
    let mut state = Vec::new();
    f.read_to_end(&mut state)?;
    Ok(state)
}

/// A thumbnail of `area` (framebuffer x, lines) of the picture, at most `max_w` x
/// `max_h` at the screen's shape, each pixel the average of the ones it covers.
/// `fb` is the machine's framebuffer: `fb_w` wide, two rows per line.
pub fn thumbnail(fb: &[u32], fb_w: usize, area: [u32; 4], max_w: u32, max_h: u32) -> (u32, u32, Vec<u32>) {
    let [x0, y0, x1, y1] = area;
    let (sw, sh) = ((x1.saturating_sub(x0)).max(1), (y1.saturating_sub(y0)).max(1));
    let (tw, th) = crate::scale::fill(max_w, max_h, sw, sh);
    let rows = fb.len() / fb_w.max(1);
    let mut out = Vec::with_capacity((tw * th) as usize);
    for ty in 0..th {
        let (ya, yb) = (y0 + ty * sh / th, (y0 + (ty + 1) * sh / th).max(y0 + ty * sh / th + 1));
        for tx in 0..tw {
            let (xa, xb) = (x0 + tx * sw / tw, (x0 + (tx + 1) * sw / tw).max(x0 + tx * sw / tw + 1));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in ya..yb {
                let row = 2 * y as usize;
                if row >= rows {
                    continue;
                }
                for x in xa..xb {
                    if let Some(&p) = fb.get(row * fb_w + x as usize) {
                        r += p >> 16 & 0xFF;
                        g += p >> 8 & 0xFF;
                        b += p & 0xFF;
                        n += 1;
                    }
                }
            }
            let n = n.max(1);
            out.push((r / n) << 16 | (g / n) << 8 | b / n);
        }
    }
    (tw, th, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_the_last_slot_removes_the_folder() {
        let dir = std::env::temp_dir().join(format!("bbsnapdel{}", std::process::id())).join("Game");
        std::fs::create_dir_all(dir.join(KEPT)).unwrap();
        for i in [0, 2] {
            std::fs::write(slot_path(&dir, i), b"x").unwrap();
        }
        delete_slot(&dir, 0).unwrap();
        assert!(dir.is_dir() && !slot_path(&dir, 0).exists(), "slot 3 is left");
        std::fs::write(place_path(&dir), b"x").unwrap();
        delete_slot(&dir, 2).unwrap();
        assert!(place_path(&dir).exists(), "the place left stays");
        std::fs::write(slot_path(&dir, 1), b"x").unwrap();
        delete_place(&dir).unwrap();
        assert!(!place_path(&dir).exists() && slot_path(&dir, 1).exists(), "the slots stay");
        std::fs::write(place_path(&dir), b"x").unwrap();
        delete_slot(&dir, 1).unwrap();
        delete_place(&dir).unwrap();
        assert!(!dir.exists(), "no snapshots left: the folder goes, kept files and all");
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    #[test]
    fn slot_round_trip_and_header_only_read() {
        let dir = std::env::temp_dir().join(format!("bbsnap{}", std::process::id()));
        let path = slot_path(&dir.join("Game"), 1);
        assert!(read_info(&path).is_none());
        let info = SlotInfo { when: "Mon 30 Nov 19:54".into(), thumb_w: 2, thumb_h: 1, thumb: vec![0x112233, 0x445566] };
        save(&path, &info, b"machine state").unwrap();
        assert_eq!(read_info(&path), Some(info.clone()));
        assert_eq!(read_state(&path).unwrap(), b"machine state");
        // Overwriting keeps one file, no temporary left behind.
        save(&path, &info, b"newer").unwrap();
        assert_eq!(read_state(&path).unwrap(), b"newer");
        assert!(!path.with_extension("tmp").exists());
        assert_eq!(path.file_name().unwrap(), "Slot2.snap");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn thumbnail_averages_and_keeps_the_shape() {
        // 8 wide (hires pixels), 4 lines = 8 rows; left half white, right half black.
        let fb_w = 8;
        let mut fb = vec![0u32; fb_w * 8];
        for row in 0..8 {
            for x in 0..4 {
                fb[row * fb_w + x] = 0xFFFFFF;
            }
        }
        let (w, h, px) = thumbnail(&fb, fb_w, [0, 0, 8, 4], 4, 100);
        assert_eq!((w, h), (4, 4)); // 4 lores pixels x 4 lines at the PAL shape
        assert_eq!(px[0], 0xFFFFFF);
        assert_eq!(px[3], 0);
    }
}
