//! One running game: the machine, its generated boot disk, input state and write-back.

use crate::keymap;
use machine::whdload::Game;
use machine::Machine;
use std::path::{Path, PathBuf};

pub struct Session {
    pub m: Machine,
    pub game: Game,
    /// The hard disk built for the game (none for a game on floppies).
    disk: Option<storage::rdb::Disk>,
    /// Disk swaps already shown (see `disk_news`).
    swaps_seen: u32,
    input: Input,
    /// The game's files a snapshot may refer to, read at the first snapshot.
    reference: Option<(Vec<machine::snapref::RefFile>, Vec<u8>)>,
    /// The WHDLoad run (first) and the WHDLoad folder's others (see `start`).
    whdloads: Vec<Vec<u8>>,
    /// Fast: the CPU runs as fast as this PC allows (see `frame`).
    faster: bool,
    /// Dynamic's top speed (sixteenths of 28 MHz, as machine::Machine::cpu_speed).
    cap: u32,
    /// The keys that work the joystick (see `key`).
    pub controls: crate::controls::Controls,
}


/// What a key press means to the frontend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    None,
    /// F12: leave the game and return to the list.
    Exit,
    /// F11: open the list of the game's floppy disks (to pick one to put in).
    DiskMenu,
}

#[derive(Default)]
struct Input {
    /// Amiga keys currently held, so they can be released when focus is lost.
    held: Vec<u8>,
    joy_keys: [bool; 6],
    pad: Pad,
    /// The controller's buttons last seen (for buttons that type Amiga keys).
    buttons: u16,
    mouse_frac: (i32, i32),
    mouse_buttons: (bool, bool),
}

/// Game controller state for port 2.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub connected: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub fire: bool,
    pub fire2: bool,
}

/// Host mouse counts per Amiga mouse count (a modern mouse reports far more counts per
/// inch than the original Amiga mouse).
const MOUSE_DIVISOR: i32 = 2;

impl Session {
    /// `show_options`: let WHDLoad show its splash window with the game's options first.
    /// `kickstarts`: the Devs:Kickstarts files for kickemu slaves (`kicklib::collect`).
    /// `whdloads`: the WHDLoad folder's programs (`whdload::find_whdload`), the first
    /// run, the others there for snapshots made with them (none for a game that boots
    /// by itself).
    /// A game on floppies boots from its first disk, with no hard disk.
    pub fn start(kick: &[u8], kickstarts: &[(String, Vec<u8>)], whdloads: &[Vec<u8>], game: &Game, show_options: bool) -> Result<Session, String> {
        let mut m = Machine::new(kick.to_vec());
        let disk = if game.floppies.is_empty() {
            let whdload = whdloads.first().map_or(&[][..], Vec::as_slice);
            let tree = machine::whdload::boot_tree(game, whdload, kickstarts, show_options)
                .map_err(|e| format!("{}: {e}", game.dir.display()))?;
            let disk = machine::disk::build_boot_disk("System", &tree).map_err(|e| e.to_string())?;
            m.attach_disk(&disk);
            Some(disk)
        } else {
            m.bus.floppy.load(machine::floppies::load(&game.floppies)?);
            None
        };
        Ok(Session { m, game: game.clone(), disk, swaps_seen: 0, input: Input::default(), reference: None, whdloads: whdloads.to_vec(), faster: false, cap: machine::FASTER_MAX, controls: Default::default() })
    }

    /// The game's speed, at the start or while it runs: Fixed a stock A1200 (14 MHz
    /// 68020, its memory as slow as chip RAM), Dynamic a 68030 from 56 MHz up to 168 MHz,
    /// as fast as this PC keeps up with. Both have the same memory, so it can change at
    /// any time.
    pub fn set_speed(&mut self, speed: crate::config::Speed) {
        use crate::config::Speed;
        self.faster = speed == Speed::Dynamic;
        self.m.set_stock(speed != Speed::Dynamic);
        self.m.narrow_bus = speed == Speed::Fixed7;
        self.m.cpu_speed = match speed {
            Speed::Fixed7 => machine::CPU_SPEED_A500,
            Speed::Fixed => machine::CPU_SPEED_SLOW,
            Speed::Dynamic => machine::CPU_SPEED,
        };
    }

    /// Dynamic's top speed, in MHz (from config::DYNAMIC_MIN_MHZ to DYNAMIC_MAX_MHZ): a
    /// lower one takes effect at once.
    pub fn set_cap(&mut self, mhz: u32) {
        self.cap = (mhz * machine::CPU_SPEED / 56).clamp(machine::CPU_SPEED, machine::FASTER_MAX);
        if self.faster {
            self.m.cpu_speed = self.m.cpu_speed.min(self.cap);
        }
    }

    /// Run one PAL frame. Returns the audio produced (48 kHz stereo, interleaved).
    pub fn frame(&mut self, audio: &mut Vec<i16>) {
        self.apply_joystick();
        if self.faster {
            // As fast as this PC keeps up with, up to the game's top speed (see
            // machine::faster_speed).
            let t0 = std::time::Instant::now();
            self.m.run_frame();
            self.m.cpu_speed = machine::faster_speed(self.m.cpu_speed, t0.elapsed().as_secs_f64(), self.cap);
        } else {
            self.m.run_frame();
        }
        audio.append(&mut self.m.bus.paula.out);
    }

    /// The game's floppy disks, for picking one: their volume names ("" if none).
    pub fn disk_names(&self) -> Vec<String> {
        self.m.bus.floppy.disks.iter().map(|d| d.name.clone()).collect()
    }

    /// The floppy disk in the drive (or going in).
    pub fn disk_in(&self) -> Option<usize> {
        self.m.bus.floppy.disk_in()
    }

    /// Put floppy disk `i` in the drive (a person's swap: the drive is empty a moment).
    pub fn insert_disk(&mut self, i: usize) {
        self.m.bus.floppy.insert(i);
    }

    /// A floppy disk has gone in since last asked (the game asked for it, or picked from
    /// the disk list): "Disk 2".
    pub fn disk_news(&mut self) -> Option<String> {
        let fl = &self.m.bus.floppy;
        if fl.swaps == self.swaps_seen {
            return None;
        }
        self.swaps_seen = fl.swaps;
        fl.disk_in().map(machine::floppies::disk_label)
    }

    /// WHDLoad has returned (the game's quit key was pressed).
    pub fn finished(&self) -> bool {
        self.m.bus.guest_exit
    }

    /// The last frame: SCREEN_W x SCREEN_ROWS, two rows per line.
    pub fn framebuffer(&self) -> &[u32] {
        &self.m.framebuffer
    }

    /// The last frame was interlaced (its two rows per line differ).
    pub fn interlaced(&self) -> bool {
        self.m.interlaced
    }

    pub fn key(&mut self, scancode: u16, pressed: bool) -> KeyAction {
        if scancode == keymap::SC_F12 {
            return if pressed { KeyAction::Exit } else { KeyAction::None };
        }
        if scancode == keymap::SC_F11 && self.m.bus.floppy.disks.len() > 1 {
            return if pressed { KeyAction::DiskMenu } else { KeyAction::None };
        }
        // The joystick's keys work it (and aren't Amiga keys meanwhile).
        if let Some(i) = self.controls.key_action(scancode) {
            self.input.joy_keys[i] = pressed;
            return KeyAction::None;
        }
        if let Some(code) = self.controls.amiga_for(scancode) {
            self.amiga_key(code, pressed);
        }
        KeyAction::None
    }

    /// An Amiga key pressed or let go (once each, however many keys or buttons type it).
    fn amiga_key(&mut self, code: u8, pressed: bool) {
        let held = self.input.held.contains(&code);
        if pressed && !held {
            self.input.held.push(code);
            self.m.key(code, true);
        } else if !pressed && held {
            self.input.held.retain(|&c| c != code);
            self.m.key(code, false);
        }
    }

    /// The controller's buttons now: those that type Amiga keys press and let go of them.
    pub fn set_buttons(&mut self, buttons: u16) {
        let before = std::mem::replace(&mut self.input.buttons, buttons);
        let changed = before ^ buttons;
        if changed == 0 {
            return;
        }
        for (bit, code) in self.controls.amiga_buttons() {
            if changed & bit != 0 {
                self.amiga_key(code, buttons & bit != 0);
            }
        }
    }

    pub fn mouse(&mut self, dx: i32, dy: i32) {
        let f = &mut self.input.mouse_frac;
        f.0 += dx;
        f.1 += dy;
        let (mx, my) = (f.0 / MOUSE_DIVISOR, f.1 / MOUSE_DIVISOR);
        f.0 -= mx * MOUSE_DIVISOR;
        f.1 -= my * MOUSE_DIVISOR;
        if mx != 0 || my != 0 {
            self.m.mouse_move(mx, my);
        }
    }

    pub fn mouse_buttons(&mut self, left: bool, right: bool) {
        if self.input.mouse_buttons != (left, right) {
            self.input.mouse_buttons = (left, right);
            self.m.mouse_buttons(left, right);
        }
    }

    pub fn set_pad(&mut self, pad: Pad) {
        self.input.pad = pad;
    }

    /// Focus lost: let go of every key and button so nothing sticks.
    pub fn release_all(&mut self) {
        for code in std::mem::take(&mut self.input.held) {
            self.m.key(code, false);
        }
        self.input.joy_keys = [false; 6];
        self.input.buttons = 0;
        self.mouse_buttons(false, false);
    }

    fn apply_joystick(&mut self) {
        let k = self.input.joy_keys;
        let p = self.input.pad;
        let (up, down, left, right) = (p.up || k[0], p.down || k[1], p.left || k[2], p.right || k[3]);
        self.m.joystick(up && !down, down && !up, left && !right, right && !left, p.fire || k[4], p.fire2 || k[5]);
    }

    /// The machine's state, to store in a snapshot slot.
    pub fn snapshot(&mut self) -> Vec<u8> {
        let kick = self.m.bus.kick.clone();
        let whdload = self.whdloads.first().map_or(&[][..], Vec::as_slice);
        let (files, dict) = self.reference.get_or_insert_with(|| machine::snapref::build(&self.game.dir, whdload, &kick));
        let mut files = files.clone();
        self.m.save_state(dict, |used| {
            machine::snapref::mark_used(&mut files, &kick, used);
            machine::snapref::encode(&files)
        })
    }

    /// Return to a snapshot. `kept`: where overwritten game files were kept (see
    /// `write_back`).
    pub fn restore(&mut self, data: &[u8], kept: &Path) -> Result<(), String> {
        let refs = Machine::snapshot_refs(data).and_then(machine::snapref::decode).map_err(|e| e.to_string())?;
        let dict = machine::snapref::rebuild(&self.game.dir, &self.whdloads, &self.m.bus.kick, &refs, Some(kept))?;
        // Keys and buttons held now mean nothing to the restored machine.
        self.release_all();
        self.m.load_state(data, &dict).map_err(|e| e.to_string())
    }

    /// Copy files the game changed (saves, high scores) back into its folder.
    /// Returns the files written. `kept`: if given, the old contents of files about to
    /// be overwritten are kept there first, for snapshots that refer to them.
    pub fn write_back(&self, kept: Option<&Path>) -> Result<Vec<PathBuf>, String> {
        let Some(disk) = &self.disk else {
            // Floppies the game wrote to go to its Saves folder.
            let keep = |old: &[u8]| match kept {
                Some(k) => machine::snapref::preserve(k, old).map_err(|e| format!("{}: {e}", k.display())),
                None => Ok(()),
            };
            let written = machine::floppies::save(&self.game.floppies, &self.m.bus.floppy.disks, keep)?;
            return Ok(written.iter().map(|p| p.strip_prefix(&self.game.dir).unwrap_or(p).to_path_buf()).collect());
        };
        let root = match self.m.read_partition(disk) {
            Some(Ok((_, root))) => root,
            Some(Err(e)) => return Err(e.to_string()),
            None => return Ok(Vec::new()),
        };
        let mut written = Vec::new();
        for (rel, data) in machine::whdload::changed_files(&self.game, &root) {
            let path = self.game.dir.join(&rel);
            if let (Some(k), Ok(old)) = (kept, std::fs::read(&path)) {
                machine::snapref::preserve(k, &old).map_err(|e| format!("{}: {e}", k.display()))?;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&path, &data).map_err(|e| format!("{}: {e}", path.display()))?;
            written.push(rel);
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the game given by AMIGA_GAME to its title screen with the real ROMs and the
    /// WHDLoad folder in AMIGA_WHDLOAD.
    #[test]
    fn real_game_session() {
        let (Ok(k), Ok(g), Ok(w)) = (std::env::var("AMIGA_KICK"), std::env::var("AMIGA_GAME"), std::env::var("AMIGA_WHDLOAD")) else {
            eprintln!("skipped: set AMIGA_KICK, AMIGA_GAME and AMIGA_WHDLOAD");
            return;
        };
        let whdloads = machine::whdload::find_whdload(w.as_ref());
        let kick = crate::config::load_kickstart(k.as_ref()).unwrap();
        let game = machine::whdload::game_in_dir(g.as_ref()).unwrap();
        let mut s = Session::start(&kick, &machine::kicklib::collect(&kick, &[]), &whdloads, &game, false).unwrap();
        let mut audio = Vec::new();
        for _ in 0..1500 {
            s.frame(&mut audio);
        }
        let fb = s.framebuffer();
        let distinct: std::collections::HashSet<u32> = fb.iter().copied().collect();
        assert!(distinct.len() > 8, "a game screen should be drawn ({} colours)", distinct.len());
        assert!(s.m.display_area.is_some(), "the playfield should be on");
        assert!(audio.len() > 48000 * 2 * 25);
        s.release_all();
        assert_eq!(s.write_back(None).unwrap(), Vec::<PathBuf>::new());
    }
}
