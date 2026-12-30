//! WHDLoad support: slave header parsing, game folder scanning, and the boot disk that
//! launches a game.

use std::path::{Path, PathBuf};

use storage::Node;

/// The WHDLoad program's version, if `data` is one ("WHDLoad 20.1"): an AmigaDOS
/// program whose version string names WHDLoad itself (not WHDLoadCD32 or its VFS).
pub fn whdload_version(data: &[u8]) -> Option<String> {
    if data.get(..4) != Some(&[0, 0, 3, 0xF3]) {
        return None;
    }
    let tag = b"$VER: WHDLoad ";
    let at = data.windows(tag.len()).position(|w| w == tag)? + tag.len();
    let rest = &data[at..];
    let end = rest.iter().position(|&c| c == b' ' || c == 0 || c == b'\n').unwrap_or(rest.len().min(12));
    let v = std::str::from_utf8(&rest[..end]).ok()?;
    v.starts_with(|c: char| c.is_ascii_digit()).then(|| format!("WHDLoad {v}"))
}

/// The WHDLoad programs in `dir` and its subfolders (from the WHDLoad archive at
/// whdload.de: its C/WHDLoad), the one to use first: named WHDLoad, in a C folder if
/// there's a choice, then any others, newest first (older ones by other names, such as
/// "WHDLoad.20.0", still load snapshots made with them).
pub fn find_whdload(dir: &Path) -> Vec<Vec<u8>> {
    let mut found: Vec<(u8, String, Vec<u8>)> = Vec::new();
    for p in crate::kicklib::files_under(dir) {
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        let lower = name.to_ascii_lowercase();
        if !lower.starts_with("whdload") || lower.ends_with(".info") || std::fs::metadata(&p).map_or(true, |m| m.len() > 4 << 20) {
            continue;
        }
        let Ok(data) = std::fs::read(&p) else { continue };
        let Some(version) = whdload_version(&data) else { continue };
        let in_c = p.parent().and_then(|d| d.file_name()).is_some_and(|d| d.eq_ignore_ascii_case("c"));
        let rank = match (lower == "whdload", in_c) {
            (true, true) => 0,
            (true, false) => 1,
            _ => 2,
        };
        if !found.iter().any(|(_, _, d)| *d == data) {
            found.push((rank, version, data));
        }
    }
    // Ranked, then the newest version first ("20.1" after "20.0", "9" before "10").
    let key = |v: &str| v.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| key(&b.1).cmp(&key(&a.1))));
    found.into_iter().map(|(_, _, d)| d).collect()
}

/// Address the EmuQuit program writes to when WHDLoad has returned to AmigaOS.
pub const EXIT_SIGNAL_ADDR: u32 = 0x00EF_0000;
pub const EXIT_SIGNAL_VALUE: u32 = 0x454D_5551; // "EMUQ"

/// A tiny AmigaDOS executable: `move.l #"EMUQ",$EF0000 / moveq #0,d0 / rts`.
pub fn emuquit_program() -> Vec<u8> {
    hunk_program(&[0x23FC, 0x454D, 0x5551, 0x00EF, 0x0000, 0x7000, 0x4E75, 0x4E71])
}

/// A one-hunk Amiga executable of `code` (position-independent, no relocations).
fn hunk_program(code: &[u16]) -> Vec<u8> {
    let longs = code.len().div_ceil(2) as u32;
    let mut f = Vec::new();
    for v in [0x3F3u32, 0, 1, 0, 0, longs, 0x3E9, longs] {
        f.extend_from_slice(&v.to_be_bytes());
    }
    for w in code {
        f.extend_from_slice(&w.to_be_bytes());
    }
    if code.len() % 2 == 1 {
        f.extend_from_slice(&[0, 0]);
    }
    f.extend_from_slice(&0x3F2u32.to_be_bytes());
    f
}

/// Bootblock's own small Assign for launch scripts (Workbench's isn't on the boot disk):
/// "Assign NAME: PATH" points NAME: at PATH (relative to the current directory), and
/// "Assign NAME: REMOVE" takes it away. Nothing else (no ADD, DEFER or lists). Calls
/// dos.library's Lock and AssignLock; a path that can't be found is a warning (5), so a
/// launch script carries on.
pub fn assign_program() -> Vec<u8> {
    hunk_program(&[0x48E7, 0x3F3E, 0x2448, 0x2600, 0x47F2, 0x3800, 0x7E05, 0xB5CB, 0x6400, 0x00D4, 0x0C12, 0x0020, 0x6706, 0x0C12, 0x0009, 0x6604, 0x528A, 0x60EA, 0x284A, 0xB5CB, 0x6400, 0x00BC, 0x0C12, 0x003A, 0x670C, 0x0C12, 0x000A, 0x6700, 0x00AE, 0x528A, 0x60E8, 0x421A, 0xB5CB, 0x6400, 0x00A2, 0x0C12, 0x0020, 0x6706, 0x0C12, 0x0009, 0x6604, 0x528A, 0x60EA, 0x0C12, 0x0022, 0x6602, 0x528A, 0x2A4A, 0xB5CB, 0x641E, 0x1012, 0x0C00, 0x0020, 0x6716, 0x0C00, 0x0009, 0x6710, 0x0C00, 0x000A, 0x670A, 0x0C00, 0x0022, 0x6704, 0x528A, 0x60DE, 0x4212, 0x2C78, 0x0004, 0x43FA, 0x0064, 0x7024, 0x4EAE, 0xFDD8, 0x4A80, 0x6750, 0x2C40, 0x204D, 0x43FA, 0x005E, 0x1018, 0x0200, 0x00DF, 0x1219, 0xB001, 0x6610, 0x4A01, 0x66F0, 0x220C, 0x7400, 0x4EAE, 0xFD9C, 0x7E00, 0x6022, 0x220D, 0x74FE, 0x4EAE, 0xFFAC, 0x2800, 0x6716, 0x220C, 0x2404, 0x4EAE, 0xFD9C, 0x4A80, 0x6704, 0x7E00, 0x6006, 0x2204, 0x4EAE, 0xFFA6, 0x224E, 0x2C78, 0x0004, 0x4EAE, 0xFE62, 0x2007, 0x4CDF, 0x7CFC, 0x4E75, 0x646F, 0x732E, 0x6C69, 0x6272, 0x6172, 0x7900, 0x5245, 0x4D4F, 0x5645, 0x0000, 0x0000])
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slave {
    pub version: u16,
    pub flags: u16,
    pub base_mem: u32,
    pub exp_mem: u32,
    pub quit_key: u8,
    pub name: String,
    pub copyright: String,
    pub info: String,
    /// Kickstart images a kickemu slave accepts (any one will do), from Devs:Kickstarts,
    /// e.g. "kick40068.a1200"; none for other slaves.
    pub kick_names: Vec<String>,
    pub kick_size: u32,
}

fn be16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(o)?, *d.get(o + 1)?]))
}
fn be32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*d.get(o)?, *d.get(o + 1)?, *d.get(o + 2)?, *d.get(o + 3)?]))
}

/// Parse a slave file (an AmigaDOS hunk executable whose first hunk starts with the
/// WHDLoad slave header).
pub fn parse_slave(file: &[u8]) -> Option<Slave> {
    if be32(file, 0)? != 0x3F3 || be32(file, 4)? != 0 {
        return None;
    }
    let first = be32(file, 12)?;
    let last = be32(file, 16)?;
    let mut o = 20 + 4 * (last - first + 1) as usize;
    if be32(file, o)? & 0x3FFF_FFFF != 0x3E9 {
        return None; // first hunk must be code
    }
    let longs = be32(file, o + 4)? as usize;
    o += 8;
    let h = file.get(o..o + longs * 4)?;
    if h.get(4..12)? != b"WHDLOADS" {
        return None;
    }
    let s = |off: u16| -> String {
        if off == 0 || off as usize >= h.len() {
            return String::new();
        }
        let start = off as usize;
        let end = h[start..].iter().position(|&c| c == 0).map_or(h.len(), |p| start + p);
        h[start..end].iter().map(|&c| c as char).collect()
    };
    let version = be16(h, 12)?;
    let mut sl = Slave {
        version,
        flags: be16(h, 14)?,
        base_mem: be32(h, 16)?,
        ..Default::default()
    };
    if version >= 4 {
        sl.quit_key = h[31];
    }
    if version >= 8 {
        sl.exp_mem = be32(h, 32)?;
    }
    if version >= 10 {
        sl.name = clean_title(&s(be16(h, 36)?));
        sl.copyright = s(be16(h, 38)?);
        sl.info = s(be16(h, 40)?);
    }
    if version >= 16 {
        // Slaves store e.g. "34005.a500"; WHDLoad loads Devs:Kickstarts/kick34005.a500.
        let full = |n: String| if n.to_ascii_lowercase().starts_with("kick") { n } else { format!("kick{n}") };
        let kn = be16(h, 42)?;
        let kick_crc = be16(h, 48)?;
        if kn != 0 {
            if kick_crc == 0xFFFF {
                // A table of (CRC16, name offset) pairs ending with a zero CRC: the slave
                // supports several Kickstarts.
                let mut o = kn as usize;
                while let (Some(crc), Some(name)) = (be16(h, o), be16(h, o + 2)) {
                    if crc == 0 {
                        break;
                    }
                    let n = s(name);
                    if !n.is_empty() {
                        sl.kick_names.push(full(n));
                    }
                    o += 4;
                }
            } else {
                let name = s(kn);
                if !name.is_empty() {
                    sl.kick_names.push(full(name));
                }
            }
        }
        sl.kick_size = be32(h, 44)?;
    } else {
        // Older slaves have no place to say so: they ask WHDLoad for the image themselves
        // once they run, by a name somewhere in their code (King's Quest 6).
        sl.kick_names = kick_names_in(h);
    }
    Some(sl)
}

/// Kickstart image names in a slave's code: "34005.a500", with or without "kick" before it.
fn kick_names_in(code: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (i, w) in code.windows(8).enumerate() {
        let number = w[..5].iter().all(u8::is_ascii_digit) && (i == 0 || !code[i - 1].is_ascii_digit());
        if number && w[5] == b'.' && w[6].eq_ignore_ascii_case(&b'a') && w[7].is_ascii_digit() {
            let model = code[i + 7..].iter().take_while(|c| c.is_ascii_digit()).count();
            let name: String = "kick".chars().chain(code[i..i + 7 + model].iter().map(|&c| c as char)).collect();
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                names.push(name);
            }
        }
    }
    names
}

/// A WHDLoad game found in the games folder.
#[derive(Clone, Debug)]
pub struct Game {
    /// The game's drawer on the host.
    pub dir: PathBuf,
    /// Slave file name inside the drawer; for a folder of programs, the program to
    /// start (empty until one is chosen).
    pub slave_file: String,
    pub slave: Slave,
    /// Not a WHDLoad install: a plain hard-disk copy of a game or program, started by
    /// booting its folder and running one of `programs`.
    pub self_boot: bool,
    /// The folder's programs: executables with a Workbench tool icon beside them.
    pub programs: Vec<String>,
    /// A game on floppy disks: its images in disk order (see `floppies`), booted from
    /// the first in DF0: with no hard disk.
    pub floppies: Vec<PathBuf>,
}

impl Game {
    pub fn title(&self) -> &str {
        if self.slave.name.is_empty() {
            self.dir.file_name().and_then(|n| n.to_str()).unwrap_or("?")
        } else {
            &self.slave.name
        }
    }
}

/// A slave's game name without the decoration installers like to add: symbols around
/// it ("-* Speedball 2 *-", "--<> Cannon Fodder <>--", "-)Dragons Breath(-") and letter
/// spacing ("S P E E D B A L L  2" becomes "SPEEDBALL 2"), so the game files under its
/// real first letter. Empty if nothing is left (the folder name is used instead).
pub fn clean_title(raw: &str) -> String {
    const EDGE: &[char] = &['*', '-', '<', '>', '+', '=', '~', '#', '_', '|', ':', '/', '\\', '^', '`'];
    let mut t = raw.trim();
    loop {
        let before = t.len();
        t = t.trim_matches(|c: char| c.is_whitespace() || EDGE.contains(&c));
        // Brackets facing outwards (")Name(") are decoration too.
        t = t.trim_start_matches([')', ']', '}']).trim_end_matches(['(', '[', '{']);
        if t.len() == before {
            break;
        }
    }
    // Words are separated by two or more spaces where the letters are spaced out.
    let words: Vec<String> = t
        .split("  ")
        .filter(|w| !w.trim().is_empty())
        .map(|w| {
            let parts: Vec<&str> = w.split_whitespace().collect();
            if parts.len() >= 3 && parts.iter().all(|p| p.chars().count() == 1) {
                parts.concat()
            } else {
                parts.join(" ")
            }
        })
        .collect();
    title_case(&words.join(" "))
}

/// Words run together in CamelCase pulled apart ("SuperStardustAGA" -> "Super Stardust
/// AGA", "Xenon2" -> "Xenon 2"), and every word
/// started with a capital ("lotus turbo challenge" -> "Lotus Turbo Challenge"; a long
/// all-capitals word "SPEEDBALL" -> "Speedball"). Short capitals stay (AGA, ECS, CD32,
/// II), and so do words styled on purpose ("WiZKiD", "McDonald").
pub fn title_case(title: &str) -> String {
    // "&" and "+" between words stand apart ("Bloodwych&ExtendedLevels").
    let spaced = title.replace('&', " & ").replace('+', " + ");
    spaced.split_whitespace().map(split_word).flat_map(|w| w.split(' ').map(capitalise).collect::<Vec<_>>()).collect::<Vec<_>>().join(" ")
}

/// A word with punctuation in it ("R-Type", "Bard'sTale"): each run of letters and
/// digits split as `split_camel` does, the punctuation kept where it is.
fn split_word(word: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if !run.is_empty() {
            out.push_str(&split_camel(run).join(" "));
            run.clear();
        }
    };
    for c in word.chars() {
        if c.is_alphanumeric() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out.split(' ').flat_map(aga_apart).collect::<Vec<_>>().join(" ")
}

/// "AGA" at the end of a run of capitals stands apart ("TAAGA" -> "TA AGA", "CD32AGA"
/// -> "CD32 AGA"); a short word that merely ends so ("SAGA") is left alone.
fn aga_apart(part: &str) -> Vec<String> {
    if let Some(before) = part.strip_suffix("AGA") {
        if before.len() >= 2 && before.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            return vec![before.to_string(), "AGA".to_string()];
        }
    }
    vec![part.to_string()]
}

/// One word, split where it runs CamelCase words together, or a word and a number;
/// unchanged unless every part is a real word: a capital and small letters, capitals
/// (an acronym such as AGA or II), a number, or a number and a letter ("3D", "F29").
fn split_camel(word: &str) -> Vec<String> {
    if word.is_empty() || !word.chars().all(char::is_alphanumeric) {
        return vec![word.to_string()];
    }
    // In capitals throughout ("F1GP", "AB3D", "SWIV"): only a number after a word comes
    // off ("SPEEDBALL2" -> "SPEEDBALL 2").
    if !word.chars().any(char::is_lowercase) {
        let letters = word.trim_end_matches(|c: char| c.is_ascii_digit());
        if letters.len() >= 3 && letters.len() < word.len() && letters.chars().all(char::is_alphabetic) {
            return vec![letters.to_string(), word[letters.len()..].to_string()];
        }
        return vec![word.to_string()];
    }
    let mut parts = folder_words(word);
    let digits = |p: &str| p.chars().all(|c| c.is_ascii_digit());
    // "3D" run into capitals after it ("AlienBreed3DAGA"): the D belongs to the number.
    let mut i = 0;
    while i + 1 < parts.len() {
        if digits(&parts[i]) && parts[i + 1].len() > 1 && parts[i + 1].starts_with('D') && parts[i + 1].chars().all(char::is_uppercase) {
            let rest = parts[i + 1][1..].to_string();
            parts[i].push('D');
            parts[i + 1] = rest;
        }
        i += 1;
    }
    let one_capital = |p: &str| p.chars().count() == 1 && p.chars().all(char::is_uppercase);
    let mut i = 0;
    while i + 1 < parts.len() {
        let (a, b) = (&parts[i], &parts[i + 1]);
        // Kept together: name prefixes ("McDonald", "MacLeans"), a number and a letter
        // ("3D"), a letter and a number ("F29").
        let join = (matches!(a.as_str(), "Mc" | "Mac") && b.starts_with(|c: char| c.is_uppercase()))
            || (digits(a) && b.chars().count() == 1 && b.chars().all(char::is_alphabetic))
            || (one_capital(a) && digits(b));
        if join {
            let b = parts.remove(i + 1);
            parts[i].push_str(&b);
        } else {
            i += 1;
        }
    }
    let capitalised = |p: &str| {
        let p = ["Mc", "Mac"].iter().find_map(|m| p.strip_prefix(m).filter(|r| r.starts_with(|c: char| c.is_uppercase()))).unwrap_or(p);
        let mut c = p.chars();
        c.next().is_some_and(char::is_uppercase) && p.chars().count() >= 2 && c.all(char::is_lowercase)
    };
    let acronym = |p: &str| p.chars().count() >= 2 && p.chars().all(|c| c.is_uppercase() || c.is_ascii_digit()) && p.chars().any(char::is_alphabetic);
    // A one-letter word ("BeneathASteelSky", "BubbaNStix") counts when a word follows it.
    let ok = parts.len() > 1
        && parts.iter().enumerate().all(|(k, p)| {
            capitalised(p)
                || acronym(p)
                || digits(p)
                || (k == 0 && p.chars().all(char::is_lowercase))
                || (one_capital(p) && parts.get(k + 1).is_some_and(|n| capitalised(n)))
        });
    if ok {
        parts
    } else {
        vec![word.to_string()]
    }
}

/// A word with a capital first letter; a long word in capitals in title case instead.
fn capitalise(word: &str) -> String {
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    let all_caps = letters > 0 && word.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase);
    let mut out = String::new();
    let mut first = true;
    for c in word.chars() {
        if c.is_alphabetic() {
            if first {
                out.extend(c.to_uppercase());
                first = false;
            } else if all_caps && letters > 4 {
                out.extend(c.to_lowercase());
            } else {
                out.push(c);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Look for a slave directly inside `dir`.
pub fn game_in_dir(dir: &Path) -> Option<Game> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.to_ascii_lowercase().ends_with(".slave") {
            let data = std::fs::read(e.path()).ok()?;
            if let Some(mut slave) = parse_slave(&data) {
                // Listed under its folder's name (installers name folders well: version
                // tags such as AGA, and the game's own styling); the slave's name only
                // if the folder's gives nothing.
                let folder = dir.file_name().and_then(|n| n.to_str()).map(folder_title).unwrap_or_default();
                if !folder.is_empty() {
                    slave.name = folder;
                }
                return Some(Game { dir: dir.to_path_buf(), slave_file: name, slave, self_boot: false, programs: Vec::new(), floppies: Vec::new() });
            }
        }
    }
    // No slave: a folder of programs, each with a Workbench tool icon.
    let programs = programs_in(dir);
    let name = dir.file_name()?.to_str()?;
    let slave = Slave { name: folder_title(name), ..Default::default() };
    if programs.is_empty() {
        // No programs either: floppy disk images.
        let floppies = crate::floppies::images_in(dir);
        if floppies.is_empty() {
            return None;
        }
        // The floppy mark says it's on floppies: "Elite (Floppy)" is listed as "Elite".
        let slave = Slave { name: without_floppy_word(&slave.name), ..slave };
        return Some(Game { dir: dir.to_path_buf(), slave_file: String::new(), slave, self_boot: true, programs, floppies });
    }
    let only = if programs.len() == 1 { programs[0].clone() } else { String::new() };
    Some(Game { dir: dir.to_path_buf(), slave_file: only, slave, self_boot: true, programs, floppies: Vec::new() })
}

/// Programs in `dir`: files that are Amiga executables and have a tool icon (an .info
/// of type WBTOOL) beside them, and launch scripts with a project icon that IconX runs
/// (as games installed to hard disk often start: assigns, then the program). Sorted by
/// name.
pub fn programs_in(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.filter_map(Result::ok) {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(base) = name.strip_suffix(".info").or_else(|| name.strip_suffix(".INFO")) else { continue };
        let Ok(info) = std::fs::read(e.path()) else { continue };
        // DiskObject magic $E310 and do_Type 3 (WBTOOL), or 4 (WBPROJECT) for IconX.
        if info.len() < 49 || info[0..2] != [0xE3, 0x10] || !matches!(info[48], 3 | 4) {
            continue;
        }
        let Some(exe) = find_ci(dir, base).filter(|p| p.is_file()) else { continue };
        let ok = if info[48] == 3 {
            is_executable(&exe)
        } else {
            let tool = icon_default_tool(&info).unwrap_or_default();
            let tool = tool.rsplit([':', '/']).next().unwrap_or("");
            tool.eq_ignore_ascii_case("iconx") && !is_executable(&exe)
        };
        if ok {
            out.push(exe.file_name().unwrap_or_default().to_string_lossy().into_owned());
        }
    }
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// Whether `path` is an Amiga executable (starts with a hunk header).
fn is_executable(path: &Path) -> bool {
    let mut head = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok() && head == [0, 0, 3, 0xF3]
}

/// The startup-sequence Bootblock puts on a folder of programs: run the chosen one, then
/// return to the game list when it quits. A launch script (`script`, run by IconX from
/// its icon) is carried out line by line instead; a command the boot disk lacks doesn't
/// stop it.
fn program_startup(program: &str, script: Option<&str>) -> String {
    match script {
        Some(s) => format!("; Generated by Bootblock from \"{program}\"\nFailAt 21\nStack 20000\n{}\nEmuQuit\n", s.trim_end()),
        None => format!("; Generated by Bootblock\nStack 20000\n\"{program}\"\nEmuQuit\n"),
    }
}

/// `name` in `dir`, ignoring case (Amiga file names are case-insensitive).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.filter_map(Result::ok).map(|e| e.path()).find(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name))
    })
}

/// A readable title from a folder name: "3DConstructionKitII" -> "3D Construction Kit
/// II", "SuperStardustAGA" -> "Super Stardust AGA", "Xenon2" -> "Xenon 2"; underscores
/// as spaces, and every word starting with a capital (see `title_case`). A name with
/// only its first letter a capital ("Superfrog") or styled on purpose ("WiZKiD") stays
/// as it is.
/// A floppy game's title without a "Floppy" or "Floppies" note at its end ("Elite
/// (Floppy)", "Elite [Floppies]", "Elite - Floppy", "Elite Floppy").
fn without_floppy_word(title: &str) -> String {
    let t = title.trim_end();
    for word in ["floppy disks", "floppy disk", "floppies", "floppy"] {
        let lower = t.to_lowercase();
        let stripped = [format!("({word})"), format!("[{word}]"), word.to_string()].into_iter().find_map(|end| lower.strip_suffix(&end).map(|r| r.len()));
        if let Some(n) = stripped {
            let rest = t[..n].trim_end().trim_end_matches(['-', ',', ':']).trim_end();
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    t.to_string()
}

pub fn folder_title(name: &str) -> String {
    title_case(&name.replace('_', " "))
}

/// Scan a games folder recursively: every folder that contains a slave is a game, and
/// its own subfolders (the game's data) are not searched further. Any grouping works,
/// e.g. Games/B/BillsTomatoGame or Games/Platform/1993/Zool.
pub fn scan(games: &Path) -> Vec<Game> {
    const MAX_DEPTH: usize = 8;
    fn walk(dir: &Path, depth: usize, out: &mut Vec<Game>) {
        if let Some(mut g) = game_in_dir(dir) {
            // A game a level down in a folder named for it, such as an install's
            // CaptiveIILiberation/Liberation: listed under the fuller name.
            if g.self_boot && depth > 1 {
                if let Some(parent) = dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
                    let here = dir.file_name().and_then(|n| n.to_str()).map(squash).unwrap_or_default();
                    if !here.is_empty() && squash(parent).contains(&here) && squash(parent) != here {
                        g.slave.name = folder_title(parent);
                    }
                }
            }
            out.push(g);
            return;
        }
        if depth == MAX_DEPTH {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut dirs: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            // Real folders only: don't follow links or junctions (they can loop).
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            walk(&d, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(games) else { return out };
    let mut dirs: Vec<PathBuf> = rd.filter_map(Result::ok).filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        walk(&d, 1, &mut out);
    }
    disambiguate(&mut out);
    out
}

/// A folder name as words: "SyndicateAmericanRevolt" -> ["Syndicate", "American",
/// "Revolt"], "SuperStardustAGA" -> [.., "AGA"], "Zool2" -> ["Zool", "2"].
fn folder_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some(&p) = cur.chars().last().as_ref() {
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (p.is_lowercase() && c.is_uppercase())
                || (p.is_alphabetic() != c.is_alphabetic())
                || (p.is_uppercase() && c.is_uppercase() && next_lower);
            if boundary {
                words.push(std::mem::take(&mut cur));
            }
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Games whose slaves give the same name (different versions or add-ons) are told apart
/// by their folder: what the folder name adds to the title is added to it ("Another
/// World" in AnotherWorldLostLevel becomes "Another World: Lost Level"); one whose folder
/// adds nothing keeps the plain name. Unique names are left alone.
pub fn disambiguate(games: &mut [Game]) {
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let mut seen: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    // A floppy game and a WHDLoad (or hard disk) one of the same name are told apart by
    // the floppy mark in the list, so only names of the same kind count as the same.
    for (i, g) in games.iter().enumerate() {
        let kind = if g.floppies.is_empty() { "" } else { "\u{0}floppy" };
        seen.entry(format!("{}{kind}", g.title().to_lowercase())).or_default().push(i);
    }
    for group in seen.into_values().filter(|g| g.len() > 1) {
        for &i in &group {
            let title = games[i].title().to_string();
            // "Syndicate (ECS)": the name and its trailing bracketed note.
            let (base, note) = match title.rfind(" (") {
                Some(k) if title.ends_with(')') => (title[..k].to_string(), title[k..].to_string()),
                _ => (title.clone(), String::new()),
            };
            let folder = games[i].dir.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            let words = folder_words(&folder);
            let target = norm(&base);
            // Skip the folder words that spell the title; the rest is what tells it apart.
            let mut acc = String::new();
            let mut k = 0;
            while k < words.len() && acc.len() < target.len() {
                acc.push_str(&norm(&words[k]));
                k += 1;
            }
            let extra: Vec<&str> = if acc == target { words[k..].iter().map(String::as_str).collect() } else { Vec::new() };
            let new = if acc != target {
                // The folder isn't named after the title: show the folder.
                format!("{title} [{}]", words.join(" "))
            } else if extra.is_empty() {
                continue;
            } else if extra.iter().all(|w| w.len() <= 5 && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) || w.eq_ignore_ascii_case("mb") || w.eq_ignore_ascii_case("kb")) {
                // Version tags (AGA, ECS, CD32, 1 MB): in brackets.
                format!("{base} ({}){note}", extra.join(" "))
            } else {
                format!("{base}: {}{note}", extra.join(" "))
            };
            games[i].slave.name = new;
        }
        // Still the same (e.g. two folders with the same name): add where they are.
        let titles: Vec<String> = group.iter().map(|&i| games[i].title().to_lowercase()).collect();
        for (n, &i) in group.iter().enumerate() {
            if titles.iter().filter(|t| **t == titles[n]).count() > 1 {
                let parent = games[i].dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("").to_string();
                if !parent.is_empty() {
                    let t = games[i].title().to_string();
                    games[i].slave.name = format!("{t} [{parent}]");
                }
            }
        }
    }
}

/// Name of the game's drawer on the Amiga disk: its folder's name, cut to the 30
/// characters an Amiga file name can have (as the disk stores it), so the startup
/// script and the write-back of changed files find it under that name.
pub fn drawer_name(game: &Game) -> String {
    let name = game.dir.file_name().and_then(|n| n.to_str()).unwrap_or("Game");
    name.chars().map(|c| if (c as u32) < 256 { c } else { '?' }).take(30).collect()
}

/// The WHDLoad arguments for the two launch styles: with `show_options`, the splash
/// window (with the slave's options, if it has any) stays open until Start is clicked;
/// without, the game starts at once.
pub fn launch_args(show_options: bool) -> &'static str {
    if show_options {
        "PRELOAD SPLASHDELAY=-1"
    } else {
        "PRELOAD SPLASHDELAY=0 CONFIGDELAY=0"
    }
}

/// Tool types of an Amiga icon (.info file); empty if it has none or isn't an icon.
pub fn icon_tooltypes(info: &[u8]) -> Vec<String> {
    icon_strings(info).map(|(_, t)| t).unwrap_or_default()
}

/// The default tool of an Amiga icon (.info file), as a project icon names it
/// ("SYS:c/iconx" for a script); None if it has none or isn't an icon.
pub fn icon_default_tool(info: &[u8]) -> Option<String> {
    icon_strings(info)?.0
}

/// An icon's default tool and tool types.
fn icon_strings(info: &[u8]) -> Option<(Option<String>, Vec<String>)> {
    let be16 = |o: usize| info.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let be32 = |o: usize| info.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if be16(0) != Some(0xE310) {
        return None;
    }
    let (Some(render), Some(select), Some(tool), Some(types), Some(drawer)) = (be32(22), be32(26), be32(50), be32(54), be32(66)) else {
        return None;
    };
    let text = |b: &[u8]| -> String { b.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect() };
    let mut pos = 78;
    if drawer != 0 {
        pos += 56;
    }
    // Gadget images: a 20-byte Image header, then its planes.
    for present in [render != 0, select != 0] {
        if !present {
            continue;
        }
        let (Some(w), Some(h), Some(depth), Some(data)) = (be16(pos + 4), be16(pos + 6), be16(pos + 8), be32(pos + 10)) else {
            return None;
        };
        pos += 20;
        if data != 0 {
            pos += (w as usize).div_ceil(16) * 2 * h as usize * depth as usize;
        }
    }
    let mut default_tool = None;
    if tool != 0 {
        let len = be32(pos)? as usize;
        default_tool = info.get(pos + 4..pos + 4 + len).map(text);
        pos += 4 + len;
    }
    if types == 0 {
        return Some((default_tool, Vec::new()));
    }
    let Some(count) = be32(pos) else { return Some((default_tool, Vec::new())) };
    pos += 4;
    let n = (count / 4).saturating_sub(1).min(256);
    let mut out = Vec::new();
    for _ in 0..n {
        let Some(len) = be32(pos) else { break };
        let Some(bytes) = info.get(pos + 4..pos + 4 + len as usize) else { break };
        pos += 4 + len as usize;
        out.push(text(bytes));
    }
    Some((default_tool, out))
}

/// WHDLoad's CACHE option: the 68030's instruction cache stays on while the game runs.
/// Without an MMU (this machine has none in use) WHDLoad otherwise turns every cache off,
/// because it cannot leave the game's base memory uncached alone; owners of real 030
/// cards set CACHE for the same reason. An icon asking for NOCACHE keeps it off.
fn cache_arg(icon_args: &str) -> &'static str {
    if icon_args.split_whitespace().any(|a| a.eq_ignore_ascii_case("NOCACHE")) { "" } else { " CACHE" }
}

/// WHDLoad options worth passing on from the game's icon. Others are left out: unknown
/// keywords would stop WHDLoad from starting, and the launch settings are the emulator's.
const ICON_OPTIONS: &[&str] = &[
    "CUSTOM", "CUSTOM1", "CUSTOM2", "CUSTOM3", "CUSTOM4", "CUSTOM5", "DATA", "BUTTONWAIT", "NOCACHE", "NOVBRMOVE", "NOAUTOVEC",
    "QUITKEY", "EXPCHIP",
];

/// WHDLoad arguments from the icon in `game.dir` that starts this slave (the one whose
/// SLAVE tool type names it, or else the one named after the slave).
pub fn icon_args(game: &Game) -> String {
    let stem = game.slave_file.rsplit_once('.').map_or(game.slave_file.as_str(), |(s, _)| s).to_ascii_lowercase();
    let mut icons: Vec<(bool, Vec<String>)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&game.dir) {
        for e in rd.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let Some(base) = name.strip_suffix(".info") else { continue };
            let Ok(data) = std::fs::read(e.path()) else { continue };
            let types = icon_tooltypes(&data);
            let names_slave = types.iter().any(|t| {
                t.split_once('=').is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("SLAVE") && v.trim().eq_ignore_ascii_case(&game.slave_file))
            });
            if names_slave || base == stem {
                icons.push((names_slave, types));
            }
        }
    }
    icons.sort_by_key(|(names, _)| !names);
    let Some((_, types)) = icons.into_iter().next() else { return String::new() };
    let mut args = Vec::new();
    for t in types {
        let t = t.trim();
        let (key, value) = match t.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (t, None),
        };
        let Some(opt) = ICON_OPTIONS.iter().find(|o| o.eq_ignore_ascii_case(key)) else { continue };
        match value {
            Some(v) if !v.is_empty() && !v.contains('"') => {
                if v.contains(char::is_whitespace) {
                    args.push(format!("{opt}=\"{v}\""));
                } else {
                    args.push(format!("{opt}={v}"));
                }
            }
            Some(_) => {}
            None => args.push(opt.to_string()),
        }
    }
    args.join(" ")
}

/// The boot partition's file tree: C/WHDLoad, S/Startup-Sequence, standard directories,
/// Devs/Kickstarts (for kickemu slaves; see `kicklib::collect`) and Games/<drawer>.
pub fn boot_tree(game: &Game, whdload: &[u8], kickstarts: &[(String, Vec<u8>)], show_options: bool) -> std::io::Result<Vec<Node>> {
    if game.self_boot {
        // The folder is the whole boot disk; its S/Startup-Sequence is replaced by one
        // that runs the chosen program, and C gets EmuQuit (and Assign, for a launch
        // script, unless the folder brings its own).
        let Node::Dir { mut children, .. } = Node::from_host_dir("", &game.dir)? else { unreachable!() };
        let chosen = game.dir.join(&game.slave_file);
        let script = (!is_executable(&chosen)).then(|| std::fs::read(&chosen).ok()).flatten().map(|b| b.iter().map(|&c| c as char).collect::<String>());
        let startup = Node::file("Startup-Sequence", program_startup(&game.slave_file, script.as_deref()).into_bytes());
        let mut files = vec![("S", startup), ("C", Node::file("EmuQuit", emuquit_program()))];
        if script.is_some() && find_ci(&game.dir.join("C"), "Assign").is_none() && find_ci(&game.dir, "C").is_none_or(|c| find_ci(&c, "Assign").is_none()) {
            files.push(("C", Node::file("Assign", assign_program())));
        }
        for (dir, file) in files {
            let file_name = match &file { Node::File { name, .. } | Node::Dir { name, .. } => name.clone() };
            match children.iter_mut().find(|n| matches!(n, Node::Dir { name, .. } if name.eq_ignore_ascii_case(dir))) {
                Some(Node::Dir { children: inner, .. }) => {
                    inner.retain(|n| !matches!(n, Node::File { name, .. } if name.eq_ignore_ascii_case(&file_name)));
                    inner.push(file);
                }
                _ => children.push(Node::dir(dir, vec![file])),
            }
        }
        return Ok(children);
    }
    let drawer = drawer_name(game);
    let Node::Dir { children: game_files, .. } = Node::from_host_dir(&drawer, &game.dir)? else { unreachable!() };
    let mut icon = icon_args(game);
    // Developer aid: extra WHDLoad options (e.g. CUSTOM4=1) for test runs.
    if let Ok(extra) = std::env::var("AMIGA_WHDLOAD_ARGS") {
        icon = format!("{icon} {extra}");
    }
    let startup = format!(
        "; Generated by the emulator\ncd \"Games/{drawer}\"\nWHDLoad \"{}\" {}{} {icon}\nEmuQuit\n",
        game.slave_file,
        launch_args(show_options),
        cache_arg(&icon),
    );
    // Only slaves that emulate a Kickstart need these; skip them otherwise to keep the
    // disk small.
    let kicks: Vec<Node> = if !game.slave.kick_names.is_empty() || game.slave.kick_size != 0 {
        kickstarts.iter().map(|(n, d)| Node::file(n, d.clone())).collect()
    } else {
        Vec::new()
    };
    Ok(vec![
        Node::dir("C", vec![Node::file("WHDLoad", whdload.to_vec()), Node::file("EmuQuit", emuquit_program())]),
        Node::dir("S", vec![Node::file("Startup-Sequence", startup.into_bytes())]),
        Node::dir("Libs", vec![]),
        Node::dir("L", vec![]),
        Node::dir("Fonts", vec![]),
        Node::dir("Devs", vec![Node::dir("Kickstarts", kicks)]),
        Node::dir("Games", vec![Node::Dir { name: drawer, children: game_files }]),
    ])
}

/// Files in the game's drawer that differ from the host copy (or are new): the changes
/// a game made, such as saves and high scores. Returns (relative path, contents).
pub fn changed_files(game: &Game, partition_root: &[Node]) -> Vec<(PathBuf, Vec<u8>)> {
    let drawer = drawer_name(game);
    let root = Node::dir("", partition_root.to_vec());
    let on_own = game.self_boot;
    let found = if on_own { Some(&root) } else { root.find(&format!("Games/{drawer}")) };
    let Some(Node::Dir { children, .. }) = found else { return Vec::new() };
    let mut out = Vec::new();
    fn walk(nodes: &[Node], rel: &Path, host: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for n in nodes {
            match n {
                Node::File { name, data, .. } => {
                    let p = rel.join(name);
                    if std::fs::read(host.join(&p)).ok().as_deref() != Some(data.as_slice()) {
                        out.push((p, data.clone()));
                    }
                }
                Node::Dir { name, children } => walk(children, &rel.join(name), host, out),
            }
        }
    }
    walk(children, Path::new(""), &game.dir, &mut out);
    if on_own {
        // Not the program's: the startup-sequence, EmuQuit and Assign Bootblock put there.
        out.retain(|(p, _)| {
            let s = p.to_string_lossy().replace('\\', "/").to_lowercase();
            s != "s/startup-sequence" && s != "c/emuquit" && !(s == "c/assign" && !game.dir.join(p).exists())
        });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn instruction_cache_on_unless_the_icon_says_nocache() {
        assert_eq!(super::cache_arg("CUSTOM1=3"), " CACHE");
        assert_eq!(super::cache_arg(""), " CACHE");
        assert_eq!(super::cache_arg("CUSTOM1=3 NOCACHE"), "");
    }

    use super::*;

    /// A hard-disk install that starts from an IconX script a folder down is found, named
    /// after its outer folder, and its script becomes the startup-sequence (with Bootblock's
    /// Assign on the disk for it).
    #[test]
    fn iconx_script_a_folder_down() {
        let root = std::env::temp_dir().join(format!("bb_iconx_{}", std::process::id()));
        let game = root.join("CaptiveIILiberation").join("Liberation");
        std::fs::create_dir_all(game.join("Data")).unwrap();
        std::fs::write(game.join("The Game"), "assign CaptiveII: Data\ncaptiveII:c/Liberation\n").unwrap();
        // A project icon whose default tool is IconX.
        let mut info = vec![0u8; 78];
        info[0..2].copy_from_slice(&0xE310u16.to_be_bytes());
        info[48] = 4;
        info[50..54].copy_from_slice(&1u32.to_be_bytes());
        let tool = b"SYS:c/iconx\0";
        info.extend_from_slice(&(tool.len() as u32).to_be_bytes());
        info.extend_from_slice(tool);
        std::fs::write(game.join("The Game.info"), &info).unwrap();
        let games = scan(&root);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].slave.name, "Captive II Liberation");
        assert_eq!(games[0].programs, ["The Game"]);
        let tree = boot_tree(&games[0], &[], &[], false).unwrap();
        let root_node = Node::dir("", tree);
        let Some(Node::File { data, .. }) = root_node.find("S/Startup-Sequence") else { panic!("no startup") };
        let text = String::from_utf8_lossy(data);
        assert!(text.contains("assign CaptiveII: Data") && text.contains("EmuQuit"), "{text}");
        assert!(root_node.find("C/Assign").is_some());
        assert!(changed_files(&games[0], match &root_node { Node::Dir { children, .. } => children, _ => unreachable!() }).is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    /// Minimal slave: hunk header + one code hunk holding a version 10 header.
    fn wrap_header(h: &[u8]) -> Vec<u8> {
        let longs = (h.len() / 4) as u32;
        let mut f = Vec::new();
        for v in [0x3F3u32, 0, 1, 0, 0, longs, 0x3E9, longs] {
            f.extend_from_slice(&v.to_be_bytes());
        }
        f.extend_from_slice(h);
        f.extend_from_slice(&0x3F2u32.to_be_bytes());
        f
    }

    /// A minimal icon: one 16x2 one-plane image, no default tool, the given tool types.
    fn icon(types: &[&str]) -> Vec<u8> {
        let mut d = vec![0u8; 78];
        d[0..2].copy_from_slice(&0xE310u16.to_be_bytes());
        d[22..26].copy_from_slice(&1u32.to_be_bytes()); // gadget render
        d[54..58].copy_from_slice(&1u32.to_be_bytes()); // tool types
        let mut img = vec![0u8; 20];
        img[4..6].copy_from_slice(&16u16.to_be_bytes());
        img[6..8].copy_from_slice(&2u16.to_be_bytes());
        img[8..10].copy_from_slice(&1u16.to_be_bytes());
        img[10..14].copy_from_slice(&1u32.to_be_bytes());
        d.extend_from_slice(&img);
        d.extend_from_slice(&[0xAA; 4]);
        d.extend_from_slice(&(((types.len() + 1) * 4) as u32).to_be_bytes());
        for t in types {
            d.extend_from_slice(&((t.len() + 1) as u32).to_be_bytes());
            d.extend_from_slice(t.as_bytes());
            d.push(0);
        }
        d
    }

    #[test]
    fn icon_options_are_passed_on() {
        let types = ["SLAVE=Game.slave", "PRELOAD", "CUSTOM1=3", "(CUSTOM2=1)", "IM1=xyz", "CUSTOM=a b", "NoCache", "COMMENT=hi"];
        assert_eq!(icon_tooltypes(&icon(&types)), types);
        let root = std::env::temp_dir().join(format!("whdicon{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Game.slave"), fake_slave()).unwrap();
        std::fs::write(root.join("Other.info"), icon(&["CUSTOM5=9"])).unwrap();
        std::fs::write(root.join("Start.info"), icon(&types)).unwrap();
        let g = game_in_dir(&root).unwrap();
        assert_eq!(icon_args(&g), "CUSTOM1=3 CUSTOM=\"a b\" NOCACHE");
        std::fs::remove_dir_all(&root).ok();
        assert!(icon_tooltypes(b"not an icon").is_empty());
    }

    #[test]
    fn folders_of_programs_are_games() {
        assert_eq!(folder_title("3DConstructionKitII"), "3D Construction Kit II");
        assert_eq!(folder_title("Lemmings2"), "Lemmings 2");
        for (folder, title) in [
            ("Superfrog", "Superfrog"),
            ("SuperStardustAGA", "Super Stardust AGA"),
            ("Xenon2", "Xenon 2"),
            ("AlienBreed3D2AGA", "Alien Breed 3D 2 AGA"),
            ("AlienBreed3DAGA", "Alien Breed 3D AGA"),
            ("AlienBreed2AGA", "Alien Breed 2 AGA"),
            ("HiredGuns1MB", "Hired Guns 1 MB"),
            ("ArcherMacLeansPool", "Archer MacLeans Pool"),
            ("F29Retaliator", "F29 Retaliator"),
            ("WiZKiD", "WiZKiD"),
            ("R-Type", "R-Type"),
            ("SPEEDBALL2", "Speedball 2"),
            ("lemmings", "Lemmings"),
            ("Mortal_Kombat", "Mortal Kombat"),
            ("BeneathASteelSky", "Beneath A Steel Sky"),
            ("AlienBreedTAAGA", "Alien Breed TA AGA"),
            ("CD32AGA", "CD32 AGA"),
            ("SAGA", "SAGA"),
            ("BubbaNStix", "Bubba N Stix"),
            ("Bloodwych&ExtendedLevels", "Bloodwych & Extended Levels"),
            ("BAT2", "BAT 2"),
            ("B17FlyingFortress", "B17 Flying Fortress"),
        ] {
            assert_eq!(folder_title(folder), title, "{folder}");
        }
        let root = std::env::temp_dir().join(format!("progs{}", std::process::id()));
        let game = root.join("Games/3DConstructionKitII");
        std::fs::create_dir_all(game.join("s")).unwrap();
        std::fs::write(game.join("s/startup-sequence"), "3d2.exe\n3dedit\n").unwrap();
        let tool = || {
            let mut i = icon(&[]);
            i[48] = 3; // WBTOOL
            i
        };
        let exe = [0u8, 0, 3, 0xF3, 0, 0, 0, 0];
        for p in ["3Dedit", "3Dmake"] {
            std::fs::write(game.join(p), exe).unwrap();
            std::fs::write(game.join(format!("{p}.info")), tool()).unwrap();
        }
        // Not programs: a text file with a tool icon, a drawer icon, a lone executable.
        std::fs::write(game.join("Notes"), b"text").unwrap();
        std::fs::write(game.join("Notes.info"), tool()).unwrap();
        std::fs::write(game.join("Lone"), exe).unwrap();
        // A folder with only a startup-sequence is not listed.
        std::fs::create_dir_all(root.join("Games/OnlyScript/s")).unwrap();
        std::fs::write(root.join("Games/OnlyScript/s/startup-sequence"), "x\n").unwrap();
        let games = scan(&root.join("Games"));
        assert_eq!(games.len(), 1);
        let mut g = games[0].clone();
        assert!(g.self_boot);
        assert_eq!(g.title(), "3D Construction Kit II");
        assert_eq!(g.programs, ["3Dedit", "3Dmake"]);
        assert_eq!(g.slave_file, "", "several programs: the user chooses");
        // The chosen program runs from Bootblock's own startup-sequence.
        g.slave_file = "3Dmake".into();
        let tree = boot_tree(&g, &[], &[], false).unwrap();
        let disk = Node::dir("", tree.clone());
        let Some(Node::File { data, .. }) = disk.find("s/Startup-Sequence") else { panic!("no startup-sequence") };
        let script = String::from_utf8_lossy(data);
        assert!(script.contains("\"3Dmake\"\nEmuQuit"), "{script}");
        assert!(disk.find("C/EmuQuit").is_some());
        // What the program changed is written back; Bootblock's own files are not.
        let mut changed = tree.clone();
        changed.push(Node::file("level.3wd", vec![1, 2, 3]));
        assert_eq!(changed_files(&g, &changed), vec![(PathBuf::from("level.3wd"), vec![1, 2, 3])]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn long_folder_names_fit_the_amiga() {
        let g = |dir: &str| Game { dir: dir.into(), slave_file: "x.slave".into(), slave: Slave::default(), self_boot: false, programs: Vec::new(), floppies: Vec::new() };
        assert_eq!(drawer_name(&g("Games/Superfrog")), "Superfrog");
        assert_eq!(drawer_name(&g("Games/TheSecretOfMonkeyIslandEnhancedAGA")), "TheSecretOfMonkeyIslandEnhance");
    }

    #[test]
    fn same_names_are_told_apart_by_folder() {
        let g = |dir: &str, name: &str| Game { dir: dir.into(), slave_file: "x.slave".into(), slave: Slave { name: name.into(), ..Default::default() }, self_boot: false, programs: Vec::new(), floppies: Vec::new() };
        let mut games = vec![
            g("Games/A/AnotherWorld", "Another World"),
            g("Games/A/AnotherWorldLostLevel", "Another World"),
            g("Games/S/Syndicate", "Syndicate (ECS)"),
            g("Games/S/SyndicateAmericanRevolt", "Syndicate (ECS)"),
            g("Games/S/SuperStardustAGA", "Super Stardust"),
            g("Games/S/SuperStardust", "Super Stardust"),
            g("Games/Z/Zool", "Zool"),
            g("Games/AGA/Zool", "Zool"),
            g("Games/X/Xenon2", "Xenon 2"),
            g("Games/H/HiredGuns", "Hired Guns"),
            g("Games/H/HiredGuns1MB", "Hired Guns"),
        ];
        disambiguate(&mut games);
        let titles: Vec<&str> = games.iter().map(Game::title).collect();
        assert_eq!(
            titles,
            [
                "Another World",
                "Another World: Lost Level",
                "Syndicate (ECS)",
                "Syndicate: American Revolt (ECS)",
                "Super Stardust (AGA)",
                "Super Stardust",
                "Zool [Z]",
                "Zool [AGA]",
                "Xenon 2",
                "Hired Guns",
                "Hired Guns (1 MB)",
            ]
        );
    }

    #[test]
    fn floppy_word_comes_off_floppy_titles() {
        for (t, want) in [("Elite (Floppy)", "Elite"), ("Elite [Floppies]", "Elite"), ("Elite - Floppy", "Elite"), ("Elite Floppy", "Elite"), ("Floppy", "Floppy"), ("Elite", "Elite")] {
            assert_eq!(without_floppy_word(t), want);
        }
    }

    /// A floppy game and a WHDLoad one of the same name keep it (the list's floppy mark
    /// tells them apart).
    #[test]
    fn floppy_and_whdload_namesakes_keep_their_names() {
        let g = |dir: &str, floppy: bool| Game {
            dir: PathBuf::from(dir),
            slave_file: String::new(),
            slave: Slave { name: "3D Construction Kit II".into(), ..Default::default() },
            self_boot: true,
            programs: Vec::new(),
            floppies: if floppy { vec![PathBuf::from("d1.adf")] } else { Vec::new() },
        };
        let mut games = vec![g("/w/3DC-4DS", false), g("/f/3D Construction Kit II", true)];
        disambiguate(&mut games);
        assert_eq!(games[0].title(), "3D Construction Kit II");
        assert_eq!(games[1].title(), "3D Construction Kit II");
    }

    #[test]
    fn decorated_titles_are_cleaned() {
        for (raw, clean) in [
            ("* *  * Magnetic Scrolls - Volume I *  * *", "Magnetic Scrolls - Volume I"),
            ("* *  * The Pawn *  * *", "The Pawn"),
            ("-)Dragons Breath(-", "Dragons Breath"),
            ("-* S P E E D B A L L  2 *-", "Speedball 2"),
            ("-+ Sensible World Of Soccer +-", "Sensible World Of Soccer"),
            ("--<> Cannon Fodder <>--", "Cannon Fodder"),
            ("--<> W i Z K i D <>--", "WiZKiD"),
            ("--> Pinball Dreams <--", "Pinball Dreams"),
            ("> Myth <", "Myth"),
            ("3D Construction Kit", "3D Construction Kit"),
            ("James Pond 2 - Robocod AGA", "James Pond 2 - Robocod AGA"),
            ("'Allo 'Allo!", "'Allo 'Allo!"),
            ("Yo! Joe!", "Yo! Joe!"),
            ("Lotus Turbo Challenge (AGA)", "Lotus Turbo Challenge (AGA)"),
            ("*-*-*", ""),
            // CamelCase pulled apart, and every word with a capital.
            ("SuperStardustAGA", "Super Stardust AGA"),
            ("Xenon2", "Xenon 2"),
            ("lotus turbo challenge", "Lotus Turbo Challenge"),
            ("the secret of monkey island", "The Secret Of Monkey Island"),
            ("McDonaldLand", "McDonald Land"),
            ("F1GP", "F1GP"),
            ("AB3D", "AB3D"),
            ("Dragon's lair (CD32)", "Dragon's Lair (CD32)"),
            ("PINBALL FANTASIES AGA", "Pinball Fantasies AGA"),
        ] {
            assert_eq!(clean_title(raw), clean, "{raw}");
        }
    }

    #[test]
    fn kickstart_table() {
        let mut h = vec![0u8; 128];
        h[4..12].copy_from_slice(b"WHDLOADS");
        h[12..14].copy_from_slice(&16u16.to_be_bytes());
        h[42..44].copy_from_slice(&64u16.to_be_bytes());
        h[44..48].copy_from_slice(&0x40000u32.to_be_bytes());
        h[48..50].copy_from_slice(&0xFFFFu16.to_be_bytes());
        for (i, (crc, off)) in [(0x1234u16, 80u16), (0x5678, 96), (0, 0)].iter().enumerate() {
            h[64 + 4 * i..66 + 4 * i].copy_from_slice(&crc.to_be_bytes());
            h[66 + 4 * i..68 + 4 * i].copy_from_slice(&off.to_be_bytes());
        }
        h[80..91].copy_from_slice(b"33180.A500\0");
        h[96..107].copy_from_slice(b"34005.a500\0");
        let s = parse_slave(&wrap_header(&h)).unwrap();
        assert_eq!(s.kick_names, ["kick33180.A500", "kick34005.a500"]);
        // Single name.
        h[48..50].copy_from_slice(&0x1234u16.to_be_bytes());
        h[42..44].copy_from_slice(&96u16.to_be_bytes());
        assert_eq!(parse_slave(&wrap_header(&h)).unwrap().kick_names, ["kick34005.a500"]);
        // An older slave (version 15) has no field for it: the names are found in its code.
        h[12..14].copy_from_slice(&15u16.to_be_bytes());
        assert_eq!(parse_slave(&wrap_header(&h)).unwrap().kick_names, ["kick33180.A500", "kick34005.a500"]);
        assert_eq!(kick_names_in(b"kick40068.A1200\0x40068.a1200\0134005.a500 34005.b500 34005.a"), ["kick40068.A1200"]);
    }

    fn fake_slave() -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[0..4].copy_from_slice(&[0x70, 0xFF, 0x4E, 0x75]);
        h[4..12].copy_from_slice(b"WHDLOADS");
        h[12..14].copy_from_slice(&10u16.to_be_bytes());
        h[16..20].copy_from_slice(&0x80000u32.to_be_bytes());
        h[31] = 0x5D;
        h[32..36].copy_from_slice(&0x1000u32.to_be_bytes());
        h[36..38].copy_from_slice(&48u16.to_be_bytes());
        h[48..53].copy_from_slice(b"Test\0");
        let mut f = Vec::new();
        for v in [0x3F3u32, 0, 1, 0, 0, 16, 0x3E9, 16] {
            f.extend_from_slice(&v.to_be_bytes());
        }
        f.extend_from_slice(&h);
        f.extend_from_slice(&0x3F2u32.to_be_bytes());
        f
    }

    #[test]
    fn scan_finds_games_at_any_depth() {
        let root = std::env::temp_dir().join(format!("whdscan{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let games = [
            "Top",                     // directly in the games folder
            "B/Banshee",               // letter group
            "Platform/1993/A/Zool",    // deeper grouping
        ];
        for g in games {
            let d = root.join(g);
            std::fs::create_dir_all(d.join("data/sub")).unwrap();
            std::fs::write(d.join("Game.slave"), fake_slave()).unwrap();
            // A slave inside a game's own data folder is not a separate game.
            std::fs::write(d.join("data/sub/Other.slave"), fake_slave()).unwrap();
        }
        std::fs::create_dir_all(root.join("Empty/Nothing")).unwrap();
        std::fs::write(root.join("loose.slave"), fake_slave()).unwrap();
        let mut found: Vec<PathBuf> = scan(&root).into_iter().map(|g| g.dir.strip_prefix(&root).unwrap().to_path_buf()).collect();
        found.sort();
        let mut want: Vec<PathBuf> = games.iter().map(PathBuf::from).collect();
        want.sort();
        assert_eq!(found, want);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn parses_header_fields() {
        let s = parse_slave(&fake_slave()).unwrap();
        assert_eq!(s.version, 10);
        assert_eq!(s.base_mem, 0x80000);
        assert_eq!(s.exp_mem, 0x1000);
        assert_eq!(s.quit_key, 0x5D);
        assert_eq!(s.name, "Test");
        assert!(parse_slave(b"not a slave").is_none());
    }
}

#[cfg(test)]
mod whdload_file_tests {
    use super::*;

    fn program(ver: &str) -> Vec<u8> {
        let mut d = vec![0, 0, 3, 0xF3, 0, 0, 0, 0];
        d.extend_from_slice(format!("xx$VER: {ver} (13.10.2026)\0").as_bytes());
        d
    }

    #[test]
    fn the_whdload_program_is_recognised() {
        assert_eq!(whdload_version(&program("WHDLoad 20.1 [build 7190]")).as_deref(), Some("WHDLoad 20.1"));
        assert_eq!(whdload_version(&program("WHDLoadCD32 20.1")), None);
        assert_eq!(whdload_version(&program("ArchiveFS 1.5")), None);
        assert_eq!(whdload_version(b"$VER: WHDLoad 20.1"), None, "not a program");
    }

    #[test]
    fn found_in_c_first_then_older_versions() {
        let dir = std::env::temp_dir().join(format!("bootblock_whd_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("WHDLoad/C")).unwrap();
        std::fs::write(dir.join("WHDLoad/C/WHDLoad"), program("WHDLoad 20.1")).unwrap();
        std::fs::write(dir.join("WHDLoad/C/WHDLoadCD32"), program("WHDLoadCD32 20.1")).unwrap();
        std::fs::write(dir.join("WHDLoad.20.0"), program("WHDLoad 20.0")).unwrap();
        std::fs::write(dir.join("WHDLoad.info"), program("WHDLoad 19.0")).unwrap();
        let found = find_whdload(&dir);
        assert_eq!(found.iter().map(|d| whdload_version(d).unwrap()).collect::<Vec<_>>(), ["WHDLoad 20.1", "WHDLoad 20.0"]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(find_whdload(&dir).is_empty());
    }
}
