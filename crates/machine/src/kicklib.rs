//! The Kickstart images and relocation tables (.RTB) that WHDLoad "kickemu" slaves load
//! from Devs:Kickstarts, gathered from the user's ROM folders.
//!
//! Files already named the WHDLoad way (`kick34005.A500`, `kick34005.A500.RTB`, ...) are
//! used as they are. Other Kickstart ROMs (any file name, Amiga Forever encrypted ones
//! included when `rom.key` is beside them) are recognised by content and given their
//! WHDLoad name.

use std::path::{Path, PathBuf};

/// Known ROMs: CRC32 of the image -> WHDLoad file name.
const KNOWN: &[(u32, &str)] = &[
    (0xA6CE_1636, "kick33180.A500"),  // 1.2
    (0xC4F0_F55F, "kick34005.A500"),  // 1.3
    (0xC3BD_B240, "kick37175.A500"),  // 2.04
    (0x6C9B_07D2, "kick39106.A1200"), // 3.0
    (0xFC24_AE0D, "kick40063.A600"),  // 3.1
    (0x1483_A091, "kick40068.A1200"), // 3.1
    (0xD6BA_E334, "kick40068.A4000"), // 3.1
];

pub fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    !data.iter().fold(!0u32, |c, &b| table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

/// WHDLoad's name for a Kickstart image, if it is one.
pub fn whdload_name(rom: &[u8]) -> Option<String> {
    if rom.len() != 256 * 1024 && rom.len() != 512 * 1024 {
        return None;
    }
    if !crate::rom::checksum_ok(rom) {
        return None;
    }
    let crc = crc32(rom);
    if let Some((_, n)) = KNOWN.iter().find(|(c, _)| *c == crc) {
        return Some(n.to_string());
    }
    // Unknown dump: name it from its version, guessing the model.
    let v = crate::rom::kick_version(rom);
    let model = match (v.version, v.revision) {
        (..=37, _) => "A500",
        (40, 63) => "A600",
        _ => "A1200",
    };
    Some(format!("kick{}{:03}.{model}", v.version, v.revision))
}

/// Turn a Kickstart file as found on disk into the plain ROM image WHDLoad expects:
/// decrypt Amiga Forever ROMs (needs `rom.key`) and cut 512 KB dumps of 256 KB ROMs
/// (the same image twice) down to one copy.
pub fn normalise(data: &[u8], key: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut rom = crate::rom::decrypt(data, key).ok()?;
    if rom.len() == 512 * 1024 && rom[..256 * 1024] == rom[256 * 1024..] {
        rom.truncate(256 * 1024);
    }
    Some(rom)
}

/// Other dumps of the same Kickstart versions that WHDLoad does not accept in place of
/// the standard image (CRC32, description).
const VARIANTS: &[(u32, &str)] = &[
    (0xE0F3_7258, "the Amiga 3000 SuperKickstart version of 1.3"),
];

/// Problems with a Kickstart image named `name` (the WHDLoad way): None if it is the
/// standard ROM for that name, or if the name isn't one we know.
pub fn check(name: &str, rom: &[u8]) -> Option<String> {
    let (crc, _) = KNOWN.iter().find(|(_, n)| n.eq_ignore_ascii_case(name))?;
    if rom.starts_with(b"AMIROMTYPE1") {
        return Some(format!("{name} is an encrypted Amiga Forever ROM and rom.key was not found beside it"));
    }
    let got = crc32(rom);
    if got == *crc {
        return None;
    }
    let size = if name.to_ascii_lowercase().ends_with(".a500") { 262_144 } else { 524_288 };
    let what = VARIANTS.iter().find(|(c, _)| *c == got).map(|(_, d)| format!(", which is {d}")).unwrap_or_default();
    Some(format!("{name} is not the standard image (CRC32 {got:08X}{what}; WHDLoad needs the {size}-byte image with CRC32 {crc:08X})"))
}

fn is_whdload_kick_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    let Some(rest) = l.strip_prefix("kick") else { return false };
    let rest = rest.strip_suffix(".rtb").unwrap_or(rest);
    let Some((num, model)) = rest.split_once('.') else { return false };
    num.len() == 5 && num.bytes().all(|b| b.is_ascii_digit()) && model.starts_with('a') && model[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Every file under `dir` (subfolders included, links not followed), sorted.
pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Ok(t) = e.file_type() else { continue };
            if t.is_file() {
                out.push(e.path());
            } else if t.is_dir() && depth < 8 {
                walk(&e.path(), depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out
}

/// Collect Devs:Kickstarts from `main` (the machine's own Kickstart) and every file in
/// `dirs` and their subfolders. Returns (file name, contents), names unique
/// (case-insensitive).
///
/// When several files could supply the same name, the best one wins: first a file that
/// is the standard image for that name, then a file already named that way, and only
/// then any other ROM of that version (renamed). So a correctly named file is never
/// pushed aside by some other dump of the same Kickstart elsewhere in the folder.
pub fn collect(main: &[u8], dirs: &[PathBuf]) -> Vec<(String, Vec<u8>)> {
    // (name, contents, rank): lower rank is better.
    let mut found: Vec<(String, Vec<u8>, u8)> = Vec::new();
    let mut offer = |name: String, data: Vec<u8>, rank: u8| {
        match found.iter_mut().find(|(n, _, _)| n.eq_ignore_ascii_case(&name)) {
            Some(slot) if rank < slot.2 => *slot = (name, data, rank),
            Some(_) => {}
            None => found.push((name, data, rank)),
        }
    };
    let standard = |name: &str, rom: &[u8]| KNOWN.iter().any(|(c, n)| n.eq_ignore_ascii_case(name) && *c == crc32(rom));
    if let Some(n) = whdload_name(main) {
        let rank = if standard(&n, main) { 0 } else { 2 };
        offer(n, main.to_vec(), rank);
    }
    for dir in dirs {
        for path in files_under(dir) {
            let Some(fname) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            if path.metadata().map(|m| m.len() > 1024 * 1024).unwrap_or(true) {
                continue;
            }
            let Ok(data) = std::fs::read(&path) else { continue };
            let key = path.parent().and_then(|d| std::fs::read(d.join("rom.key")).ok());
            let named = is_whdload_kick_name(&fname);
            if named && fname.to_ascii_lowercase().ends_with(".rtb") {
                offer(fname, data, 1);
            } else if let Some(rom) = normalise(&data, key.as_deref()) {
                if named {
                    let rank = if standard(&fname, &rom) { 0 } else { 1 };
                    offer(fname, rom, rank);
                } else if let Some(n) = whdload_name(&rom) {
                    let rank = if standard(&n, &rom) { 0 } else { 2 };
                    offer(n, rom, rank);
                }
            }
        }
    }
    found.into_iter().map(|(n, d, _)| (n, d)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_whdload_kick_name("kick34005.A500"));
        assert!(is_whdload_kick_name("kick34005.A500.RTB"));
        assert!(is_whdload_kick_name("KICK40068.A1200.rtb"));
        assert!(!is_whdload_kick_name("kick31.rom"));
        assert!(!is_whdload_kick_name("kickstart.A500"));
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn doubled_dump_is_cut_and_checked() {
        let mut rom = vec![0u8; 256 * 1024];
        rom[12..16].copy_from_slice(&[0, 34, 0, 5]);
        crate::rom::fix_checksum(&mut rom);
        let doubled = [rom.clone(), rom.clone()].concat();
        assert_eq!(normalise(&doubled, None).unwrap(), rom);
        assert!(check("kick34005.A500", &rom).unwrap().contains("not the standard image"));
        assert_eq!(check("kick99999.A500", &rom), None);
    }

    #[test]
    fn collects_and_renames() {
        let dir = std::env::temp_dir().join(format!("kicklib{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A synthetic 256 KB 1.3-style ROM with a valid checksum and an unknown CRC.
        let mut rom = vec![0u8; 256 * 1024];
        rom[12..16].copy_from_slice(&[0, 34, 0, 5]);
        rom[100] = 0x42;
        crate::rom::fix_checksum(&mut rom);
        std::fs::write(dir.join("Amiga 1.3.rom"), &rom).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/kick34005.A500.RTB"), b"rtb").unwrap();
        std::fs::write(dir.join("notes.txt"), b"hello").unwrap();
        let mut main = vec![0u8; 512 * 1024];
        main[12..16].copy_from_slice(&[0, 40, 0, 68]);
        crate::rom::fix_checksum(&mut main);
        let lib = collect(&main, &[dir.clone()]);
        let names: Vec<&str> = lib.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["kick40068.A1200", "kick34005.A500", "kick34005.A500.RTB"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn correctly_named_file_beats_other_dumps() {
        let dir = std::env::temp_dir().join(format!("kickprio{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Z")).unwrap();
        // Another 34.5 dump (e.g. the A3000 one), found first in the folder walk...
        let mut other = vec![0u8; 256 * 1024];
        other[12..16].copy_from_slice(&[0, 34, 0, 5]);
        other[200] = 7;
        crate::rom::fix_checksum(&mut other);
        std::fs::write(dir.join("A Kickstart v1.3 (A3000).rom"), &other).unwrap();
        // ...and the file named the WHDLoad way, deeper down.
        let mut named = other.clone();
        named[200] = 9;
        crate::rom::fix_checksum(&mut named);
        std::fs::write(dir.join("Z/kick34005.A500"), &named).unwrap();
        let lib = collect(&[], &[dir.clone()]);
        assert_eq!(lib.len(), 1);
        assert_eq!(lib[0].1, named);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn users_files_are_used_as_they_are() {
        let Ok(d) = std::env::var("AMIGA_KICKSTARTS") else { return };
        let lib = collect(&[], &[PathBuf::from(d)]);
        let names: Vec<&str> = lib.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.len(), 4, "{names:?}");
        for (n, d) in &lib {
            assert_eq!(check(n, d), None, "{n}");
        }
    }

    #[test]
    fn real_a1200_rom_is_recognised() {
        let Ok(k) = std::env::var("AMIGA_KICK") else { return };
        let rom = std::fs::read(k).unwrap();
        assert_eq!(whdload_name(&rom).as_deref(), Some("kick40068.A1200"));
    }
}
