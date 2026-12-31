//! Games on floppy disks: a folder of .adf images (or .zip archives with one inside),
//! booted from the first disk in DF0:. The disks are put in order by the "(Disk 2 of
//! 5)" their names usually carry, and the right one goes in when the game asks for it
//! (see `wanted_disk`). Disks the game writes to (saves) are kept in a Saves folder
//! beside them, and used in place of the originals from then on.

use std::path::{Path, PathBuf};

use crate::floppy::{Disk, ADF_SIZE};

/// Where a game's written disks are kept, inside its folder.
pub const SAVES: &str = "Saves";

fn is_image(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".adf") || n.ends_with(".zip")
}

/// The number in "Disk 2 of 5", "Disk2", "disk_2_of_5" or "(Disk 2)" in a file name.
pub fn disk_number(name: &str) -> Option<u32> {
    let n = name.to_ascii_lowercase();
    let mut found = None;
    let mut from = 0;
    while let Some(i) = n[from..].find("disk") {
        let rest = &n[from + i + 4..];
        let digits: String = rest.trim_start_matches([' ', '_', '-', '.']).chars().take_while(char::is_ascii_digit).collect();
        if let Ok(v) = digits.parse() {
            found = Some(v);
        }
        from += i + 4;
    }
    found
}

/// The disk images in `dir` (not its subfolders), in disk order: by the number in their
/// names, those without one after, by name. A zip counts if it holds an .adf.
pub fn images_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(is_image))
        .filter(|p| !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) || zip_has_adf(p))
        .collect();
    out.sort_by_key(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        (disk_number(&name).unwrap_or(u32::MAX), name.to_lowercase())
    });
    out
}

/// Whether a zip archive lists an .adf (from its central directory, at the end).
fn zip_has_adf(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let Ok(len) = f.seek(SeekFrom::End(0)) else { return false };
    // A floppy's zip is small; a big one is something else.
    if len > 4 << 20 {
        return false;
    }
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(0)).is_err() || f.read_to_end(&mut buf).is_err() {
        return false;
    }
    names_in_zip(&buf).iter().any(|n| n.to_ascii_lowercase().ends_with(".adf"))
}

fn names_in_zip(zip: &[u8]) -> Vec<String> {
    let Some(eocd) = (0..zip.len().saturating_sub(21)).rev().take(65536 + 22).find(|&i| zip[i..].starts_with(b"PK\x05\x06")) else { return Vec::new() };
    let le16 = |o: usize| zip.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let le32 = |o: usize| zip.get(o..o + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let mut at = le32(eocd + 16);
    let mut out = Vec::new();
    for _ in 0..le16(eocd + 10) {
        if le32(at) != 0x0201_4B50 {
            break;
        }
        let n = le16(at + 28);
        out.push(String::from_utf8_lossy(zip.get(at + 46..at + 46 + n).unwrap_or(&[])).into_owned());
        at += 46 + n + le16(at + 30) + le16(at + 32);
    }
    out
}

/// The file a game's written disk is kept in (see SAVES).
pub fn save_path(image: &Path) -> PathBuf {
    let stem = image.file_stem().and_then(|s| s.to_str()).unwrap_or("disk");
    image.parent().unwrap_or(Path::new(".")).join(SAVES).join(format!("{stem}.adf"))
}

/// An image's .adf contents: the file itself, or the .adf in a zip.
pub fn read_image(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) {
        return Ok(data);
    }
    let members = storage::zip::read(&data).map_err(|e| format!("{}: {e}", path.display()))?;
    members
        .into_iter()
        .find(|m| m.name.to_ascii_lowercase().ends_with(".adf"))
        .map(|m| m.data)
        .ok_or_else(|| format!("{}: no .adf inside", path.display()))
}

/// Load a game's disks, in order: each from its save if the game has written to it.
pub fn load(images: &[PathBuf]) -> Result<Vec<Disk>, String> {
    images
        .iter()
        .map(|p| {
            let saved = save_path(p);
            let mut data = if saved.is_file() { read_image(&saved)? } else { read_image(p)? };
            if data.len() > ADF_SIZE * 2 || data.len() < ADF_SIZE / 2 {
                return Err(format!("{}: not a floppy image ({} bytes)", p.display(), data.len()));
            }
            // A short (or high density) image is padded or cut to a double density disk.
            data.resize(ADF_SIZE, 0);
            let name = storage::ffs::read_adf(&data).map(|(n, _)| n).unwrap_or_default();
            Ok(Disk { name, data, dirty: false })
        })
        .collect()
}

/// Keep the disks the game wrote to (see SAVES). `keep` is given each save file's old
/// contents before it is overwritten. Returns the files written.
pub fn save(images: &[PathBuf], disks: &[Disk], mut keep: impl FnMut(&[u8]) -> Result<(), String>) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    for (p, d) in images.iter().zip(disks) {
        let out = save_path(p);
        if !d.dirty || std::fs::read(&out).is_ok_and(|old| old == d.data) {
            continue;
        }
        if let Ok(old) = std::fs::read(&out) {
            keep(&old)?;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&out, &d.data).map_err(|e| format!("{}: {e}", out.display()))?;
        written.push(out);
    }
    Ok(written)
}

/// "Disk 2": the disk in the drive (or going in), for showing.
pub fn disk_label(i: usize) -> String {
    format!("Disk {}", i + 1)
}

/// The disk a requester's text asks for: the one whose volume name it gives ("Please
/// insert volume CaptiveII_Disk2 in any drive"), else the one numbered as its "disk 2".
pub fn wanted_disk(text: &str, disks: &[Disk]) -> Option<usize> {
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let t = squash(text);
    // The longest matching name, so "Disk1" doesn't match "Disk10".
    let by_name = disks.iter().enumerate().filter(|(_, d)| !d.name.is_empty() && t.contains(&squash(&d.name))).max_by_key(|(_, d)| d.name.len()).map(|(i, _)| i);
    by_name.or_else(|| {
        let n = disk_number(text)? as usize;
        (1..=disks.len()).contains(&n).then(|| n - 1)
    })
}

/// The paths of the files on each disk, in lower case ("c/assign"; none for a disk that
/// isn't AmigaDOS's).
pub fn file_lists(disks: &[Disk]) -> Vec<Vec<String>> {
    fn walk(nodes: &[storage::Node], dir: &str, out: &mut Vec<String>) {
        for n in nodes {
            let path = format!("{dir}{}", n.name().to_lowercase());
            match n {
                storage::Node::File { .. } => out.push(path),
                storage::Node::Dir { children, .. } => walk(children, &format!("{path}/"), out),
            }
        }
    }
    disks
        .iter()
        .map(|d| {
            let mut out = Vec::new();
            if let Ok((_, nodes)) = storage::ffs::read_adf(&d.data) {
                walk(&nodes, "", &mut out);
            }
            out
        })
        .collect()
}

/// Which disk a file is needed from, when its path has no disk's name in it: "Game" (in
/// the current drawer, or a command), "LIBS:x.library" or ":s/startup-sequence". `now` is
/// the disk in, `before` the one the system was using until a person swapped them. None
/// if there's no telling, or the path names something else (a volume, DF0:, RAM:).
pub fn disk_needed(path: &str, lists: &[Vec<String>], now: usize, before: Option<usize>) -> Option<usize> {
    let path = path.to_lowercase();
    let (volume, file) = path.split_once(':').map_or((None, &path[..]), |(v, f)| (Some(v), f));
    let file = file.trim_matches('/');
    if file.is_empty() {
        return None;
    }
    let has = |i: usize, f: &str| lists.get(i).is_some_and(|l| l.iter().any(|x| x == f));
    // Commands, libraries and so on come from the drawers of the disk the system started
    // from (C:, LIBS: point there), whichever other disk has them too.
    let (own, system) = match volume {
        None => (None, format!("c/{file}")),
        Some("" | "sys") => (Some(file), String::new()),
        Some(v @ ("c" | "s" | "l" | "libs" | "devs" | "fonts")) => (None, format!("{v}/{file}")),
        Some(_) => return None,
    };
    let direct = |i: usize| match own {
        Some(f) => has(i, f),
        None if volume.is_none() => lists.get(i).is_some_and(|l| l.iter().any(|x| *x != system && x.strip_suffix(file).is_some_and(|d| d.is_empty() || d.ends_with('/')))),
        None => false,
    };
    // In the disk's top drawer it is surely meant; deeper down only if it's no command.
    if matches!(volume, None | Some("" | "sys")) && has(now, file) {
        return Some(now);
    }
    if let Some(b) = before.filter(|&b| has(b, &system)) {
        return Some(b);
    }
    if direct(now) {
        return Some(now);
    }
    let mut on = (0..lists.len()).filter(|&i| direct(i) || has(i, &system));
    match (on.next(), on.next()) {
        (Some(i), None) => Some(i),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_numbers_in_names() {
        assert_eq!(disk_number("Captive II - Liberation (1992)(Mindscape)[cr DLM][a](Disk 3 of 5).adf"), Some(3));
        assert_eq!(disk_number("e702c6c8-Captive_II_-_Liberation_1992Mindscapecr_DLMaDisk_1_of_5.zip"), Some(1));
        assert_eq!(disk_number("Game (Disk2).adf"), Some(2));
        assert_eq!(disk_number("Game.adf"), None);
    }

    #[test]
    fn files_tell_which_disk() {
        let list = |f: &[&str]| f.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let lists = [list(&["c/game", "s/startup-sequence", "intro"]), list(&["c/game", "data/level1", "map"]), list(&["data/level1", "map", "end", "hd/game"])];
        let needed = |p, now| disk_needed(p, &lists, now, Some(0));
        // A command comes from the disk started from, though another has it too.
        assert_eq!(needed("Game", 1), Some(0));
        assert_eq!(needed("Game", 2), Some(0));
        assert_eq!(needed("C:game", 1), Some(0));
        assert_eq!(needed(":S/Startup-Sequence", 2), Some(0));
        // A file on the disk put in stays with it.
        assert_eq!(needed("level1", 1), Some(1));
        assert_eq!(needed(":map", 2), Some(2));
        // One on just one other disk is needed from that; on several, there's no telling.
        assert_eq!(needed("end", 1), Some(2));
        assert_eq!(needed("map", 0), None);
        for p in ["nothing", "DF0:game", "RAM:game", "C:", ""] {
            assert_eq!(needed(p, 1), None, "{p}");
        }
    }

    #[test]
    fn requesters_name_disks() {
        let d = |n: &str| Disk { name: n.into(), data: Vec::new(), dirty: false };
        let disks = vec![d("CaptiveII_Disk1"), d("CaptiveII_Disk2"), d("Other")];
        assert_eq!(wanted_disk("Please insert volume\nCaptiveII_Disk2\nin any drive", &disks), Some(1));
        assert_eq!(wanted_disk("Please insert volume Other: in any drive", &disks), Some(2));
        assert_eq!(wanted_disk("Insert disk 1", &disks), Some(0));
        assert_eq!(wanted_disk("Please insert volume Work in any drive", &disks), None);
    }
}
