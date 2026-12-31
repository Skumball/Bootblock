//! What a snapshot may refer to instead of storing: the game's own files (WHDLoad
//! preloads them into memory, and they are on the hard disk), plus WHDLoad itself and
//! the Kickstart ROM. The snapshot lists the files with their sizes and fingerprints;
//! loading reads them again and checks they haven't changed. WHDLoad comes from the
//! user's WHDLoad folder, so the list starts with which one (a snapshot needs the same
//! one to load). A file the game later
//! overwrites (a save, a high-score table) is kept first in the game's snapshot folder
//! (`preserve`), so older snapshots that used it still load.

use std::path::Path;

/// At most this much of a game folder is used (a folder with videos or extras in it
/// would otherwise make saving slow).
const MAX_TOTAL: u64 = 96 << 20;

/// A file used: path inside the game's folder ('/' separated), size, fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefFile {
    pub path: String,
    pub size: u64,
    pub hash: u64,
    /// The snapshot copies from it (else only its size matters, to keep the layout).
    pub used: bool,
}

/// The list's first entry names the WHDLoad used: this, then its version.
const WHDLOAD_MARK: char = '\u{1}';

/// Snapshots from before WHDLoad was the user's own used the WHDLoad 20.0 (build 7051)
/// built into Bootblock then: its size and fingerprint.
const OLD_WHDLOAD: (u64, u64) = (161_031, 0xF1C2_B749_42E6_8CA0);

fn whdload_entry(whdload: &[u8]) -> RefFile {
    let version = crate::whdload::whdload_version(whdload).unwrap_or_else(|| "WHDLoad".into());
    RefFile { path: format!("{WHDLOAD_MARK}{version}"), size: whdload.len() as u64, hash: fingerprint(whdload), used: true }
}

fn is_whdload_entry(f: &RefFile) -> bool {
    f.path.starts_with(WHDLOAD_MARK)
}

fn fingerprint(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3))
}

/// The game folder's files to refer to, and the dictionary they make (with `whdload`
/// and `kick` in front).
pub fn build(game_dir: &Path, whdload: &[u8], kick: &[u8]) -> (Vec<RefFile>, Vec<u8>) {
    let mut paths = Vec::new();
    collect(game_dir, "", &mut paths, 0);
    paths.sort();
    let mut files = vec![whdload_entry(whdload)];
    let mut data = base(whdload, kick);
    let mut total = 0;
    for rel in paths {
        let Ok(bytes) = std::fs::read(game_dir.join(&rel)) else { continue };
        if total + bytes.len() as u64 > MAX_TOTAL {
            continue;
        }
        total += bytes.len() as u64;
        files.push(RefFile { path: rel, size: bytes.len() as u64, hash: fingerprint(&bytes), used: false });
        data.extend_from_slice(&bytes);
    }
    (files, data)
}

/// Mark the files a snapshot copies from, given its record of used dictionary chunks
/// (`snap::lz::compress_tracked`).
pub fn mark_used(files: &mut [RefFile], kick: &[u8], used: &[bool]) {
    let chunk = snap::lz::USED_CHUNK as u64;
    let whdload = files.iter().find(|f| is_whdload_entry(f)).map_or(0, |f| f.size);
    let mut at = whdload + kick.len() as u64;
    for f in files.iter_mut().filter(|f| !is_whdload_entry(f)) {
        let (a, b) = (at / chunk, (at + f.size.max(1) - 1) / chunk);
        f.used = f.size > 0 && (a..=b).any(|c| used.get(c as usize).copied().unwrap_or(false));
        at += f.size;
    }
}

/// The dictionary for `files` (from a snapshot), read again from the game folder (or,
/// for a file that has changed since, from the copy kept in `kept`), with the WHDLoad
/// it was made with from `whdloads` (those in the WHDLoad folder); an error naming the
/// first file that is needed and can't be found as it was.
pub fn rebuild(game_dir: &Path, whdloads: &[Vec<u8>], kick: &[u8], files: &[RefFile], kept: Option<&Path>) -> Result<Vec<u8>, String> {
    let (want, name) = match files.iter().find(|f| is_whdload_entry(f)) {
        Some(f) => ((f.size, f.hash), f.path[WHDLOAD_MARK.len_utf8()..].to_string()),
        None => (OLD_WHDLOAD, "WHDLoad 20.0 (build 7051, which Bootblock used to include)".to_string()),
    };
    // (A game that boots by itself runs without WHDLoad: none.)
    let whdload = whdloads
        .iter()
        .map(Vec::as_slice)
        .chain([&[][..]])
        .find(|d| (d.len() as u64, fingerprint(d)) == want)
        .ok_or_else(|| format!("it was made with {name}; put that version in the WHDLoad folder (as WHDLoad.old, say) to load it"))?;
    let mut data = base(whdload, kick);
    for f in files.iter().filter(|f| !is_whdload_entry(f)) {
        if !f.used {
            data.resize(data.len() + f.size as usize, 0);
            continue;
        }
        let matches = |b: &Vec<u8>| b.len() as u64 == f.size && fingerprint(b) == f.hash;
        let bytes = std::fs::read(game_dir.join(&f.path))
            .ok()
            .filter(matches)
            .or_else(|| std::fs::read(kept?.join(kept_name(f.hash))).ok().filter(matches))
            .ok_or_else(|| format!("the game's file {} has changed since", f.path))?;
        data.extend_from_slice(&bytes);
    }
    Ok(data)
}

/// Keep `old`, the contents of a game file about to be overwritten, in `kept` (the
/// game's snapshot folder) for snapshots that refer to it.
pub fn preserve(kept: &Path, old: &[u8]) -> std::io::Result<()> {
    let path = kept.join(kept_name(fingerprint(old)));
    if path.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(kept)?;
    std::fs::write(path, old)
}

/// The name a file is kept under (see `preserve`).
pub fn kept_name(hash: u64) -> String {
    format!("{hash:016x}.kept")
}

fn base(whdload: &[u8], kick: &[u8]) -> Vec<u8> {
    let mut d = Vec::with_capacity(kick.len() + whdload.len());
    d.extend_from_slice(whdload);
    d.extend_from_slice(kick);
    d
}

fn collect(dir: &Path, rel: &str, out: &mut Vec<String>, depth: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        match e.file_type() {
            Ok(t) if t.is_dir() && depth < 8 => collect(&e.path(), &r, out, depth + 1),
            Ok(t) if t.is_file() => out.push(r),
            _ => {}
        }
    }
}

/// The list as bytes (stored in the snapshot) and back.
pub fn encode(files: &[RefFile]) -> Vec<u8> {
    let mut w = snap::Writer::default();
    w.put(&files.len());
    for f in files {
        snap::Bytes::save(f.path.as_bytes(), &mut w);
        w.put(&(f.size, f.hash, f.used));
    }
    w.buf
}

pub fn decode(data: &[u8]) -> snap::Result<Vec<RefFile>> {
    let mut r = snap::Reader::new(data);
    let mut n = 0usize;
    r.get(&mut n)?;
    let mut files = Vec::new();
    for _ in 0..n.min(100_000) {
        let mut p = Vec::new();
        snap::Bytes::load(&mut p, &mut r)?;
        let mut sh = (0u64, 0u64, false);
        r.get(&mut sh)?;
        files.push(RefFile { path: String::from_utf8_lossy(&p).into_owned(), size: sh.0, hash: sh.1, used: sh.2 });
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whdload(ver: &str, fill: u8) -> Vec<u8> {
        let mut d = vec![0, 0, 3, 0xF3];
        d.extend_from_slice(format!("$VER: WHDLoad {ver} (x)\0").as_bytes());
        d.resize(3000, fill);
        d
    }

    #[test]
    fn changed_files_are_caught_unless_unused_or_kept() {
        let dir = std::env::temp_dir().join(format!("snapref{}", std::process::id()));
        let kept = dir.join("kept");
        std::fs::create_dir_all(dir.join("game/data")).unwrap();
        let game = dir.join("game");
        std::fs::write(game.join("data/level1"), vec![1u8; 40_000]).unwrap();
        std::fs::write(game.join("highscores"), vec![2u8; 100]).unwrap();
        let kick = vec![9u8; 16];
        let wh = whdload("20.1", 5);
        let whs = [wh.clone()];
        let (mut files, dict) = build(&game, &wh, &kick);
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["\u{1}WHDLoad 20.1", "data/level1", "highscores"]);
        // Say the snapshot used both.
        mark_used(&mut files, &kick, &vec![true; dict.len().div_ceil(snap::lz::USED_CHUNK)]);
        assert!(files.iter().all(|f| f.used));
        assert_eq!(decode(&encode(&files)).unwrap(), files);
        assert_eq!(rebuild(&game, &whs, &kick, &files, Some(&kept)).unwrap(), dict);
        // The game overwrites its high scores: the old ones are kept first.
        preserve(&kept, &std::fs::read(game.join("highscores")).unwrap()).unwrap();
        std::fs::write(game.join("highscores"), vec![3u8; 100]).unwrap();
        assert_eq!(rebuild(&game, &whs, &kick, &files, Some(&kept)).unwrap(), dict);
        // A changed file nothing kept is an error naming it...
        std::fs::write(game.join("data/level1"), vec![4u8; 40_000]).unwrap();
        assert!(rebuild(&game, &whs, &kick, &files, Some(&kept)).unwrap_err().contains("data/level1"));
        // ...unless the snapshot didn't use it.
        files[1].used = false;
        assert!(rebuild(&game, &whs, &kick, &files, Some(&kept)).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_snapshot_needs_the_whdload_it_was_made_with() {
        let dir = std::env::temp_dir().join(format!("snapref_wh{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kick = vec![9u8; 16];
        let (old, new) = (whdload("20.0", 1), whdload("20.1", 2));
        let (files, dict) = build(&dir, &old, &kick);
        // Found among the WHDLoad folder's programs, whichever is the one in use.
        assert_eq!(rebuild(&dir, &[new.clone(), old.clone()], &kick, &files, None).unwrap(), dict);
        // Not there: says which version it needs.
        let e = rebuild(&dir, &[new.clone()], &kick, &files, None).unwrap_err();
        assert!(e.contains("WHDLoad 20.0"), "{e}");
        // A snapshot from before (no WHDLoad entry) needs the one that was built in.
        let e = rebuild(&dir, &[new], &kick, &[], None).unwrap_err();
        assert!(e.contains("build 7051"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
