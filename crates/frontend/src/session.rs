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
    /// Running at Max (see `set_speed`).
    max: bool,
    /// The keys that work the joystick (see `key`).
    pub controls: crate::controls::Controls,
    /// Who has port 1: the mouse, or the second player's controller.
    port1: crate::pacing::Port1,
    /// Paused: key presses and mouse movement are left out, not saved up.
    pub paused: bool,
    /// Gone on from a snapshot, rather than started afresh.
    pub restored: bool,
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
    /// Each player's controller.
    pads: [Pad; 2],
    /// Player 1's controller's buttons last seen (for buttons that type Amiga keys).
    buttons: u16,
    mouse_frac: (i32, i32),
    mouse_buttons: (bool, bool),
}

/// A game controller's state: player 1's works port 2, player 2's port 1.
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
        Ok(Session { m, game: game.clone(), disk, swaps_seen: 0, input: Input::default(), reference: None, whdloads: whdloads.to_vec(), max: false, controls: Default::default(), port1: Default::default(), paused: false, restored: false })
    }

    /// The game's speed, at the start or while it runs: Fixed an A500 (7 MHz) or a stock
    /// A1200 (14 MHz 68020, its memory as slow as chip RAM), Max a 68030 from 56 MHz up, as
    /// fast as this PC keeps up with, with a quicker way to chip RAM. All have the same
    /// memory, so it can change at any time.
    pub fn set_speed(&mut self, speed: crate::config::Speed) {
        use crate::config::Speed;
        self.max = speed == Speed::Max;
        self.m.set_stock(!self.max);
        self.m.set_quick_bus(self.max);
        self.m.narrow_bus = speed == Speed::Fixed7;
        self.m.cpu_speed = match speed {
            Speed::Fixed7 => machine::CPU_SPEED_A500,
            Speed::Fixed => machine::CPU_SPEED_SLOW,
            Speed::Max => machine::CPU_SPEED,
        };
    }

    /// Run one PAL frame, in the time of one of `share` frames (more than one when
    /// fast-forwarding). Adds the audio produced (48 kHz stereo, interleaved).
    pub fn frame(&mut self, audio: &mut Vec<i16>, share: usize) {
        self.apply_joystick();
        if self.max {
            self.m.run_frame_max(machine::MAX_BUDGET / share.max(1) as f64);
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
        self.m.bus.floppy.insert_by_hand(i);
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
        if pressed && self.paused {
            return KeyAction::None;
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

    /// Player 1's controller's buttons now: those that type Amiga keys press and let
    /// go of them.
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
        if self.paused || !self.mouse_has_port1(dx.abs().saturating_add(dy.abs()), false) {
            return;
        }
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
        let was = self.input.mouse_buttons;
        if was != (left, right) {
            self.input.mouse_buttons = (left, right);
            if self.mouse_has_port1(0, left && !was.0 || right && !was.1) {
                self.m.mouse_buttons(left, right);
            }
        }
    }

    /// The mouse moved this far or was clicked: has it port 1 (or got it by that)?
    fn mouse_has_port1(&mut self, by: i32, click: bool) -> bool {
        let had = !self.port1.pad;
        let has = self.port1.mouse(by, click);
        if has && !had {
            let (left, right) = self.input.mouse_buttons;
            self.m.mouse_buttons(left, right);
        }
        has
    }

    /// Player `player`'s controller now.
    pub fn set_pad(&mut self, player: usize, pad: Pad) {
        self.input.pads[player] = pad;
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
        let p = self.input.pads[0];
        let (up, down, left, right) = (p.up || k[0], p.down || k[1], p.left || k[2], p.right || k[3]);
        self.m.joystick(up && !down, down && !up, left && !right, right && !left, p.fire || k[4], p.fire2 || k[5]);
        // The second player's controller, in port 1 while it has it.
        let p = self.input.pads[1];
        let had = self.port1.pad;
        self.port1.frame(p.connected, p.up || p.down || p.left || p.right || p.fire || p.fire2);
        if self.port1.pad {
            self.m.joystick_port1(p.up && !p.down, p.down && !p.up, p.left && !p.right, p.right && !p.left, p.fire, p.fire2);
        } else if had {
            // Unplugged: let go of everything, and back to the mouse.
            let (left, right) = self.input.mouse_buttons;
            self.m.joystick_port1(false, false, false, false, left, right);
        }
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
        self.m.load_state(data, &dict).map_err(|e| e.to_string())?;
        self.restored = true;
        Ok(())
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

    /// Leaves the game given by AMIGA_GAME_COPY (a copy: its files are changed) and goes on
    /// from there in a new session, though the game's files have changed since, twice over:
    /// it plays on exactly as if it had never been left.
    #[test]
    fn real_game_continues() {
        use crate::snapshots;
        let (Ok(k), Ok(g), Ok(w)) = (std::env::var("AMIGA_KICK"), std::env::var("AMIGA_GAME_COPY"), std::env::var("AMIGA_WHDLOAD")) else {
            eprintln!("skipped: set AMIGA_KICK, AMIGA_GAME_COPY and AMIGA_WHDLOAD");
            return;
        };
        let whdloads = machine::whdload::find_whdload(w.as_ref());
        let kick = crate::config::load_kickstart(k.as_ref()).unwrap();
        let game = machine::whdload::game_in_dir(g.as_ref()).unwrap();
        let start = || Session::start(&kick, &machine::kicklib::collect(&kick, &[]), &whdloads, &game, false).unwrap();
        let mut audio = Vec::new();
        let mut run = |s: &mut Session, n: usize| {
            audio.clear();
            for _ in 0..n {
                s.frame(&mut audio, 1);
            }
            (s.framebuffer().to_vec(), audio.clone())
        };
        let dir = std::env::temp_dir().join(format!("bbplace{}", std::process::id()));
        let (path, kept) = (snapshots::place_path(&dir), dir.join(snapshots::KEPT));
        let mut s = start();
        run(&mut s, 2000);
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let state = s.snapshot();
            let info = snapshots::SlotInfo { when: "now".into(), thumb_w: 1, thumb_h: 1, thumb: vec![0] };
            snapshots::save(&path, &info, &state).unwrap();
            eprintln!("place saved in {:?}, {} KB", t.elapsed(), state.len() / 1024);
            // Every file it may refer to is overwritten, the old ones kept first.
            for f in std::fs::read_dir(&game.dir).unwrap().flatten().filter(|f| f.path().is_file()) {
                let mut data = std::fs::read(f.path()).unwrap();
                machine::snapref::preserve(&kept, &data).unwrap();
                data.push(0);
                std::fs::write(f.path(), data).unwrap();
            }
            let count = || std::fs::read_dir(&kept).unwrap().count();
            let before = count();
            snapshots::prune_kept(&dir);
            eprintln!("kept files: {before}, {} still needed", count());
            let mut again = start();
            assert!(!again.restored);
            again.restore(&snapshots::read_state(&path).unwrap(), &kept).unwrap();
            assert!(again.restored);
            assert!(run(&mut s, 300) == run(&mut again, 300), "it plays on the same");
            s = again;
        }
        std::fs::remove_dir_all(&dir).ok();
    }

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
            s.frame(&mut audio, 1);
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
