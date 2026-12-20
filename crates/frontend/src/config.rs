//! Where the ROMs and the games live.
//!
//! Stored as `bootblock.cfg` (key=value lines) next to the executable. The ROMs are one
//! folder, searched with its subfolders; the games are another, and games on floppy
//! disk images may be kept in a third. On first run `ROMs`, `Games` and `Floppies`
//! folders beside the program are used if they have what's needed; otherwise
//! the user picks the folders with the buttons at the top of the game list.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub roms: Option<PathBuf>,
    /// The WHDLoad folder: the user's WHDLoad (C/WHDLoad from the archive at whdload.de).
    pub whdload: Option<PathBuf>,
    pub games: Option<PathBuf>,
    /// Games on floppy disk images (a folder of .adf or .zip files per game), listed
    /// with the others.
    pub floppies: Option<PathBuf>,
    /// Folders cleared with their bin (roms, whdload, games, floppies): not looked for
    /// beside the program again until one is chosen.
    pub cleared: Vec<String>,
    /// The folder last picked with any of the path buttons: where a dialog opens for a
    /// path not chosen yet.
    pub last_folder: Option<PathBuf>,
    /// Let WHDLoad show its splash window with the game's options before each game.
    pub whdload_options: bool,
    /// Sound volume, 0..=100 (75 until the user changes it).
    pub volume: u8,
    /// Shown in a window rather than full screen, and where that window was (left, top,
    /// width, height, including its frame).
    pub windowed: bool,
    pub window: Option<[i32; 4]>,
    /// The CPU speed, for every game: Fixed, or Dynamic up to `cap`.
    pub speed: Speed,
    /// Dynamic's top speed (MHz): at first the lowest, 56.
    pub cap: u32,
    /// The controls in use: the current profile's (see `profiles`).
    pub controls: crate::controls::Controls,
    /// Named sets of controls to switch between in the Controls menu (a pinball game's
    /// flippers on the controller's bumpers, say), and which is in use. The one in use
    /// is kept up to date from `controls` when saved or switched.
    pub profiles: Vec<(String, crate::controls::Controls)>,
    pub profile: usize,
}

/// How fast a game's CPU runs, chosen per game in the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speed {
    /// An A500's speed: 7 MHz 68000 on a 16-bit bus, memory as slow as chip RAM.
    Fixed7,
    /// A stock A1200's speed: 14 MHz 68020, memory as slow as chip RAM.
    Fixed,
    /// From 56 MHz up to 168 MHz, as fast as the PC keeps up with.
    #[default]
    Dynamic,
}

/// Dynamic's top speed, chosen per game with its slider: 56 to 168 MHz in
/// steps of 14 (56 holds it at 56 MHz, where Dynamic starts).
pub const DYNAMIC_MIN_MHZ: u32 = 56;
pub const DYNAMIC_MAX_MHZ: u32 = 168;
pub const DYNAMIC_STEP_MHZ: u32 = 14;

impl Speed {

    pub fn name(self) -> &'static str {
        match self {
            Speed::Fixed7 => "Fixed7",
            Speed::Fixed => "Fixed",
            Speed::Dynamic => "Dynamic",
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config { roms: None, whdload: None, games: None, floppies: None, cleared: Vec::new(), last_folder: None, whdload_options: false, volume: 75, windowed: false, window: None, speed: Speed::Dynamic, cap: DYNAMIC_MIN_MHZ, controls: Default::default(), profiles: vec![("Default".to_string(), Default::default()), ("WASD".to_string(), crate::controls::Controls::wasd())], profile: 0 }
    }
}

pub const FILE_NAME: &str = "bootblock.cfg";

/// The A1200 Kickstart 3.1 (40.068), under its TOSEC name or its WHDLoad name.
pub const KICK_NAMES: &[&str] = &["Kickstart v3.1 rev 40.68 (1993)(Commodore)(A1200).rom", "kick40068.A1200"];

/// What the Kickstart folder must hold, as shown beside its button, with the file name
/// WHDLoad knows each by: the A1200 Kickstart 3.1 (the machine's own), the A500
/// Kickstart 1.3 (for games whose WHDLoad install runs it) and the relocation file
/// WHDLoad needs beside each. ROMs are recognised by content, whatever their names.
/// In ascending order of name, as listed.
pub const REQUIRED: [(&str, &str); 4] = [
    ("kick34005.A500.rom", "kick34005.A500"),
    ("kick34005.A500.RTB", "kick34005.A500.RTB"),
    ("kick40068.A1200.rom", "kick40068.A1200"),
    ("kick40068.A1200.RTB", "kick40068.A1200.RTB"),
];
/// The machine's own Kickstart (found by `find_roms`, not among the WHDLoad files).
const MAIN_KICK: &str = "kick40068.A1200";

/// The entries of REQUIRED (their display names) not in the Kickstart folder `dir`, or
/// there but not the standard image. `roms`: what the folder gave, if a Kickstart 3.1
/// was found in it.
pub fn missing_in(dir: Option<&Path>, roms: Option<&Roms>) -> Vec<&'static str> {
    let Some(dir) = dir else { return REQUIRED.iter().map(|r| r.0).collect() };
    let (kick_ok, files, problems) = match roms {
        Some(r) => (true, r.kickstarts.clone(), r.problems.clone()),
        None => {
            let files = machine::kicklib::collect(&[], &[dir.to_path_buf()]);
            let problems = files.iter().filter_map(|(n, d)| machine::kicklib::check(n, d)).collect();
            (false, files, problems)
        }
    };
    let lower = |s: &str| s.to_ascii_lowercase();
    REQUIRED
        .iter()
        .enumerate()
        .filter(|(_, (_, file))| {
            if *file == MAIN_KICK {
                return !kick_ok;
            }
            let present = files.iter().any(|(n, _)| n.eq_ignore_ascii_case(file));
            let wrong = problems.iter().any(|p| lower(p).starts_with(&(lower(file) + " ")));
            !present || wrong
        })
        .map(|(_, (label, _))| *label)
        .collect()
}

impl Config {
    pub fn parse(text: &str) -> Config {
        let mut c = Config::default();
        let mut parsed_profiles = false;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "whdload_options" => c.whdload_options = v == "1",
                "windowed" => c.windowed = v == "1",
                "window" => {
                    let n: Vec<i32> = v.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    if let [x, y, w, h] = n[..] {
                        c.window = (w > 0 && h > 0).then_some([x, y, w, h]);
                    }
                }
                // Stored under a new name so the old 80% default doesn't carry over.
                "cleared" => c.cleared = v.split(',').map(str::trim).filter(|w| !w.is_empty()).map(String::from).collect(),
                "sound_volume" => c.volume = v.parse::<u8>().map(|v| v.min(100)).unwrap_or(c.volume),
                _ if v.is_empty() => {}
                "roms" => c.roms = Some(PathBuf::from(v)),
                "games" => c.games = Some(PathBuf::from(v)),
                "floppies" => c.floppies = Some(PathBuf::from(v)),
                "last_folder" => c.last_folder = Some(PathBuf::from(v)),
                "whdload" => c.whdload = Some(PathBuf::from(v)),
                // "speed=fixed7", "speed=fixed" or "speed=dynamic". (Per game before, "speed=Folder:fixed":
                // those lines are passed over.)
                "speed" if !v.contains(':') => {
                    c.speed = match v.trim().to_ascii_lowercase().as_str() {
                        "fixed7" => Speed::Fixed7,
                        "fixed" => Speed::Fixed,
                        _ => Speed::Dynamic,
                    }
                }
                // Dynamic's top speed: "speed_cap=112" (per game before, passed over too).
                "speed_cap" if !v.contains(':') => {
                    if let Ok(m) = v.trim().parse::<u32>() {
                        c.cap = Config::snap_cap(m);
                    }
                }
                "joy_keys" => {
                    if let Some(k) = crate::controls::Controls::parse_list(v) {
                        c.controls.keys = k;
                    }
                }
                "amiga_keys" => c.controls.amiga = crate::controls::Controls::parse_amiga(v),
                "joy_buttons" => {
                    if let Some(b) = crate::controls::Controls::parse_list(v) {
                        c.controls.buttons = b;
                    }
                }
                // One line per profile: "profile=Name;joystick keys;its buttons;Amiga keys".
                "profile" => {
                    let f: Vec<&str> = v.splitn(4, ';').collect();
                    if let [name, keys, buttons, amiga] = f[..] {
                        use crate::controls::Controls;
                        let mut ctl = Controls::default();
                        if let (Some(k), Some(b)) = (Controls::parse_list(keys), Controls::parse_list(buttons)) {
                            ctl.keys = k;
                            ctl.buttons = b;
                        }
                        ctl.amiga = Controls::parse_amiga(amiga);
                        if !parsed_profiles {
                            c.profiles.clear();
                            parsed_profiles = true;
                        }
                        c.profiles.push((name.trim().to_string(), ctl));
                    }
                }
                "profile_in_use" => c.profile = v.parse().unwrap_or(0),
                // Older settings named the Kickstart file itself: use its folder.
                "kickstart" if c.roms.is_none() => c.roms = Path::new(v).parent().map(Path::to_path_buf),
                _ => {}
            }
        }
        // Settings from before profiles: their controls are the first profile, WASD the
        // second.
        if !parsed_profiles {
            c.profiles = vec![("Default".to_string(), c.controls.clone()), ("WASD".to_string(), crate::controls::Controls::wasd())];
        }
        c.profile = c.profile.min(c.profiles.len() - 1);
        c.controls = c.profiles[c.profile].1.clone();
        c
    }

    /// The profiles, the one in use as `controls` is now.
    fn current_profiles(&self) -> Vec<(String, crate::controls::Controls)> {
        let mut p = self.profiles.clone();
        if let Some(e) = p.get_mut(self.profile) {
            e.1 = self.controls.clone();
        }
        p
    }

    /// Use profile `i` (the one in use kept as it is first).
    pub fn switch_profile(&mut self, i: usize) {
        if i < self.profiles.len() {
            self.profiles = self.current_profiles();
            self.profile = i;
            self.controls = self.profiles[i].1.clone();
        }
    }

    /// A new profile, a copy of the one in use ("Profile 2"...), and use it.
    pub fn add_profile(&mut self) {
        self.profiles = self.current_profiles();
        let name = (2..).map(|n| format!("Profile {n}")).find(|n| !self.profiles.iter().any(|p| p.0 == *n)).unwrap_or_default();
        self.profiles.push((name, self.controls.clone()));
        self.profile = self.profiles.len() - 1;
    }

    /// Delete the profile in use (not the last one left); the one before it is used.
    pub fn delete_profile(&mut self) {
        if self.profiles.len() > 1 {
            self.profiles.remove(self.profile);
            self.profile = self.profile.saturating_sub(1);
            self.controls = self.profiles[self.profile].1.clone();
        }
    }

    /// Rename the profile in use (blank or with ";" in it: not changed).
    pub fn rename_profile(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && !name.contains(';') {
            if let Some(p) = self.profiles.get_mut(self.profile) {
                p.0 = name.to_string();
            }
        }
    }

    pub fn to_text(&self) -> String {
        let s = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        format!(
            "roms={}\nwhdload={}\ngames={}\nfloppies={}\ncleared={}\nlast_folder={}\nwhdload_options={}\nsound_volume={}\nwindowed={}\nwindow={}\nprofile_in_use={}\n",
            s(&self.roms),
            s(&self.whdload),
            s(&self.games),
            s(&self.floppies),
            self.cleared.join(","),
            s(&self.last_folder),
            self.whdload_options as u8,
            self.volume,
            self.windowed as u8,
            self.window.map(|[x, y, w, h]| format!("{x},{y},{w},{h}")).unwrap_or_default(),
            self.profile
        ) + &self
            .current_profiles()
            .iter()
            .map(|(name, c)| format!("profile={name};{};{};{}\n", c.keys_text(), c.buttons_text(), c.amiga_text()))
            .collect::<String>()
            + &format!("speed={}\nspeed_cap={}\n", self.speed.name().to_ascii_lowercase(), self.cap)
    }

    /// Set Dynamic's top speed (snapped to the 14 MHz steps): the value set.
    pub fn set_cap(&mut self, mhz: u32) -> u32 {
        self.cap = Config::snap_cap(mhz);
        self.cap
    }

    /// The nearest top speed on the 14 MHz steps, from 56 to 168 MHz.
    fn snap_cap(m: u32) -> u32 {
        let m = m.clamp(DYNAMIC_MIN_MHZ, DYNAMIC_MAX_MHZ);
        DYNAMIC_MIN_MHZ + (m - DYNAMIC_MIN_MHZ + DYNAMIC_STEP_MHZ / 2) / DYNAMIC_STEP_MHZ * DYNAMIC_STEP_MHZ
    }

    pub fn load(dir: &Path) -> Config {
        std::fs::read_to_string(dir.join(FILE_NAME))
            .map(|t| Config::parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::write(dir.join(FILE_NAME), self.to_text())
    }
}

/// Everything loaded from the ROMs folder.
pub struct Roms {
    pub kick: Vec<u8>,
    /// Devs:Kickstarts for WHDLoad (name, contents).
    pub kickstarts: Vec<(String, Vec<u8>)>,
    /// Kickstart images that are not the standard ROM WHDLoad expects.
    pub problems: Vec<String>,
}

/// A Kickstart image ready to use (decrypted if it was a Cloanto-encrypted ROM).
pub fn load_kickstart(path: &Path) -> Result<Vec<u8>, String> {
    let raw = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let key = path.parent().map(|d| d.join("rom.key")).and_then(|k| std::fs::read(k).ok());
    let rom = machine::rom::decrypt(&raw, key.as_deref()).map_err(|e| format!("{}: {e}", path.display()))?;
    machine::rom::validate_kickstart(&rom).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(rom)
}

fn named<'a>(files: &'a [PathBuf], name: &str) -> impl Iterator<Item = &'a PathBuf> {
    let name = name.to_ascii_lowercase();
    files.iter().filter(move |p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase() == name))
}

/// Search `dir` and its subfolders for the ROMs. The Kickstart is required: it's looked
/// for by name first, then recognised by content.
pub fn find_roms(dir: &Path) -> Result<Roms, String> {
    let files: Vec<PathBuf> = machine::kicklib::files_under(dir)
        .into_iter()
        .filter(|p| p.metadata().map(|m| m.len() <= 1024 * 1024).unwrap_or(false))
        .collect();
    let kick = KICK_NAMES
        .iter()
        .flat_map(|n| named(&files, n))
        .chain(files.iter())
        .find_map(|p| load_kickstart(p).ok());
    let Some(kick) = kick else {
        return Err(format!("\"{}\" not found in {} (or its subfolders).", KICK_NAMES[0], dir.display()));
    };
    let kickstarts = machine::kicklib::collect(&kick, &[dir.to_path_buf()]);
    let problems = kickstarts.iter().filter_map(|(n, d)| machine::kicklib::check(n, d)).collect();
    Ok(Roms { kick, kickstarts, problems })
}

impl Roms {
}

/// Fill in what's missing or no longer valid by looking beside the program. Returns
/// true if anything changed.
pub fn discover(cfg: &mut Config, exe_dir: &Path) -> bool {
    let before = cfg.clone();
    // A chosen Kickstart folder stays chosen while it exists, even if files are missing
    // from it (they're listed beside its button).
    if cfg.roms.as_deref().is_some_and(|p| !p.is_dir()) {
        cfg.roms = None;
    }
    if cfg.games.as_deref().is_some_and(|p| !p.is_dir()) {
        cfg.games = None;
    }
    if cfg.floppies.as_deref().is_some_and(|p| !p.is_dir()) {
        cfg.floppies = None;
    }
    if cfg.whdload.as_deref().is_some_and(|p| !p.is_dir()) {
        cfg.whdload = None;
    }
    let cleared = |name: &str| cfg.cleared.iter().any(|c| c == name);
    let (no_whdload, no_roms, no_games, no_floppies) = (cleared("whdload"), cleared("roms"), cleared("games"), cleared("floppies"));
    if cfg.whdload.is_none() && !no_whdload {
        let d = exe_dir.join("WHDLoad");
        if !machine::whdload::find_whdload(&d).is_empty() {
            cfg.whdload = Some(d);
        }
    }
    if cfg.roms.is_none() && !no_roms {
        let d = exe_dir.join("ROMs");
        if find_roms(&d).is_ok() {
            cfg.roms = Some(d);
        }
    }
    if cfg.games.is_none() && !no_games {
        let g = exe_dir.join("Games");
        if g.is_dir() {
            cfg.games = Some(g);
        }
    }
    if cfg.floppies.is_none() && !no_floppies {
        let f = exe_dir.join("Floppies");
        if f.is_dir() {
            cfg.floppies = Some(f);
        }
    }
    *cfg != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_old_settings() {
        let c = Config { roms: Some("C:\\Amiga\\ROMs".into()), whdload: Some("C:\\Amiga\\WHDLoad".into()), games: Some("D:\\Games".into()), floppies: Some("D:\\Floppies".into()), cleared: vec!["roms".into()], last_folder: Some("D:\\Floppies".into()), whdload_options: true, volume: 35, windowed: true, window: Some([-10, 20, 1280, 760]), speed: Speed::Fixed, cap: 112, controls: crate::controls::Controls { keys: [0xE048, 0xE050, 0xE04B, 0xE04D, 0x1D, 0x38], amiga: vec![(0x40, vec![crate::controls::Input::Key(0x39), crate::controls::Input::Button(0x8000)]), (0x20, vec![])], ..Default::default() }, profiles: Vec::new(), profile: 0 };
        let mut c = c;
        c.profiles = vec![("Default".to_string(), c.controls.clone())];
        assert_eq!(Config::parse(&c.to_text()), c);
        let old = Config::parse("kickstart=/amiga/roms/kick31.rom\nblizzard=/amiga/roms/bz.rom\n");
        assert_eq!(old.roms, Some(PathBuf::from("/amiga/roms")));
        assert_eq!(Config::parse("volume=80\n").volume, 75, "the old default doesn't carry over");
        // Speeds set per game before are passed over: Dynamic up to 56 MHz, as at first.
        assert_eq!(Config::parse("speed=fixed7\n").speed, Speed::Fixed7);
        assert_eq!(Config::parse(&Config { speed: Speed::Fixed7, ..Default::default() }.to_text()).speed, Speed::Fixed7);
        let old = Config::parse("speed=Zool:fixed\nspeed_cap=AB3D2:112\nfaster=Doom\n");
        assert_eq!((old.speed, old.cap), (Speed::Dynamic, 56));
    }

    /// Dynamic's top speed moves in 14 MHz steps from 56 to 168.
    #[test]
    fn dynamic_top_speed_steps() {
        let mut c = Config::default();
        assert_eq!(c.cap, 56, "up to 56 MHz at first");
        assert_eq!(c.set_cap(200), 168, "no higher");
        assert_eq!(c.set_cap(154), 154);
        assert_eq!(c.set_cap(10), 56, "no lower");
        assert_eq!(Config::parse(&c.to_text()).cap, 56);
        // Off the steps: the nearest step.
        assert_eq!(c.set_cap(100), 98);
        assert_eq!(Config::parse("speed_cap=100\n").cap, 98);
    }

    #[test]
    fn finds_named_roms_in_subfolders() {
        let root = std::env::temp_dir().join(format!("bootblock-roms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("ROMs");
        let deep = dir.join("Amiga/Kickstarts/WHDLoad");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(root.join("Games")).unwrap();
        std::fs::write(dir.join("junk.bin"), vec![0xFFu8; 4096]).unwrap();
        assert!(find_roms(&dir).is_err());
        let Ok(k) = std::env::var("AMIGA_KICK") else {
            std::fs::remove_dir_all(&root).ok();
            return;
        };
        std::fs::copy(&k, dir.join("Amiga").join(KICK_NAMES[0])).unwrap();
        std::fs::write(deep.join("kick34005.a500.rtb"), b"rtb").unwrap();
        let r = find_roms(&dir).unwrap();
        assert_eq!(missing_in(Some(&dir), Some(&r)), ["kick34005.A500.rom", "kick40068.A1200.RTB"]);
        assert_eq!(missing_in(None, None).len(), 4);
        // A folder without the Kickstart 3.1: it and whatever else is absent.
        assert_eq!(missing_in(Some(&deep), None), ["kick34005.A500.rom", "kick40068.A1200.rom", "kick40068.A1200.RTB"]);
        let names: Vec<&str> = r.kickstarts.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["kick40068.A1200", "kick34005.a500.rtb"]);
        let mut c = Config::default();
        assert!(discover(&mut c, &root));
        assert_eq!(c.roms, Some(dir.clone()));
        assert_eq!(c.games, Some(root.join("Games")));
        std::fs::remove_dir_all(&root).ok();
    }

    /// A folder cleared with its bin isn't found beside the program again.
    #[test]
    fn cleared_folders_stay_cleared() {
        let root = std::env::temp_dir().join(format!("bootblock-cleared-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Games")).unwrap();
        std::fs::create_dir_all(root.join("Floppies")).unwrap();
        let mut c = Config { cleared: vec!["games".into()], ..Config::default() };
        discover(&mut c, &root);
        assert_eq!(c.games, None);
        assert_eq!(c.floppies, Some(root.join("Floppies")));
        assert_eq!(Config::parse(&c.to_text()).cleared, ["games"]);
        std::fs::remove_dir_all(&root).ok();
    }
}

#[cfg(test)]
mod preview {
    /// Prints the confirmation for the folder in AMIGA_ROMS_DIR (run with --nocapture).
    #[test]
    fn summary_preview() {
        let Ok(d) = std::env::var("AMIGA_ROMS_DIR") else { return };
        let r = super::find_roms(d.as_ref()).unwrap();
        println!("{:?}", super::missing_in(Some(d.as_ref()), Some(&r)));
    }

    #[test]
    fn profiles_switch_and_keep() {
        use super::Config;
        use crate::controls::{Controls, Input};
        let mut c = Config::default();
        // At first: Default (the keypad) and WASD.
        assert_eq!((c.profiles.len(), c.profile), (2, 0));
        assert_eq!((c.profiles[1].0.as_str(), &c.profiles[1].1), ("WASD", &Controls::wasd()));
        // A pinball profile: a copy, then the Shift keys on the bumpers.
        c.add_profile();
        c.rename_profile("Pinball");
        c.controls.bind(0x60, Input::Button(0x0100));
        c.controls.bind(0x61, Input::Button(0x0200));
        let pinball = c.controls.clone();
        c.switch_profile(0);
        assert_eq!(c.controls, Default::default(), "the first is untouched");
        // Kept in the file, the one in use too.
        c.switch_profile(2);
        let back = Config::parse(&c.to_text());
        assert_eq!((back.profile, back.profiles.len()), (2, 3));
        assert_eq!(back.profiles[2].0, "Pinball");
        assert_eq!(back.controls, pinball);
        // Deleting it: the one before is in use.
        let mut d = back;
        d.delete_profile();
        assert_eq!((d.profile, d.profiles.len(), d.controls.clone()), (1, 2, Controls::wasd()));
        d.delete_profile();
        d.delete_profile();
        assert_eq!(d.profiles.len(), 1, "the last one stays");
        // Settings from before profiles: their controls become the first profile.
        let old = Config::parse("joy_keys=E048,E050,E04B,E04D,1D,38\n");
        assert_eq!((old.profiles.len(), old.profiles[0].0.as_str(), old.controls.keys[4]), (2, "Default", 0x1D));
    }
}
