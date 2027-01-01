//! The Windows application: one borderless fullscreen window that shows either the game
//! list or the running game.
//!
//! The window procedure only queues events; all work happens in the main loop, so there
//! is no re-entrancy to worry about.

use crate::config::{self, Config, Speed};
use crate::controls;
use crate::docs::{self, Doc};
use crate::launcher::{FAVOURITES, Hit, Launcher, Nav, Row};
use crate::pick::{self, Pick};
use crate::scale::{self, AutoView, Scaler};
use crate::session::{self, KeyAction, Session};
use crate::snapshots::{self, SlotInfo, SLOTS};
use crate::win32::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

const TITLE: &str = "Bootblock";
/// PAL frame rate (313 lines of 227 colour clocks).
const FRAME_HZ: f64 = 3_546_895.0 / (227.0 * 313.0);

#[derive(Clone, Copy, Debug)]
enum Event {
    Key { scancode: u16, down: bool, repeat: bool },
    Char(char),
    Mouse { dx: i32, dy: i32, buttons: u16 },
    /// Wheel turned (120 per notch), with Shift held or not.
    Wheel { delta: i32, shift: bool },
    /// Horizontal wheel or tilt (positive: right).
    HWheel(i32),
    Click { x: i32, y: i32, double: bool },
    MouseMove { x: i32, y: i32 },
    MouseUp,
    Activate(bool),
    Paint,
    Close,
    /// The window's maximise button (or a double click on its title bar).
    FullScreen,
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    /// True while a game runs in the foreground: the keyboard hook then swallows the
    /// Windows keys (they are the Amiga keys) instead of opening the Start menu.
    static GRAB_WIN_KEYS: Cell<bool> = const { Cell::new(false) };
    /// A game is being played in the window in front: its keys come from the keyboard
    /// hook (see `keyboard_hook`), not from the window's key messages.
    static KEYS_FROM_HOOK: Cell<bool> = const { Cell::new(false) };
    /// Keys the hook has seen held (by scan code, 0xE0 ones from 256), to tell a key
    /// held down repeating from a new press.
    static HOOK_HELD: RefCell<[bool; 512]> = const { RefCell::new([false; 512]) };
    static HOOK: Cell<HHOOK> = const { Cell::new(null_mut()) };
    /// Shape (width, height) the window's inside keeps while it's resized: the screen's.
    static ASPECT: Cell<(i32, i32)> = const { Cell::new((16, 9)) };
    /// The smallest inside a window may have (see `min_client`).
    static MIN_CLIENT: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
}

fn push(e: Event) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            let sc = ((lp >> 16) & 0xFF) as u16 | if lp & (1 << 24) != 0 { 0xE000 } else { 0 };
            let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            // In a game the keys come from the hook instead (see `keyboard_hook`).
            if !KEYS_FROM_HOOK.with(Cell::get) {
                push(Event::Key { scancode: sc, down, repeat: down && lp & (1 << 30) != 0 });
            }
            if msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP {
                // Keep Alt+F4 working.
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            0
        }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp as u32) {
                push(Event::Char(c));
            }
            0
        }
        // Alt and F10 are Amiga keys: never open the (non-existent) window menu.
        WM_SYSCOMMAND if wp & 0xFFF0 == SC_KEYMENU => 0,
        // Maximising the window means going back to full screen.
        WM_SYSCOMMAND if wp & 0xFFF0 == SC_MAXIMIZE => {
            push(Event::FullScreen);
            0
        }
        WM_INPUT => {
            let mut buf = [0u64; 8];
            let mut size = std::mem::size_of_val(&buf) as u32;
            let got = GetRawInputData(lp as HANDLE, RID_INPUT, buf.as_mut_ptr().cast(), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32);
            if got != u32::MAX && got as usize >= std::mem::size_of::<RAWINPUTHEADER>() + std::mem::size_of::<RAWMOUSE>() {
                let header = *(buf.as_ptr() as *const RAWINPUTHEADER);
                if header.dwType == RIM_TYPEMOUSE {
                    let mouse = *((buf.as_ptr() as *const u8).add(std::mem::size_of::<RAWINPUTHEADER>()) as *const RAWMOUSE);
                    let (dx, dy) = if mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0 { (0, 0) } else { (mouse.lLastX, mouse.lLastY) };
                    push(Event::Mouse { dx, dy, buttons: mouse.usButtonFlags });
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEWHEEL => {
            push(Event::Wheel { delta: (wp >> 16) as u16 as i16 as i32, shift: wp & MK_SHIFT != 0 });
            0
        }
        WM_MOUSEHWHEEL => {
            push(Event::HWheel((wp >> 16) as u16 as i16 as i32));
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            push(Event::Click { x, y, double: msg == WM_LBUTTONDBLCLK });
            0
        }
        WM_MOUSEMOVE => {
            push(Event::MouseMove { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 });
            0
        }
        WM_LBUTTONUP => {
            push(Event::MouseUp);
            0
        }
        WM_ACTIVATE => {
            push(Event::Activate(wp & 0xFFFF != 0));
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            push(Event::Paint);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZING => {
            let r = &mut *(lp as *mut RECT);
            let mut frame = RECT::default();
            AdjustWindowRectEx(&mut frame, WS_WINDOWED, 0, 0);
            *r = keep_aspect(*r, wp, (frame.right - frame.left, frame.bottom - frame.top), ASPECT.with(Cell::get), MIN_CLIENT.with(Cell::get));
            1
        }
        // Not smaller than that by any other way either (keyboard sizing, snapping).
        WM_GETMINMAXINFO => {
            let (w, h) = MIN_CLIENT.with(Cell::get);
            if w > 0 {
                let mut frame = RECT::default();
                AdjustWindowRectEx(&mut frame, WS_WINDOWED, 0, 0);
                let mmi = &mut *(lp as *mut MINMAXINFO);
                mmi.ptMinTrackSize = POINT { x: w + frame.right - frame.left, y: h + frame.bottom - frame.top };
            }
            0
        }
        WM_SIZE => {
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_CLOSE => {
            push(Event::Close);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn keyboard_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(HOOK.with(Cell::get), code, wp, lp);
    }
    let k = &*(lp as *const KBDLLHOOKSTRUCT);
    // Windows keys (the Amiga keys) and Print Screen (Windows only reports its release
    // as a message), else the key's scan code (0xE0 for the extended ones).
    let windows_key = matches!(k.vkCode, 0x5B | 0x5C | 0x2C);
    let sc = match k.vkCode {
        0x5B => 0xE05B,
        0x5C => 0xE05C,
        0x2C => 0xE037,
        // Right Shift: plain 0x36 however Windows flags it. (Left Shift keeps its flag:
        // the "fake" shifts some keyboards send around the arrow keys come as 0xE02A,
        // which isn't an Amiga key.)
        0xA1 => 0x36,
        _ => (k.scanCode & 0xFF) as u16 | if k.flags & LLKHF_EXTENDED != 0 { 0xE000 } else { 0 },
    };
    let down = k.flags & LLKHF_UP == 0;
    // In a game, every key from here: each press and release as it happens. The
    // window's key messages leave some out (letting go of one Shift while the other is
    // held only shows once both are up, which left a pinball flipper stuck). Keys still
    // go on to Windows as usual.
    let from_hook = KEYS_FROM_HOOK.with(Cell::get);
    if from_hook {
        let slot = (sc & 0xFF) as usize | if sc & 0xE000 != 0 { 256 } else { 0 };
        let repeat = HOOK_HELD.with(|h| std::mem::replace(&mut h.borrow_mut()[slot], down)) && down;
        push(Event::Key { scancode: sc, down, repeat });
    }
    // With the mouse taken, the Windows keys and Print Screen are the Amiga's alone.
    if windows_key && GRAB_WIN_KEYS.with(Cell::get) {
        if !from_hook {
            push(Event::Key { scancode: sc, down, repeat: false });
        }
        return 1;
    }
    CallNextHookEx(HOOK.with(Cell::get), code, wp, lp)
}

// ------------------------------------------------------------------ audio output

struct Slot {
    hdr: WAVEHDR,
    buf: Vec<i16>,
    queued: bool,
}

/// waveOut stream fed one emulated frame at a time.
struct Audio {
    out: HWAVEOUT,
    /// Boxed so each WAVEHDR keeps its address while waveOut owns it.
    #[allow(clippy::vec_box)]
    slots: Vec<Box<Slot>>,
}

/// Buffers queued beyond this are dropped to keep latency low (~120 ms).
const MAX_QUEUED: usize = 6;
/// Buffers the audio queue is steered towards (~60 ms).
const AUDIO_TARGET: usize = 3;

impl Audio {
    fn open() -> Option<Audio> {
        let rate = chipset::paula::SAMPLE_RATE;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM,
            nChannels: 2,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut out: HWAVEOUT = null_mut();
        if unsafe { waveOutOpen(&mut out, WAVE_MAPPER, &fmt, 0, 0, 0) } != 0 {
            return None;
        }
        let slots = (0..MAX_QUEUED + 2)
            .map(|_| {
                Box::new(Slot {
                    hdr: WAVEHDR { lpData: null_mut(), dwBufferLength: 0, dwBytesRecorded: 0, dwUser: 0, dwFlags: 0, dwLoops: 0, lpNext: null_mut(), reserved: 0 },
                    buf: Vec::new(),
                    queued: false,
                })
            })
            .collect();
        Some(Audio { out, slots })
    }

    fn reclaim(&mut self) -> usize {
        let size = std::mem::size_of::<WAVEHDR>() as u32;
        let mut busy = 0;
        for s in self.slots.iter_mut() {
            if s.queued {
                if s.hdr.dwFlags & WHDR_DONE != 0 {
                    unsafe { waveOutUnprepareHeader(self.out, &mut s.hdr, size) };
                    s.queued = false;
                } else {
                    busy += 1;
                }
            }
        }
        busy
    }

    fn queue(&mut self, samples: &[i16]) {
        let size = std::mem::size_of::<WAVEHDR>() as u32;
        let Some(s) = self.slots.iter_mut().find(|s| !s.queued) else { return };
        s.buf.clear();
        s.buf.extend_from_slice(samples);
        s.hdr.lpData = s.buf.as_mut_ptr().cast();
        s.hdr.dwBufferLength = (s.buf.len() * 2) as u32;
        s.hdr.dwFlags = 0;
        unsafe {
            if waveOutPrepareHeader(self.out, &mut s.hdr, size) == 0 {
                s.queued = waveOutWrite(self.out, &mut s.hdr, size) == 0;
                if !s.queued {
                    waveOutUnprepareHeader(self.out, &mut s.hdr, size);
                }
            }
        }
    }

    /// `volume`: 0..=100.
    fn submit(&mut self, samples: &[i16], volume: u8) {
        let busy = self.reclaim();
        if busy >= MAX_QUEUED || samples.is_empty() {
            return;
        }
        if busy == 0 {
            // Starting (or after an underrun): put two frames of silence ahead so small
            // timing jitter doesn't cause clicks.
            let silence = vec![0i16; samples.len() * 2];
            self.queue(&silence);
        }
        // Loudness follows the square of the slider position (closer to how we hear).
        let gain = (volume as i32 * volume as i32 * 65536) / 10000;
        let mut out: Vec<i16> = samples.iter().map(|&v| ((v as i32 * gain) >> 16) as i16).collect();
        // Keep the queue near its target: the emulator runs locked to the display, which
        // is a hair faster or slower than a real Amiga. Dropping or repeating a couple of
        // samples now and then is inaudible; a whole dropped buffer would click.
        match crate::pacing::audio_trim(busy, AUDIO_TARGET) {
            n if n > 0 => {
                for _ in 0..n {
                    let mid = (out.len() / 4) * 2;
                    if out.len() > 4 {
                        out.drain(mid..mid + 2);
                    }
                }
            }
            n if n < 0 => {
                for _ in 0..-n {
                    let mid = (out.len() / 4) * 2;
                    if out.len() >= 2 {
                        let pair = [out[mid], out[mid + 1]];
                        out.splice(mid..mid, pair);
                    }
                }
            }
            _ => {}
        }
        self.queue(&out);
    }

    fn stop(&mut self) {
        unsafe { waveOutReset(self.out) };
        self.reclaim();
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
        unsafe { waveOutClose(self.out) };
    }
}

// ------------------------------------------------------------------ controller

/// A controller's buttons and left stick (x, y).
type RawPad = (u16, i16, i16);

struct XInput {
    get_state: Option<XInputGetStateFn>,
    /// The controllers plugged in, a bit each. Looking for one that isn't there is slow, so
    /// a thread of its own does it, once a second.
    plugged: std::sync::Arc<std::sync::atomic::AtomicU8>,
    players: crate::pacing::Players,
}

impl XInput {
    fn load() -> XInput {
        let mut get_state = None;
        for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"] {
            unsafe {
                let h = LoadLibraryW(wide(dll).as_ptr());
                if !h.is_null() {
                    let p = GetProcAddress(h, c"XInputGetState".as_ptr().cast());
                    if !p.is_null() {
                        get_state = Some(std::mem::transmute::<FARPROC, XInputGetStateFn>(p));
                        break;
                    }
                }
            }
        }
        let plugged = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        if let Some(get) = get_state {
            let look = move || {
                let there = |i: &u32| unsafe { get(*i, &mut XINPUT_STATE::default()) } == 0;
                (0..4u32).filter(there).fold(0u8, |m, i| m | 1 << i)
            };
            plugged.store(look(), Ordering::Relaxed);
            let found = plugged.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                found.store(look(), Ordering::Relaxed);
            });
        }
        XInput { get_state, plugged, players: Default::default() }
    }

    /// Player 1's and player 2's controllers, if they're plugged in.
    fn poll(&mut self) -> [Option<RawPad>; 2] {
        let Some(get) = self.get_state else { return [None; 2] };
        self.players.update(self.plugged.load(Ordering::Relaxed));
        self.players.pads.map(|p| {
            let i = p?;
            let mut st = XINPUT_STATE::default();
            if unsafe { get(i, &mut st) } != 0 {
                // Just unplugged.
                self.plugged.fetch_and(!(1 << i), Ordering::Relaxed);
                return None;
            }
            Some((st.Gamepad.wButtons, st.Gamepad.sThumbLX, st.Gamepad.sThumbLY))
        })
    }
}

// ------------------------------------------------------------------ the app

struct App {
    hwnd: HWND,
    /// Kickstart and WHDLoad Kickstart files, once a good ROMs folder is chosen.
    roms: Option<config::Roms>,
    /// Required Kickstart files not in the chosen folder (shown in red beside its button).
    kick_missing: Vec<&'static str>,
    /// The WHDLoad folder's WHDLoad programs, the one to run first (see
    /// `whdload::find_whdload`); empty until a folder with one in is chosen.
    whdloads: Vec<Vec<u8>>,
    games_dir: Option<PathBuf>,
    /// The folder of games on floppy disk images (see config::Config::floppies).
    floppies_dir: Option<PathBuf>,
    cfg: Config,
    exe_dir: PathBuf,
    /// Where the two folder buttons were drawn (click targets).
    kick_button: RECT,
    whdload_button: RECT,
    games_button: RECT,
    floppies_button: RECT,
    /// The Paths menu: its button beside the title, and whether its panel is open.
    paths_button: RECT,
    paths_open: bool,
    /// The bin after each chosen folder (ROM, WHDLoad, WHDLoad games, floppy games),
    /// which clears it; empty where none is chosen.
    folder_clear: [RECT; 4],
    /// The search box (right of the WHDLoad options tick box) and its clear cross.
    search_box: RECT,
    search_clear: RECT,
    /// Close (cross) and about (question mark) buttons at the top right, and which of
    /// them the mouse is over.
    close_button: RECT,
    help_button: RECT,
    /// Switches between full screen and a window.
    window_button: RECT,
    /// Looks through both folders again (beside the game count).
    refresh_button: RECT,
    hover: Hover,
    /// Screen line of the letter heading under the mouse, lit up.
    hover_heading: Option<usize>,
    /// Last mouse position in the window (for the wheel).
    mouse_pos: (i32, i32),
    /// Where the WHDLoad options tick box was drawn (click target).
    checkbox: RECT,
    /// The "Allow game continue" one.
    continue_box: RECT,
    /// The speed buttons in the list's header.
    speed_buttons: [RECT; 3],
    /// The Load button under them: starts the selected game, as a double click does.
    load_button: RECT,
    /// The Continue button, when the selected game was left somewhere.
    continue_button: RECT,
    /// The cross joined to its right, which deletes the place.
    continue_cross: RECT,
    /// The running game has shown (or played) something: its start-up is over.
    begun: bool,
    /// In a game with the mouse let go: the speed buttons, top left.
    game_speed_buttons: [RECT; 3],
    /// In a game with the mouse let go, beside them: Pause and Fast-forward.
    play_buttons: [RECT; 2],
    /// How the game plays: normally, paused or fast.
    play: Play,
    /// The sound fast-forward left out, to fade the next in from.
    fast_tail: Vec<i16>,
    /// The Controls menu, while it's open.
    controls_menu: Option<ControlsMenu>,
    /// A snapshot slot whose cross was clicked: its "Delete?" button shows until the next
    /// click.
    delete_confirm: Option<(SlotPlace, usize)>,
    /// The selected game's ReadMe and Manual, if it has them (its folder, then each file).
    doc_files: Option<(PathBuf, [Option<PathBuf>; 2])>,
    /// Where the ReadMe and Manual buttons were drawn beside the title (empty when not).
    doc_buttons: [RECT; 2],
    /// The ReadMe or Manual open over the list, until the next click elsewhere.
    doc_panel: Option<DocPanel>,
    /// A click just closed that panel: a double click it began is ignored.
    swallow_double: bool,
    /// Mouse drag in progress (scroll bar or volume slider).
    dragging: Option<Drag>,
    /// Where the volume slider track was drawn.
    volume_track: RECT,
    /// The selected game's snapshot slots, as the list shows them (its snapshot folder,
    /// what each slot holds); read again when the selection changes or a game ends.
    /// (Its slots, then where it was left.)
    launch_slots: Option<(PathBuf, Vec<Option<SlotInfo>>)>,
    /// Where the list drew those slots (empty when it shows none).
    launch_slot_rects: Vec<RECT>,
    /// Running flat out (no pacing, no sound) until the game shows its first picture.
    warp: bool,
    /// Frames in a row with a blank picture and no sound.
    quiet_frames: u32,
    /// Display refreshes per emulated frame when locked to a 50 Hz-multiple display.
    refreshes: Option<u32>,
    scaler: Scaler,
    /// Which part of the picture is shown (follows the game's display area).
    view: AutoView,
    /// Last picture position, to know when the black borders need repainting.
    last_dest: (i32, i32, i32, i32),
    launcher: Launcher,
    session: Option<Session>,
    audio: Option<Audio>,
    xinput: XInput,
    active: bool,
    cursor_hidden: bool,
    /// The middle mouse button has let go of the mouse during a game (it presses again to
    /// take it back).
    mouse_released: bool,
    redraw: bool,
    clear_borders: bool,
    audio_buf: Vec<i16>,
    next_frame: f64,
    /// When the last game frame's refresh came (pacing when locked to the display).
    vsync_at: f64,
    qpc_freq: f64,
    /// The snapshot slot menu, when open.
    snap_menu: Option<SnapMenu>,
    /// The floppy disk list (F11, or the disk button with the mouse let go).
    disk_menu: Option<DiskMenu>,
    /// A drop-down list, while it's open (see `pick`).
    pick: Option<Pick>,
    /// A letter was typed to pick from it, and is still held: its repeats aren't a search.
    pick_typed: bool,
    /// Keys the disk list took: their releases aren't the Amiga's either.
    swallow_up: Vec<u16>,
    /// A short message over the game ("Saved to slot 2") and when it goes.
    toast: Option<(String, f64)>,
    /// Show the next frame's area at once (after loading a snapshot), not by easing.
    cut_view: bool,
    /// Off-screen frame for drawing the picture with buttons over it.
    back: Option<BackBuffer>,
    /// The last frame had buttons or a message over it (the borders need clearing after).
    overlaid: bool,
    /// The restart button's picture: (size, background, pixels).
    restart_icon: Option<(i32, u32, Vec<u32>)>,
}

struct BackBuffer {
    dc: HDC,
    bmp: HGDIOBJ,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

/// How the game plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Play {
    Normal,
    Paused,
    /// Fast-forward (`pacing::FAST` times).
    Fast,
}

/// The Controls menu's first heading, and the players its drop-down offers.
const CONTROLS_HEADING: &str = "Controls for";
const PLAYERS: [&str; 2] = ["Player 1", "Player 2"];

/// The Controls menu: the action whose key (true) or controller button (false) is being
/// chosen, if any, and the controller's buttons last seen (to catch a new press).
struct ControlsMenu {
    waiting: Option<Wait>,
    /// Each controller's buttons last seen (all set until the first report, so buttons
    /// already held when the menu opened don't count as pressed).
    buttons_before: [u16; 2],
    /// Whose controller is shown (0 or 1), and whether there are two to choose from.
    player: usize,
    two: bool,
    /// PC keys held now, lighting what they work while nothing is being set.
    held_keys: Vec<u16>,
    /// The profile's new name being typed.
    renaming: Option<String>,
}

impl ControlsMenu {
    /// Player `player`'s controller buttons held now (none known yet: none).
    fn buttons_held(&self, player: usize) -> u16 {
        if self.buttons_before[player] == 0xFFFF { 0 } else { self.buttons_before[player] }
    }

    /// Is `i` being pressed (and nothing being set)?
    fn pressing(&self, i: controls::Input) -> bool {
        self.waiting.is_none()
            && match i {
                controls::Input::Key(k) => k != 0 && self.held_keys.contains(&k),
                controls::Input::Button(b) => b != 0 && self.buttons_held(0) & b != 0,
            }
    }
}

/// What the Controls menu waits to be given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// A joystick action's key (true) or controller button (false).
    Joy(usize, bool),
    /// The Windows key or controller button for an Amiga key.
    Amiga(u8),
}

/// Where the Controls menu's parts are.
struct MenuLayout {
    panel: RECT,
    /// Whose controller is shown: the drop-down after the heading.
    player: RECT,
    /// The joystick actions' keyboard and controller boxes.
    cells: [[RECT; 2]; 6],
    defaults: RECT,
    close: RECT,
    /// The Amiga keyboard's heading and keys (as `amiga_keys::KEYS`).
    kb_head: i32,
    keys: Vec<RECT>,
    /// The line under the keyboard saying what a key is bound to.
    info: i32,
    /// The profile switcher, bottom left: its label's x, then previous, name, next, new
    /// and delete.
    profile_label: i32,
    profile: [RECT; 5],
}

/// A ReadMe or Manual shown over the list: its lines, the first one in view, and where
/// it was last drawn (its panel, its scroll bar, and how many lines fit).
struct DocPanel {
    doc: Doc,
    /// The document's own lines, and wrapped as shown, to `cols` characters.
    text: Vec<String>,
    lines: Vec<String>,
    cols: usize,
    first: usize,
    rect: RECT,
    track: RECT,
    thumb: RECT,
    shown: usize,
}

impl DocPanel {
    fn scroll(&mut self, by: isize) {
        let last = self.lines.len().saturating_sub(self.shown.max(1));
        self.first = (self.first as isize + by).clamp(0, last as isize) as usize;
    }
}

/// Where a snapshot's picture is shown: the list's slots, or the in-game snapshot menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotPlace {
    List,
    Menu,
    /// Not a slot: the place the player left, by its Continue button.
    Continue,
}

/// The red cross in the top right corner of a saved slot's picture (deletes it), its border
/// along the picture's: as big as the Continue button's.
fn slot_cross(thumb: RECT, row_h: i32) -> RECT {
    let s = row_h.min((thumb.bottom - thumb.top) * 2 / 5).max(8);
    RECT { left: thumb.right - s, top: thumb.top, right: thumb.right, bottom: thumb.top + s }
}

/// The "Delete?" button over a slot's picture, after its cross is clicked: across the
/// lower third, clear of the cross, so that a double click there deletes nothing.
fn slot_confirm(thumb: RECT, row_h: i32) -> RECT {
    // (With room for its edge, inside the picture's border. In a small picture it's higher
    // than a third, for its text.)
    let highest = slot_cross(thumb, row_h).bottom + 2 + row_h / 8;
    let edge = 2 + border_width(row_h);
    let bottom = thumb.bottom - edge;
    let h = ((thumb.bottom - thumb.top) / 3 - 4).max(row_h * 3 / 4).min(bottom - highest);
    RECT { left: thumb.left + edge, top: bottom - h, right: thumb.right - edge, bottom }
}

/// A saved slot's cross, and the "Delete?" button if it was clicked; the cross or the
/// button's text black under the mouse (`hover`: none, cross, button).
unsafe fn draw_slot_delete(dc: HDC, thumb: RECT, row_h: i32, confirm: bool, hover: u8) {
    draw_red_cross(dc, &slot_cross(thumb, row_h), row_h, hover == 1);
    if confirm {
        draw_confirm(dc, slot_confirm(thumb, row_h), row_h, hover == 2);
    }
}

/// The button that deletes a snapshot: a cross in a red `r`, black if `lit`, else white.
unsafe fn draw_red_cross(dc: HDC, r: &RECT, row_h: i32, lit: bool) {
    fill_colour(dc, r, rgb(0xC0, 0x30, 0x30));
    let ink = CreateSolidBrush(if lit { rgb(0, 0, 0) } else { rgb(0xFF, 0xFF, 0xFF) });
    draw_cross(dc, r, ink);
    DeleteObject(ink);
    draw_border(dc, r, row_h, BORDER);
}

/// A "Delete?" button in `b`, a white edge around it, its text black if `lit`.
unsafe fn draw_confirm(dc: HDC, b: RECT, row_h: i32, lit: bool) {
    fill_colour(dc, &RECT { left: b.left - 2, top: b.top - 2, right: b.right + 2, bottom: b.bottom + 2 }, rgb(0xFF, 0xFF, 0xFF));
    fill_colour(dc, &b, rgb(0xC0, 0x30, 0x30));
    let face = wide("Segoe UI");
    let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, if lit { rgb(0, 0, 0) } else { rgb(0xFF, 0xFF, 0xFF) });
    let v: Vec<u16> = "Delete?".encode_utf16().collect();
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
    TextOutW(dc, b.left + (b.right - b.left - sz.cx) / 2, b.top + (b.bottom - b.top - sz.cy) / 2, v.as_ptr(), v.len() as i32);
    SelectObject(dc, old);
    DeleteObject(font);
}

/// The list of a floppy game's disks, to put one in the drive.
struct DiskMenu {
    /// The row picked with the cursor keys.
    sel: usize,
    /// Opened with F11 while playing: the mouse is let go for it, and taken again when
    /// it closes.
    recapture: bool,
}

/// The snapshot menu: saving or loading, and what each slot holds.
struct SnapMenu {
    save: bool,
    slots: Vec<Option<SlotInfo>>,
}

fn now(freq: f64) -> f64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    c as f64 / freq
}

/// The cross of the close button: two strokes centred on it (a "\u{00D7}" character sits
/// low in the font's box).
unsafe fn draw_cross(dc: HDC, r: &RECT, brush: HBRUSH) {
    let bsz = r.right - r.left;
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let half = bsz / 5;
    let t = (bsz / 12).max(2);
    for i in -half..=half {
        for x in [cx + i, cx - i] {
            let y = cy + i;
            FillRect(dc, &RECT { left: x - t / 2, top: y - t / 2, right: x - t / 2 + t, bottom: y - t / 2 + t }, brush);
        }
    }
}

/// The refresh button's picture, `size` pixels square (0x00RRGGBB, top row first): a
/// clockwise circular arrow with a gap at the top right and a solid arrowhead, drawn
/// smoothly (each pixel's colour mixes `fg` and `bg` by how much of it the shape covers).
fn refresh_icon(size: i32, fg: u32, bg: u32) -> Vec<u32> {
    let s = size as f64;
    let (cx, cy) = (s / 2.0, s / 2.0);
    let radius = s * 0.25;
    let half_w = (s * 0.045).max(0.9);
    // The ring runs clockwise from START to END degrees (0 = 12 o'clock).
    const START: f64 = 70.0;
    const END: f64 = 330.0;
    let point = |deg: f64, r: f64| {
        let a = deg.to_radians();
        (cx + r * a.sin(), cy - r * a.cos())
    };
    // Arrowhead at the ring's end, pointing clockwise along it.
    let e = END.to_radians();
    let (ex, ey) = point(END, radius);
    let (tx, ty) = (e.cos(), e.sin()); // clockwise direction there
    let (nx, ny) = (e.sin(), -e.cos()); // outwards
    let head_len = s * 0.17;
    let head_half = s * 0.13;
    let base = (ex - tx * s * 0.02, ey - ty * s * 0.02);
    let tri = [
        (base.0 + tx * head_len, base.1 + ty * head_len),
        (base.0 + nx * head_half, base.1 + ny * head_half),
        (base.0 - nx * head_half, base.1 - ny * head_half),
    ];
    let in_tri = |x: f64, y: f64| {
        let side = |(ax, ay): (f64, f64), (bx, by): (f64, f64)| (bx - ax) * (y - ay) - (by - ay) * (x - ax);
        let (a, b, c) = (side(tri[0], tri[1]), side(tri[1], tri[2]), side(tri[2], tri[0]));
        (a >= 0.0 && b >= 0.0 && c >= 0.0) || (a <= 0.0 && b <= 0.0 && c <= 0.0)
    };
    let (sx, sy) = point(START, radius);
    let inside = |x: f64, y: f64| {
        let (dx, dy) = (x - cx, y - cy);
        let deg = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
        let on_ring = ((dx * dx + dy * dy).sqrt() - radius).abs() <= half_w && (START..=END).contains(&deg);
        // A rounded tail end.
        let cap = (x - sx).powi(2) + (y - sy).powi(2) <= half_w * half_w;
        on_ring || cap || in_tri(x, y)
    };
    let mix = |f: f64| {
        let ch = |sh: u32| {
            let (a, b) = (((fg >> sh) & 0xFF) as f64, ((bg >> sh) & 0xFF) as f64);
            ((a * f + b * (1.0 - f)).round() as u32) << sh
        };
        ch(16) | ch(8) | ch(0)
    };
    const N: i32 = 4;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..N {
                for sx in 0..N {
                    let x = px as f64 + (sx as f64 + 0.5) / N as f64;
                    let y = py as f64 + (sy as f64 + 0.5) / N as f64;
                    hits += inside(x, y) as i32;
                }
            }
            out.push(mix(hits as f64 / (N * N) as f64));
        }
    }
    out
}

/// The picture on the Pause and Fast-forward buttons, `size` pixels square (0x00RRGGBB, top
/// row first), in `ink` on `bg`: two bars, two arrowheads, or one to play on. Drawn
/// smoothly, as the refresh icon.
fn play_icon(size: i32, picture: Play, ink: u32, bg: u32) -> Vec<u32> {
    // An arrowhead from `x0` to `x1`, `h` high either side of the middle.
    let arrow = |x: f64, y: f64, x0: f64, x1: f64, h: f64| x >= x0 && y.abs() <= h * (x1 - x) / (x1 - x0);
    let inside = |x: f64, y: f64| match picture {
        Play::Paused => (0.10..=0.32).contains(&x.abs()) && y.abs() <= 0.44,
        Play::Normal => arrow(x, y, -0.34, 0.48, 0.48),
        Play::Fast => arrow(x, y, -0.56, 0.02, 0.42) || arrow(x, y, 0.02, 0.60, 0.42),
    };
    const N: i32 = 4;
    let half = size as f64 / 2.0;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let at = |p: i32, k: i32| (p as f64 + (k as f64 + 0.5) / N as f64 - half) / half;
            let hits = (0..N * N).filter(|k| inside(at(px, k % N), at(py, k / N))).count() as u32;
            let n = (N * N) as u32;
            let mix = |sh: u32| (((ink >> sh) & 0xFF) * hits + ((bg >> sh) & 0xFF) * (n - hits)) / n << sh;
            out.push(mix(16) | mix(8) | mix(0));
        }
    }
    out
}

/// A tick, `size` pixels square (0x00RRGGBB, top row first), in `ink` on `bg`. Drawn
/// smoothly, as the refresh icon.
fn tick_icon(size: i32, ink: u32, bg: u32) -> Vec<u32> {
    // How far (x, y) is from the line from `a` to `b`.
    let off = |x: f64, y: f64, a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (x - a.0 - t * dx).hypot(y - a.1 - t * dy)
    };
    let (start, turn, end) = ((0.12, 0.55), (0.38, 0.80), (0.88, 0.24));
    const N: i32 = 4;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let at = |p: i32, k: i32| (p as f64 + (k as f64 + 0.5) / N as f64) / size as f64;
            let hit = |k: &i32| {
                let (x, y) = (at(px, k % N), at(py, k / N));
                off(x, y, start, turn).min(off(x, y, turn, end)) <= 0.075
            };
            let (hits, n) = ((0..N * N).filter(hit).count() as u32, (N * N) as u32);
            let mix = |sh: u32| (((ink >> sh) & 0xFF) * hits + ((bg >> sh) & 0xFF) * (n - hits)) / n << sh;
            out.push(mix(16) | mix(8) | mix(0));
        }
    }
    out
}

/// A drop-down's arrow: rows narrowing to a point, `size` wide from `x`, about `mid`.
unsafe fn draw_down_arrow(dc: HDC, x: i32, mid: i32, size: i32, ink: u32) {
    let brush = CreateSolidBrush(ink);
    let h = size / 2 + 1;
    for k in 0..h {
        let inset = size * k / (2 * h);
        FillRect(dc, &RECT { left: x + inset, top: mid - h / 2 + k, right: x + size - inset, bottom: mid - h / 2 + k + 1 }, brush);
    }
    DeleteObject(brush);
}

/// A five-pointed star, `size` pixels square (0x00RRGGBB, top row first), in `fill` with an
/// outline in `edge`, on `bg`. Drawn smoothly, as the refresh icon.
fn star_icon(size: i32, fill: u32, edge: u32, bg: u32) -> Vec<u32> {
    let radius = size as f64 / 2.0;
    // (Its points reach less far down than up: a little low, it looks centred.)
    let (cx, cy) = (radius, radius * 1.06);
    // How far out (x, y) is, 1 being on the outline of the star: measured in the half of a
    // point it's in, whose edge runs from the tip to the notch between two points.
    let half = std::f64::consts::PI / 5.0;
    let (nx, ny) = (0.42 * half.cos(), 0.42 * half.sin());
    let out_at = |x: f64, y: f64| {
        let (dx, dy) = ((x - cx) / radius, (y - cy) / radius);
        let around = dx.atan2(-dy).rem_euclid(2.0 * half);
        let a = around.min(2.0 * half - around);
        let d = (dx * dx + dy * dy).sqrt();
        (d * a.cos() * ny + d * a.sin() * (1.0 - nx)) / ny
    };
    const N: i32 = 4;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut sum = [0u32; 3];
            for k in 0..N * N {
                let x = px as f64 + ((k % N) as f64 + 0.5) / N as f64;
                let y = py as f64 + ((k / N) as f64 + 0.5) / N as f64;
                let c = match out_at(x, y) {
                    d if d <= 0.7 => fill,
                    d if d <= 1.0 => edge,
                    _ => bg,
                };
                for (s, sh) in sum.iter_mut().zip([16, 8, 0]) {
                    *s += (c >> sh) & 0xFF;
                }
            }
            let n = (N * N) as u32;
            out.push(sum[0] / n << 16 | sum[1] / n << 8 | sum[2] / n);
        }
    }
    out
}

/// A ReadMe or Manual button's picture, `size` pixels square (0x00RRGGBB, top row first):
/// a round button in `fill` with a white "i" or an open book and the other buttons' border,
/// `rim` thick, on `bg`. Drawn smoothly, as the refresh icon.
fn doc_icon(size: i32, doc: Doc, fill: u32, rim: i32, bg: u32) -> Vec<u32> {
    let s = size as f64;
    let c = s / 2.0;
    let outer = s / 2.0 - 0.5;
    // BORDER, as a pixel.
    const RIM: u32 = 0x40_78D0;
    const WHITE: u32 = 0xFF_FFFF;
    // The glyph, in units of the button's radius from its centre.
    let glyph = |u: f64, v: f64| -> bool {
        match doc {
            Doc::ReadMe => {
                let dot = u * u + (v + 0.40).powi(2) <= 0.14 * 0.14;
                let stem = u.abs() <= 0.12 && (-0.17..=0.46).contains(&v);
                let foot = u.abs() <= 0.26 && (0.36..=0.46).contains(&v);
                let cap = (-0.26..=0.12).contains(&u) && (-0.17..=-0.08).contains(&v);
                dot || stem || foot || cap
            }
            Doc::Manual => {
                // Two pages rising to the outer corners, the spine dipping in the middle;
                // a few lines of text on each page.
                let a = u.abs();
                if !(0.05..=0.62).contains(&a) {
                    return false;
                }
                let top = -0.30 - 0.14 * (a - 0.05) / 0.57;
                let bottom = top + 0.68;
                if !(top..=bottom).contains(&v) {
                    return false;
                }
                let line = (1..=3).any(|k| {
                    let y = top + 0.17 * k as f64;
                    (0.15..=0.52).contains(&a) && (v - y).abs() <= 0.035
                });
                !line
            }
        }
    };
    let colour_at = |x: f64, y: f64| -> Option<u32> {
        let (dx, dy) = (x - c, y - c);
        let d = (dx * dx + dy * dy).sqrt();
        if d > outer {
            None
        } else if d > outer - rim as f64 {
            Some(RIM)
        } else if glyph(dx / outer, dy / outer) {
            Some(WHITE)
        } else {
            Some(fill)
        }
    };
    const N: i32 = 4;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut sum = [0u32; 3];
            for sy in 0..N {
                for sx in 0..N {
                    let x = px as f64 + (sx as f64 + 0.5) / N as f64;
                    let y = py as f64 + (sy as f64 + 0.5) / N as f64;
                    let col = colour_at(x, y).unwrap_or(bg);
                    sum[0] += (col >> 16) & 0xFF;
                    sum[1] += (col >> 8) & 0xFF;
                    sum[2] += col & 0xFF;
                }
            }
            let n = (N * N) as u32;
            out.push((((sum[0] + n / 2) / n) << 16) | (((sum[1] + n / 2) / n) << 8) | ((sum[2] + n / 2) / n));
        }
    }
    out
}

/// The mark beside a floppy game in the list, `size` pixels square (0x00RRGGBB, top row
/// first): a stack of two floppy disks on `bg`, the front one down and to the left of
/// the one behind, each with its metal shutter at the top and a label below.
fn floppy_icon(size: i32, bg: u32) -> Vec<u32> {
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<(i32, u32), Vec<u32>>> = Default::default();
    }
    if let Some(v) = CACHE.with(|c| c.borrow().get(&(size, bg)).cloned()) {
        return v;
    }
    // One disk, in its own square (0..1 across and down): the colour at (u, v), if any.
    let disk = |u: f64, v: f64, front: bool| -> Option<u32> {
        // The body, its top right corner cut off at an angle.
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) || u - v > 0.86 {
            return None;
        }
        let (body, shutter, slot, label) = if front {
            (0x60_6A80, 0xD8_DEE8, 0x40_4858, 0xF4_F4F0)
        } else {
            (0x48_5064, 0xA8_B0C0, 0x30_3848, 0xC0_C4CC)
        };
        Some(if (0.60..=0.70).contains(&u) && (0.07..=0.27).contains(&v) {
            slot
        } else if (0.26..=0.76).contains(&u) && v <= 0.35 {
            shutter
        } else if (0.15..=0.85).contains(&u) && (0.50..=0.93).contains(&v) {
            label
        } else {
            body
        })
    };
    // The two disks: the one behind up and to the right, the front one with a thin edge
    // of the background around it so the two stay apart.
    let d = 0.74;
    let (bx, by, fx, fy) = (0.25, 0.02, 0.01, 0.24);
    let gap = 0.06;
    let colour = |x: f64, y: f64| -> u32 {
        let (fu, fv) = ((x - fx) / d, (y - fy) / d);
        if let Some(c) = disk(fu, fv, true) {
            return c;
        }
        let near = [(-gap, 0.0), (gap, 0.0), (0.0, -gap), (0.0, gap), (gap, -gap), (-gap, gap)].iter().any(|&(dx, dy)| disk(fu + dx, fv + dy, true).is_some());
        if near {
            return bg;
        }
        disk((x - bx) / d, (y - by) / d, false).unwrap_or(bg)
    };
    const N: i32 = 4;
    let s = size as f64;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for sy in 0..N {
                for sx in 0..N {
                    let c = colour((px as f64 + (sx as f64 + 0.5) / N as f64) / s, (py as f64 + (sy as f64 + 0.5) / N as f64) / s);
                    r += (c >> 16) & 0xFF;
                    g += (c >> 8) & 0xFF;
                    b += c & 0xFF;
                }
            }
            let n = (N * N) as u32;
            out.push((r / n) << 16 | (g / n) << 8 | b / n);
        }
    }
    CACHE.with(|c| c.borrow_mut().insert((size, bg), out.clone()));
    out
}

/// The bin that clears a folder, `size` pixels square (0x00RRGGBB, top row first): a
/// lid with a handle over a tapering body with three slots, in `fg` on `bg`.
fn bin_icon(size: i32, fg: u32, bg: u32) -> Vec<u32> {
    let inside = |u: f64, v: f64| -> bool {
        // In units of the icon (0..1 across and down).
        let handle = (0.38..=0.62).contains(&u) && (0.08..=0.20).contains(&v) && !((0.46..=0.54).contains(&u) && v > 0.13);
        let lid = (0.14..=0.86).contains(&u) && (0.18..=0.27).contains(&v);
        // The body narrows towards the bottom; its slots are left in the background.
        let half = 0.30 - (v - 0.32) * 0.08;
        let body = (0.32..=0.92).contains(&v) && (u - 0.5).abs() <= half;
        let slot = (0.42..=0.82).contains(&v) && [0.37, 0.5, 0.63].iter().any(|&c| (u - c).abs() <= 0.035);
        handle || lid || (body && !slot)
    };
    let mix = |f: f64| {
        let ch = |sh: u32| {
            let (a, b) = (((fg >> sh) & 0xFF) as f64, ((bg >> sh) & 0xFF) as f64);
            ((a * f + b * (1.0 - f)).round() as u32) << sh
        };
        ch(16) | ch(8) | ch(0)
    };
    const N: i32 = 4;
    let s = size as f64;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..N {
                for sx in 0..N {
                    hits += inside((px as f64 + (sx as f64 + 0.5) / N as f64) / s, (py as f64 + (sy as f64 + 0.5) / N as f64) / s) as i32;
                }
            }
            out.push(mix(hits as f64 / (N * N) as f64));
        }
    }
    out
}

/// The search box's magnifying glass, `size` pixels square (0x00RRGGBB, top row first):
/// a ring with a handle to the bottom right, in `fg` on `bg`.
fn search_icon(size: i32, fg: u32, bg: u32) -> Vec<u32> {
    let s = size as f64;
    let (cx, cy, r) = (s * 0.42, s * 0.42, s * 0.27);
    let w = (s * 0.055).max(0.9);
    let inside = |x: f64, y: f64| -> bool {
        let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        let ring = (d - r).abs() <= w;
        // The handle: along the diagonal from the ring to the corner.
        let (u, v) = ((x - cx + y - cy) / 2f64.sqrt(), (x - cx - (y - cy)) / 2f64.sqrt());
        let handle = (r..=s * 0.62).contains(&u) && v.abs() <= w * 1.2;
        ring || handle
    };
    let mix = |f: f64| {
        let ch = |sh: u32| {
            let (a, b) = (((fg >> sh) & 0xFF) as f64, ((bg >> sh) & 0xFF) as f64);
            ((a * f + b * (1.0 - f)).round() as u32) << sh
        };
        ch(16) | ch(8) | ch(0)
    };
    const N: i32 = 4;
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..N {
                for sx in 0..N {
                    hits += inside(px as f64 + (sx as f64 + 0.5) / N as f64, py as f64 + (sy as f64 + 0.5) / N as f64) as i32;
                }
            }
            out.push(mix(hits as f64 / (N * N) as f64));
        }
    }
    out
}

/// A small button picture drawn as shapes (bold and exactly centred, unlike a font's).
#[derive(Clone, Copy)]
enum Glyph {
    Left,
    Right,
    Plus,
    Minus,
}

/// Draws `g` in the middle of `r` in colour `c`.
unsafe fn draw_glyph(dc: HDC, r: &RECT, g: Glyph, c: u32) {
    let b = CreateSolidBrush(c);
    let size = (r.right - r.left).min(r.bottom - r.top);
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let t = (size / 7).max(3); // stroke thickness
    match g {
        Glyph::Plus | Glyph::Minus => {
            let half = size * 9 / 40;
            FillRect(dc, &RECT { left: cx - half, top: cy - t / 2, right: cx + half + 1, bottom: cy - t / 2 + t }, b);
            if matches!(g, Glyph::Plus) {
                FillRect(dc, &RECT { left: cx - t / 2, top: cy - half, right: cx - t / 2 + t, bottom: cy + half + 1 }, b);
            }
        }
        Glyph::Left | Glyph::Right => {
            // A chevron: two strokes meeting at the point, centred on its own width.
            // Each row a stroke `w` wide; the ink spans `depth + w`, centred on cx.
            let half = size * 9 / 40;
            let depth = half;
            let w = t * 3 / 2;
            let x0 = cx - (depth + w) / 2;
            for dy in -half..=half {
                let along = depth * (half - dy.abs()) / half.max(1);
                let l = match g {
                    Glyph::Left => x0 + depth - along,
                    _ => x0 + along,
                };
                FillRect(dc, &RECT { left: l, top: cy + dy, right: l + w, bottom: cy + dy + 1 }, b);
            }
        }
    }
    DeleteObject(b);
}

/// Fills `r` with colour `c` (a COLORREF).
unsafe fn fill_colour(dc: HDC, r: &RECT, c: u32) {
    let b = CreateSolidBrush(c);
    FillRect(dc, r, b);
    DeleteObject(b);
}

/// The colour of every button's and pop-up's border, and of the lines that go with them.
const BORDER: u32 = rgb(0x40, 0x78, 0xD0);

/// How thick those borders are.
fn border_width(row_h: i32) -> i32 {
    (row_h / 20).max(1)
}

/// A border just inside `r`, in `colour`.
unsafe fn draw_border(dc: HDC, r: &RECT, row_h: i32, colour: u32) {
    let t = border_width(row_h);
    let b = CreateSolidBrush(colour);
    for edge in [
        RECT { bottom: r.top + t, ..*r },
        RECT { top: r.bottom - t, ..*r },
        RECT { right: r.left + t, ..*r },
        RECT { left: r.right - t, ..*r },
    ] {
        FillRect(dc, &edge, b);
    }
    DeleteObject(b);
}

/// Fills `r` in two colours split corner to corner, bottom left to top right: `a` above
/// the line, `b` below it.
unsafe fn fill_split(dc: HDC, r: &RECT, a: u32, b: u32) {
    let (ba, bb) = (CreateSolidBrush(a), CreateSolidBrush(b));
    let (w, h) = (r.right - r.left, (r.bottom - r.top).max(1));
    for y in 0..h {
        let split = r.left + w * (h - y) / h;
        FillRect(dc, &RECT { left: r.left, top: r.top + y, right: split, bottom: r.top + y + 1 }, ba);
        FillRect(dc, &RECT { left: split, top: r.top + y, right: r.right, bottom: r.top + y + 1 }, bb);
    }
    DeleteObject(ba);
    DeleteObject(bb);
}

/// Puts a `size` square picture (0x00RRGGBB rows) at (`x`, `y`).
unsafe fn blit_pixels(dc: HDC, x: i32, y: i32, size: i32, pixels: &[u32]) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        bmiColors: [0],
    };
    StretchDIBits(dc, x, y, size, size, 0, 0, size, size, pixels.as_ptr().cast(), &bmi, DIB_RGB_COLORS, SRCCOPY);
}

/// The back button's picture: an arrow pointing left (a shaft and a two-stroke head).
unsafe fn draw_back_arrow(dc: HDC, r: &RECT, brush: HBRUSH) {
    let bsz = r.right - r.left;
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let half = bsz / 4;
    let t = (bsz / 12).max(2);
    // Shaft.
    FillRect(dc, &RECT { left: cx - half, top: cy - t / 2, right: cx + half, bottom: cy - t / 2 + t }, brush);
    // Head: two strokes from the tip, up-right and down-right.
    let head = bsz / 6;
    for i in 0..=head {
        for y in [cy - i, cy + i] {
            let x = cx - half + i;
            FillRect(dc, &RECT { left: x - t / 2, top: y - t / 2, right: x - t / 2 + t, bottom: y - t / 2 + t }, brush);
        }
    }
}

/// The time now, as a snapshot slot shows it: "Mon 30 Nov 19:54".
fn local_time_label() -> String {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) };
    time_label(&t)
}

fn time_label(t: &SYSTEMTIME) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{} {} {} {:02}:{:02}",
        DAYS[t.wDayOfWeek as usize % 7],
        t.wDay,
        MONTHS[(t.wMonth as usize).clamp(1, 12) - 1],
        t.wHour,
        t.wMinute
    )
}

/// A snapshot button's picture: a tray open at the top with a solid arrow through the
/// gap, pointing down into it (save) or up out of it (load). Drawn on a 32 x 32 grid
/// scaled to the button.
unsafe fn draw_snap_icon(dc: HDC, r: &RECT, save: bool, brush: HBRUSH) {
    let k = (r.right - r.left) as f64 / 32.0;
    let (ox, oy) = (r.left as f64, r.top as f64);
    let fill = |l: f64, t: f64, rr: f64, b: f64| {
        let px = |v: f64, o: f64| (o + v * k).round() as i32;
        FillRect(dc, &RECT { left: px(l, ox), top: px(t, oy), right: px(rr, ox), bottom: px(b, oy) }, brush);
    };
    // The tray: walls 3 wide, a gap of 8 in the middle of its top edge.
    let (top, bottom) = if save { (11.0, 27.0) } else { (10.0, 26.0) };
    fill(6.0, top, 9.0, bottom);
    fill(23.0, top, 26.0, bottom);
    fill(6.0, bottom - 3.0, 26.0, bottom);
    fill(6.0, top, 12.0, top + 3.0);
    fill(20.0, top, 26.0, top + 3.0);
    // The arrow: shaft 4 wide, head 10 wide with 45 degree sides.
    let (shaft, head) = if save { ((5.0, 16.0), (16.0, 22.0)) } else { ((8.0, 19.0), (2.0, 8.0)) };
    fill(14.0, shaft.0, 18.0, shaft.1);
    let (y0, y1) = ((oy + head.0 * k).round() as i32, (oy + head.1 * k).round() as i32);
    for py in y0..y1 {
        let yc = (py as f64 + 0.5 - oy) / k;
        let half = if save { head.1 - yc + 0.5 } else { yc - head.0 + 0.5 }.min(5.0);
        if half > 0.0 {
            let (l, rr) = ((ox + (16.0 - half) * k).round() as i32, (ox + (16.0 + half) * k).round() as i32);
            FillRect(dc, &RECT { left: l, top: py, right: rr, bottom: py + 1 }, brush);
        }
    }
}

/// The Controls button's picture: a joystick (a ball-topped stick on a base with a fire
/// button), drawn on a 32-unit grid scaled to the button.
unsafe fn draw_joystick_icon(dc: HDC, r: &RECT, brush: HBRUSH) {
    let w = (r.right - r.left) as f64;
    let k = w / 32.0;
    let (ox, oy) = (r.left as f64, r.top as f64);
    let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let q = RECT {
            left: (ox + x0 * k).round() as i32,
            top: (oy + y0 * k).round() as i32,
            right: (ox + x1 * k).round() as i32,
            bottom: (oy + y1 * k).round() as i32,
        };
        FillRect(dc, &q, brush);
    };
    // The ball on top, the stick, the base, and the fire button on the base's left.
    fill_circle(dc, (ox + 16.0 * k).round() as i32, (oy + 9.5 * k).round() as i32, (4.2 * k).round() as i32, brush);
    rect(14.6, 9.5, 17.4, 22.0);
    rect(6.0, 22.0, 26.0, 26.0);
    rect(7.0, 21.0, 25.0, 22.0);
    rect(8.5, 18.5, 12.5, 21.0);
}

/// A filled circle (GDI here has no ellipse call): a stack of one-pixel rows.
unsafe fn fill_circle(dc: HDC, cx: i32, cy: i32, r: i32, brush: HBRUSH) {
    let r = r.max(1);
    for dy in -r..=r {
        let half = (((r * r - dy * dy) as f64).sqrt() + 0.5) as i32;
        FillRect(dc, &RECT { left: cx - half, top: cy + dy, right: cx + half + 1, bottom: cy + dy + 1 }, brush);
    }
}

/// Where the speed row goes and how it looks: in the list's header, or in a game (smaller,
/// on a panel of its own).
#[derive(Clone, Copy)]
enum SpeedRow {
    /// Its left and top, and where it must end by.
    Header { left: i32, top: i32, right: i32 },
    /// Its panel's left and top.
    Game { left: i32, top: i32 },
}

/// How far what shows over a game stands from the window's sides and from its top: the speed
/// buttons, top left, and the other buttons, top right.
fn game_corner(row_h: i32) -> (i32, i32) {
    (row_h * 2 / 3, row_h / 2)
}

/// The speed row: one button for each speed, joined in a strip, the chosen one filled in and
/// the one under the mouse lit. Returns the buttons' places, slowest first.
unsafe fn draw_speed_row(dc: HDC, place: SpeedRow, row_h: i32, chosen: Speed, lit: Option<Speed>) -> [RECT; 3] {
    let face = wide("Segoe UI");
    let in_game = matches!(place, SpeedRow::Game { .. });
    let font_h = if in_game { row_h * 3 / 5 } else { row_h * 3 / 4 };
    let font = CreateFontW(font_h, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
    let old_font = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT);
    let width = |s: &str| {
        let v: Vec<u16> = s.encode_utf16().collect();
        let mut sz = SIZE::default();
        GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
        sz.cx
    };
    let text = |x: i32, mid: i32, s: &str| {
        let v: Vec<u16> = s.encode_utf16().collect();
        TextOutW(dc, x, mid - font_h / 2, v.as_ptr(), v.len() as i32);
    };
    let line = border_width(row_h);
    let strip = match place {
        SpeedRow::Header { left, top, right } => {
            SetTextColor(dc, rgb(0xC0, 0xC8, 0xE0));
            text(left, top + row_h / 2, "Speed");
            let l = left + width("Speed") + row_h * 2 / 5;
            // (Narrower in a window too narrow for them, short of the search box.)
            let w = (row_h * 9 + line).min(right - l);
            RECT { left: l, top, right: l + w, bottom: top + row_h }
        }
        SpeedRow::Game { left, top } => {
            // (As high as the buttons at the other side of the window.)
            RECT { left, top, right: left + row_h * 32 / 5 + line, bottom: top + row_h * 6 / 5 }
        }
    };
    fill_colour(dc, &strip, BORDER);
    let buttons = speed_buttons(strip, line);
    for (r, speed) in buttons.iter().zip(SPEEDS) {
        let (on, lit) = (speed == chosen, lit == Some(speed));
        let fill = CreateSolidBrush(if on {
            rgb(0x30, 0x60, 0xB0)
        } else if lit {
            rgb(0x28, 0x3C, 0x68)
        } else {
            rgb(0x19, 0x21, 0x3F)
        });
        FillRect(dc, &RECT { left: r.left + line, top: r.top + line, right: r.right, bottom: r.bottom - line }, fill);
        DeleteObject(fill);
        SetTextColor(dc, if on || lit { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0xC0, 0xC8, 0xE0) });
        let label = speed_text(speed);
        text((r.left + line + r.right - width(label)) / 2, (r.top + r.bottom) / 2, label);
    }
    SelectObject(dc, old_font);
    DeleteObject(font);
    buttons
}

/// The row under the header holds the speeds, two tick boxes (`boxes` wide together) and
/// the search box: the gap between them and the search box's width, for `room` in all.
/// Where that's short the gaps close up first, then the search box, then the speed
/// buttons (by themselves: see `draw_speed_row`).
fn options_row(room: i32, row_h: i32, boxes: i32) -> (i32, i32) {
    // The speeds with their label, all of them; and the search box's widest and narrowest.
    let speeds = row_h * 45 / 4;
    let (wide, narrow) = (row_h * 9, row_h * 5);
    let gap = ((room - speeds - boxes - wide) / 3).clamp(row_h * 3 / 5, row_h * 3 / 2);
    (gap, (room - speeds - boxes - 3 * gap).clamp(narrow, wide))
}

/// The speeds to choose from, slowest first.
const SPEEDS: [Speed; 3] = [Speed::Fixed7, Speed::Fixed, Speed::Max];

/// `strip` shared out between the speeds' buttons, with no gaps: each has its left edge line
/// (`line` wide), and the strip's right edge line is left over.
fn speed_buttons(strip: RECT, line: i32) -> [RECT; 3] {
    let w = (strip.right - line - strip.left).max(0);
    let n = SPEEDS.len() as i32;
    std::array::from_fn(|i| {
        let i = i as i32;
        RECT { left: strip.left + w * i / n, right: strip.left + w * (i + 1) / n, ..strip }
    })
}

/// The speed whose button is at `x`, `y`.
fn speed_at(buttons: &[RECT; 3], x: i32, y: i32) -> Option<Speed> {
    buttons.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|i| SPEEDS[i])
}

/// A speed's name on its button.
fn speed_text(speed: Speed) -> &'static str {
    match speed {
        Speed::Fixed7 => "7 MHz",
        Speed::Fixed => "14 MHz",
        Speed::Max => "Max",
    }
}

/// A snapshot slot's picture, as large as fits `r` at its own shape, on `empty` (all of
/// `r` for an empty slot).
unsafe fn draw_thumb(dc: HDC, slot: Option<&SlotInfo>, r: RECT, empty: HBRUSH) {
    FillRect(dc, &r, empty);
    let Some(info) = slot.filter(|i| i.thumb_w > 0 && i.thumb_h > 0) else { return };
    let (tw, th) = (r.right - r.left, r.bottom - r.top);
    let (dw, dh) = if info.thumb_w * th as u32 > info.thumb_h * tw as u32 {
        (tw, (info.thumb_h * tw as u32 / info.thumb_w) as i32)
    } else {
        ((info.thumb_w * th as u32 / info.thumb_h) as i32, th)
    };
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: info.thumb_w as i32,
            biHeight: -(info.thumb_h as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        bmiColors: [0],
    };
    SetStretchBltMode(dc, HALFTONE);
    StretchDIBits(
        dc,
        r.left + (tw - dw) / 2,
        r.top + (th - dh) / 2,
        dw,
        dh,
        0,
        0,
        info.thumb_w as i32,
        info.thumb_h as i32,
        info.thumb.as_ptr().cast(),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

/// The window button's picture: in full screen, two overlapping frames (go to a window);
/// in a window, one large frame (go full screen). Outlines, as on Windows' own buttons.
unsafe fn draw_window_icon(dc: HDC, r: &RECT, windowed: bool, brush: HBRUSH) {
    let bsz = r.right - r.left;
    let (wx, wy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let t = (bsz / 14).max(1);
    let outline = |l: i32, tp: i32, rr: i32, b: i32| {
        FillRect(dc, &RECT { left: l, top: tp, right: rr, bottom: tp + t }, brush);
        FillRect(dc, &RECT { left: l, top: b - t, right: rr, bottom: b }, brush);
        FillRect(dc, &RECT { left: l, top: tp, right: l + t, bottom: b }, brush);
        FillRect(dc, &RECT { left: rr - t, top: tp, right: rr, bottom: b }, brush);
    };
    let half = bsz / 5;
    if windowed {
        outline(wx - half, wy - half, wx + half, wy + half);
    } else {
        let s = half * 3 / 2;
        let off = half / 2;
        // Back frame: only its top and right edges show past the front one.
        let (l, tp) = (wx - s / 2 + off, wy - s / 2 - off);
        FillRect(dc, &RECT { left: l, top: tp, right: l + s, bottom: tp + t }, brush);
        FillRect(dc, &RECT { left: l + s - t, top: tp, right: l + s, bottom: tp + s }, brush);
        outline(wx - s / 2 - off / 2, wy - s / 2 + off / 2, wx + s / 2 - off / 2, wy + s / 2 + off / 2);
    }
}

/// The window `r` (being resized by `edge`) kept to the screen's shape, `aspect`, with an
/// inside at least `min` (in both directions, so the shape's own height or width may
/// make it bigger); `frame` is the size the title bar and borders add. The side opposite
/// the edge dragged stays where it is.
fn keep_aspect(r: RECT, edge: usize, frame: (i32, i32), aspect: (i32, i32), min: (i32, i32)) -> RECT {
    let (aw, ah) = (aspect.0.max(1) as i64, aspect.1.max(1) as i64);
    // The least width for both minimums at this shape, and the height it gives.
    let min_w = (min.0.max(1) as i64).max((min.1 as i64 * aw + ah - 1) / ah);
    let fit_h = |w: i64| (w * ah / aw) as i32;
    let fit_w = |h: i64| (h * aw / ah) as i32;
    let mut cw = (r.right - r.left - frame.0).max(min_w as i32);
    let mut ch = (r.bottom - r.top - frame.1).max(fit_h(min_w));
    match edge {
        // Height chosen: the width follows.
        WMSZ_TOP | WMSZ_BOTTOM => cw = fit_w(ch as i64).max(min_w as i32),
        _ => {}
    }
    ch = fit_h(cw as i64);
    let mut out = r;
    // Width and height placed from the side that stays.
    match edge {
        WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT => out.left = r.right - frame.0 - cw,
        _ => out.right = r.left + frame.0 + cw,
    }
    match edge {
        WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT => out.top = r.bottom - frame.1 - ch,
        _ => out.bottom = r.top + frame.1 + ch,
    }
    out
}

/// The smallest inside for a window, so the list stays readable: 1280 x 720 at 100%
/// scaling (larger with Windows' display scaling: 1920 x 1080 at 150%), but never more
/// than three quarters of the monitor's desktop (as a new window opens), so a window can
/// always be made smaller than the screen; `frame` is what the borders add.
fn min_client(dpi: u32, work: (i32, i32), frame: (i32, i32)) -> (i32, i32) {
    let dpi = if dpi == 0 { 96 } else { dpi } as i64;
    let (w, h) = ((1280 * dpi / 96) as i32, (720 * dpi / 96) as i32);
    // Kept to 16:9 when the desktop is the limit.
    let room_w = (work.0 * 3 / 4 - frame.0).max(1);
    let room_h = (work.1 * 3 / 4 - frame.1).max(1);
    let scale = (room_w as f64 / w as f64).min(room_h as f64 / h as f64).min(1.0);
    ((w as f64 * scale) as i32, (h as f64 * scale) as i32)
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right - r.left, r.bottom - r.top)
}

fn message_box(hwnd: HWND, text: &str, kind: u32) -> i32 {
    unsafe { MessageBoxW(hwnd, wide(text).as_ptr(), wide(TITLE).as_ptr(), kind) }
}

/// Where the folder dialog opens: a folder (expanded, selected and scrolled to the top
/// of the tree), or failing that This PC with its drives showing.
struct BrowseStart {
    path: Option<Vec<u16>>,
    this_pc: *mut std::ffi::c_void,
}

unsafe extern "system" fn browse_callback(hwnd: HWND, msg: u32, _lp: LPARAM, data: LPARAM) -> i32 {
    if msg == BFFM_INITIALIZED && data != 0 {
        let start = &*(data as *const BrowseStart);
        let (by_path, item) = match &start.path {
            Some(p) => (1, p.as_ptr() as LPARAM),
            None => (0, start.this_pc as LPARAM),
        };
        if item != 0 {
            SendMessageW(hwnd, BFFM_SETEXPANDED, by_path, item);
            SendMessageW(hwnd, BFFM_SETSELECTIONW, by_path, item);
            // The tree fills in and scrolls on its own after this, so bring the selection
            // to the top a moment later (and again, in case it was still filling in).
            BROWSE_TICKS.with(|t| t.set(0));
            SetTimer(hwnd, BROWSE_TIMER, 120, Some(browse_tick));
        }
    }
    0
}

const BROWSE_TIMER: usize = 0xB007;
/// How many times the selection is brought to the top: about half a second's worth.
const BROWSE_TRIES: u32 = 5;
thread_local! {
    static BROWSE_TICKS: Cell<u32> = const { Cell::new(0) };
}

unsafe extern "system" fn browse_tick(hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    let control = FindWindowExW(hwnd, null_mut(), wide("SHBrowseForFolder ShellNameSpace Control").as_ptr(), null());
    let tree = if control.is_null() { null_mut() } else { FindWindowExW(control, null_mut(), wide("SysTreeView32").as_ptr(), null()) };
    if !tree.is_null() {
        let caret = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_CARET, 0);
        if caret != 0 {
            SendMessageW(tree, TVM_SELECTITEM, TVGN_FIRSTVISIBLE, caret);
        }
    }
    let ticks = BROWSE_TICKS.with(|t| {
        t.set(t.get() + 1);
        t.get()
    });
    if ticks >= BROWSE_TRIES {
        KillTimer(hwnd, id);
    }
}

/// Ask for a folder, starting at `start` if given (else This PC); None if cancelled.
/// The folder buttons in the Paths menu.
const FOLDER_LABELS: [&str; 4] = ["ROM\u{2026}", "WHDLoad\u{2026}", "WHDLoad games\u{2026}", "Floppy games\u{2026}"];

/// Spacing of the folder buttons in the Paths menu, in eighths of a row.
const FOLDER_STEP: i32 = 9;

/// The space either side of the list, its header and its footer, in a window `w` wide: a
/// twelfth of it, or less where the rows at the top need the room (a screen less wide for
/// its height than 16:9), though never so little that it looks cramped.
fn side_margin(w: i32, row_h: i32) -> i32 {
    let most = w / 12;
    let needed = row_h * 73 / 2;
    ((w - needed) / 2).clamp((row_h * 3 / 2).min(most), most)
}

/// The header's volume slider, for `room` between the Refresh button and the percentage:
/// how long it is, and whether its label (`label` wide with the gap after it) is shown. Where
/// the room is short the slider shortens, then the label goes, then (None) all of it.
fn volume_fit(room: i32, row_h: i32, label: i32) -> Option<(i32, bool)> {
    let labelled = room >= label + row_h * 3;
    let track = (row_h * 5).min(if labelled { room - label } else { room });
    (track >= row_h).then_some((track, labelled))
}

/// The header, a bar across the window with the title and its buttons: its height, and
/// where they start, in the middle of it.
fn header_bar(row_h: i32) -> (i32, i32) {
    let height = row_h * 2;
    (height, (height - row_h * 6 / 5) / 2)
}

/// Where the tick box and search row sits, under the header, in eighths of a row.
const HEADER_ROW: i32 = 21;

/// The games to list: the games folder's and the floppies folder's (which may itself be
/// one game's folder of disks).
fn list_games(games: Option<&Path>, floppies: Option<&Path>) -> Vec<machine::whdload::Game> {
    let mut all = games.map(machine::whdload::scan).unwrap_or_default();
    if let Some(f) = floppies.filter(|f| games != Some(*f)) {
        match machine::whdload::game_in_dir(f).filter(|g| !g.floppies.is_empty()) {
            Some(g) => all.push(g),
            None => all.extend(machine::whdload::scan(f)),
        }
        machine::whdload::disambiguate(&mut all);
    }
    all
}

fn pick_folder(hwnd: HWND, title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let mut name = vec![0u16; 260];
    let title = wide(title);
    let mut begin = BrowseStart { path: start.filter(|p| p.is_dir()).map(|p| wide(&p.display().to_string())), this_pc: null_mut() };
    if begin.path.is_none() {
        unsafe { SHGetSpecialFolderLocation(hwnd, CSIDL_DRIVES, &mut begin.this_pc) };
    }
    let callback: BFFCALLBACK = browse_callback;
    let bi = BROWSEINFOW {
        hwndOwner: hwnd,
        pidlRoot: null(),
        pszDisplayName: name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: callback as *const std::ffi::c_void,
        lParam: &begin as *const BrowseStart as LPARAM,
        iImage: 0,
    };
    let chosen = pick(&bi);
    if !begin.this_pc.is_null() {
        unsafe { CoTaskMemFree(begin.this_pc) };
    }
    chosen
}

fn pick(bi: &BROWSEINFOW) -> Option<PathBuf> {
    unsafe {
        let pidl = SHBrowseForFolderW(bi);
        if pidl.is_null() {
            return None;
        }
        let mut path = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr()) != 0;
        CoTaskMemFree(pidl);
        if !ok {
            return None;
        }
        let len = path.iter().position(|&c| c == 0).unwrap_or(path.len());
        Some(PathBuf::from(String::from_utf16_lossy(&path[..len])))
    }
}

/// Load the configuration and whatever it points at. Nothing is asked here: missing
/// folders are chosen from the Paths menu at the top of the list.
fn setup(exe_dir: &Path) -> (Option<config::Roms>, Config) {
    let mut cfg = Config::load(exe_dir);
    if config::discover(&mut cfg, exe_dir) {
        cfg.save(exe_dir).ok();
    }
    let roms = cfg.roms.as_deref().and_then(|d| config::find_roms(d).ok());
    (roms, cfg)
}


impl App {
    /// List geometry: (row height, y of the first list line, visible lines).
    /// The about (?), window and close (×) buttons at the top right: [help, window, close]
    /// (the Controls button between help and window). In line with the list's edge; in a
    /// game, in the corner of the window.
    fn top_buttons(&self) -> [RECT; 3] {
        let (w, _) = client_size(self.hwnd);
        let row_h = self.layout().0;
        let bsz = row_h * 6 / 5;
        let (margin, by0) = if self.session.is_some() { game_corner(row_h) } else { (side_margin(w, row_h), header_bar(row_h).1) };
        let gap = row_h / 3;
        let close = RECT { left: w - margin - bsz, top: by0, right: w - margin, bottom: by0 + bsz };
        let window = RECT { left: close.left - bsz - gap, top: by0, right: close.left - gap, bottom: by0 + bsz };
        // The Controls button and its arrow (see `controls_button`) sit between window and help.
        let right = window.left - 2 * gap - bsz - row_h * 2 / 3;
        let help = RECT { left: right - bsz, top: by0, right, bottom: by0 + bsz };
        [help, window, close]
    }

    /// The Controls button (a joystick): left of the window button, in the list and in a
    /// game with the mouse let go, with an arrow for the profiles joined to its right.
    fn controls_button(&self) -> RECT {
        let arrow = self.profiles_button();
        RECT { left: arrow.left - (arrow.bottom - arrow.top), right: arrow.left, ..arrow }
    }

    /// The arrow beside the Controls button: a quick list of the profiles.
    fn profiles_button(&self) -> RECT {
        let [_, window, _] = self.top_buttons();
        let row_h = self.layout().0;
        let right = window.left - row_h / 3;
        RECT { left: right - row_h * 2 / 3, right, ..window }
    }

    /// In a game with the mouse let go: restart (top row, between back and window), and
    /// the snapshot buttons, save and load, in a column below the close button.
    fn snap_buttons(&self) -> [RECT; 3] {
        let [help, _, close] = self.top_buttons();
        let (bsz, gap) = (close.bottom - close.top, self.layout().0 / 3);
        let save = RECT { top: close.bottom + gap, bottom: close.bottom + gap + bsz, ..close };
        let load = RECT { top: save.bottom + gap, bottom: save.bottom + gap + bsz, ..close };
        // Restart sits in the top row where the list has its ? button; back moves left.
        [help, save, load]
    }

    /// In a game with the mouse let go, the top row: back, restart, window, close.
    fn game_top_buttons(&self) -> [RECT; 3] {
        let [help, window, close] = self.top_buttons();
        let gap = self.layout().0 / 3;
        let back = RECT { left: help.left - (help.right - help.left) - gap, right: help.left - gap, ..help };
        [back, window, close]
    }

    /// 1 if slot `i`'s cross is under the mouse, 2 if its "Delete?" button is, else 0.
    fn slot_delete_hover(&self, place: SlotPlace, i: usize) -> u8 {
        match self.hover {
            Hover::SlotCross(p, j) if (p, j) == (place, i) => 1,
            Hover::SlotDelete(p, j) if (p, j) == (place, i) => 2,
            _ => 0,
        }
    }

    /// A slot's cross or "Delete?" button under (x, y), in the list or the snapshot menu.
    fn slot_delete_at(&self, place: SlotPlace, x: i32, y: i32) -> Option<Hover> {
        let row_h = self.layout().0;
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let thumb = |i: usize| match place {
            SlotPlace::List => self.launch_slot_boxes().map(|b| b[i]),
            SlotPlace::Menu => Some(self.menu_thumb(i)),
            SlotPlace::Continue => None,
        };
        if let Some((p, i)) = self.delete_confirm.filter(|d| d.0 == place) {
            if thumb(i).is_some_and(|t| inside(slot_confirm(t, row_h))) {
                return Some(Hover::SlotDelete(p, i));
            }
        }
        let saved = |i: usize| match place {
            SlotPlace::List => !self.launch_slot_rects.is_empty() && self.launch_slots.as_ref().is_some_and(|(_, s)| s.get(i).is_some_and(Option::is_some)),
            SlotPlace::Menu => self.snap_menu.as_ref().is_some_and(|m| m.slots[i].is_some()),
            SlotPlace::Continue => false,
        };
        (0..SLOTS).find(|&i| saved(i) && thumb(i).is_some_and(|t| inside(slot_cross(t, row_h)))).map(|i| Hover::SlotCross(place, i))
    }

    /// The picture of slot `i` in the snapshot menu.
    fn menu_thumb(&self, i: usize) -> RECT {
        let pad = self.layout().0 / 3;
        let (_, rows, tw, th) = self.snap_menu_layout();
        let (bx, by) = (rows[i].left + pad / 2, rows[i].top + pad / 4);
        RECT { left: bx, top: by, right: bx + tw, bottom: by + th }
    }

    /// Delete `game`'s snapshot in slot `i` (and its snapshot folder with the last one).
    /// Deletes a snapshot slot; only a failure has anything to say (the slot emptying
    /// shows it went).
    fn delete_snapshot(&mut self, game: &machine::whdload::Game, i: usize) -> Option<String> {
        let dir = snapshots::game_dir(&self.exe_dir, game);
        let msg = snapshots::delete_slot(&dir, i).err().map(|e| format!("Could not delete slot {}: {e}", i + 1));
        self.launch_slots = None;
        if let Some(m) = self.snap_menu.as_mut() {
            m.slots[i] = snapshots::read_info(&snapshots::slot_path(&dir, i));
        }
        self.redraw = true;
        msg
    }

    /// Forget where the selected game was left (as `delete_snapshot`).
    fn delete_place(&mut self) {
        let Some(game) = self.launcher.current() else { return };
        let dir = snapshots::game_dir(&self.exe_dir, game);
        let failed = snapshots::delete_place(&dir).err();
        self.launcher.status = failed.map(|e| format!("Could not delete where you were: {e}")).unwrap_or_default();
        self.launch_slots = None;
    }

    /// The snapshot menu, left of the snapshot buttons: (panel, slot rows, thumbnail box
    /// width and height). Each row: the slot's picture, then its number and date.
    fn snap_menu_layout(&self) -> (RECT, [RECT; SLOTS], i32, i32) {
        let row_h = self.layout().0;
        let [_, save, _] = self.snap_buttons();
        let pad = row_h / 3;
        let (tw, th) = (row_h * 4, row_h * 3);
        let width = pad + tw + pad + row_h * 7 + pad;
        let right = save.left - row_h / 3;
        let title_h = row_h;
        let row = th + pad;
        let top = save.top;
        let panel = RECT { left: right - width, top, right, bottom: top + pad + title_h + SLOTS as i32 * row + pad / 2 };
        let rows = std::array::from_fn(|i| {
            let t = top + pad + title_h + i as i32 * row;
            RECT { left: panel.left + pad / 2, top: t - pad / 4, right: panel.right - pad / 2, bottom: t + th + pad / 4 }
        });
        (panel, rows, tw, th)
    }

    /// The floppy disks button, below the snapshot buttons: only for a game on more than
    /// one floppy.
    fn disk_button(&self) -> Option<RECT> {
        let s = self.session.as_ref()?;
        if s.disk_names().len() < 2 {
            return None;
        }
        let [_, _, load] = self.snap_buttons();
        let gap = self.layout().0 / 3;
        let bsz = load.bottom - load.top;
        Some(RECT { top: load.bottom + gap, bottom: load.bottom + gap + bsz, ..load })
    }

    /// The disk list, left of the disk button: (panel, a row per disk).
    fn disk_menu_layout(&self) -> (RECT, Vec<RECT>) {
        let row_h = self.layout().0;
        let h = client_size(self.hwnd).1;
        let n = self.session.as_ref().map_or(0, |s| s.disk_names().len());
        let Some(button) = self.disk_button() else { return (RECT::default(), Vec::new()) };
        let pad = row_h / 3;
        let row = row_h * 5 / 4;
        let width = row_h * 13;
        let height = pad + row_h + n as i32 * row + pad;
        let right = button.left - row_h / 3;
        // Level with the button, moved up if it would run off the bottom.
        let top = button.top.min(h - height - row_h / 3).max(row_h / 3);
        let panel = RECT { left: right - width, top, right, bottom: top + height };
        let rows = (0..n)
            .map(|i| {
                let t = top + pad + row_h + i as i32 * row;
                RECT { left: panel.left + pad / 2, top: t, right: panel.right - pad / 2, bottom: t + row }
            })
            .collect();
        (panel, rows)
    }

    /// Open the disk list. From F11 while playing, the mouse is let go so it can be
    /// clicked too, and taken again when the list closes.
    fn open_disk_menu(&mut self) {
        let Some(s) = self.session.as_ref() else { return };
        let recapture = !self.mouse_released;
        self.disk_menu = Some(DiskMenu { sel: s.disk_in().unwrap_or(0), recapture });
        self.snap_menu = None;
        self.controls_menu = None;
        self.delete_confirm = None;
        if recapture {
            self.mouse_released = true;
            self.set_mouse_state(false, false);
            self.set_capture(false);
        }
        self.hover = Hover::None;
        self.clear_borders = true;
        self.redraw = true;
    }

    /// Close the disk list (taking the mouse again if F11 let it go).
    fn close_disk_menu(&mut self) {
        let Some(m) = self.disk_menu.take() else { return };
        if m.recapture && self.session.is_some() {
            self.mouse_released = false;
            self.set_capture(self.active);
        }
        self.hover = Hover::None;
        self.clear_borders = true;
        self.redraw = true;
    }

    /// Put disk `i` in and close the list.
    fn pick_disk(&mut self, i: usize) {
        if let Some(s) = self.session.as_mut() {
            s.insert_disk(i);
        }
        self.close_disk_menu();
    }

    /// During a game with the mouse let go, back, window and close buttons show at the top
    /// right (back where the list has its ? button).
    fn game_buttons_shown(&self) -> bool {
        self.session.is_some() && self.mouse_released
    }

    /// In a game, top left: the speed buttons (the same setting as the list's).
    unsafe fn draw_game_speed(&mut self, dc: HDC) {
        let row_h = self.layout().0;
        let chosen = self.cfg.speed;
        let lit = match self.hover {
            Hover::Speed(s) if self.mouse_released => Some(s),
            _ => None,
        };
        let place = SpeedRow::Game { left: game_corner(row_h).0, top: game_corner(row_h).1 };
        self.game_speed_buttons = draw_speed_row(dc, place, row_h, chosen, lit);
        // Pause and Fast-forward to their right, as big and as far apart as the buttons at
        // the other side of the window. The one in use shows Play, which it goes back to.
        let (_, top) = game_corner(row_h);
        let size = row_h * 6 / 5;
        let mut left = self.game_speed_buttons[2].right + border_width(row_h);
        for (i, mode) in [Play::Paused, Play::Fast].into_iter().enumerate() {
            left += row_h / 3;
            let on = self.play == mode;
            let bg = if on || self.hover == Hover::Play(i) { 0x30_60B0 } else { 0x28_3C68 };
            let picture = if on { Play::Normal } else { mode };
            blit_pixels(dc, left, top, size, &play_icon(size, picture, 0xFF_FFFF, bg));
            self.play_buttons[i] = RECT { left, top, right: left + size, bottom: top + size };
            draw_border(dc, &self.play_buttons[i], row_h, BORDER);
            left += size;
        }
    }

    fn layout(&self) -> (i32, i32, usize) {
        let (_, h) = client_size(self.hwnd);
        let row_h = (h / 26).max(16);
        // Below the folder buttons and the search row.
        let top = row_h * HEADER_ROW / 8 + row_h * 3 / 2;
        // Below the list: status line, selected game's full title (two rows high), its
        // speed.
        (row_h, top, ((h - top - row_h * 5) / row_h).max(1) as usize)
    }

    fn rows(&self) -> usize {
        self.layout().2
    }

    /// Scroll bar track: (left, right, top, length). The click area is wider than drawn.
    fn scroll_track(&self) -> (i32, i32, i32, i32) {
        let (w, _) = client_size(self.hwnd);
        let (row_h, top, rows) = self.layout();
        let margin = side_margin(w, row_h);
        let left = w - margin + row_h / 2;
        (left, left + (row_h / 3).max(6), top, rows as i32 * row_h)
    }

    /// The game columns: (left, right, column width). Four columns fit fully and part
    /// of a fifth shows, so a shelf that scrolls sideways is plainly one that does.
    fn grid(&self) -> (i32, i32, i32) {
        let (w, _) = client_size(self.hwnd);
        let (row_h, _, _) = self.layout();
        let margin = side_margin(w, row_h);
        let left = margin + row_h / 2;
        let right = w - margin;
        (left, right, ((right - left) * 4 / 17).max(1))
    }

    /// Track of shelf scroll bars on a list line at `y`: (left, top, length, height).
    fn hbar_track(&self, y: i32) -> (i32, i32, i32, i32) {
        let (row_h, _, _) = self.layout();
        let (left, right, _) = self.grid();
        let h = (row_h / 3).max(6);
        (left, y + (row_h - h) / 2, right - left, h)
    }

    /// Screen line of the letter heading under the mouse, if it's over one (none while
    /// the Controls or Paths menu is open: the list behind it doesn't respond).
    fn heading_under_mouse(&self) -> Option<usize> {
        if self.session.is_some() || self.controls_menu.is_some() || self.doc_panel.is_some() || self.paths_open || self.pick.is_some() {
            return None;
        }
        let line = self.line_at(self.mouse_pos.1)?;
        (self.over_heading_x(self.mouse_pos.0) && matches!(self.launcher.hit(line, usize::MAX), Hit::Shelf(_))).then_some(line)
    }

    /// Within a letter heading's width: from its letter to the end of its rule (as far as
    /// its lit bar goes), not the margins either side.
    fn over_heading_x(&self, x: i32) -> bool {
        let (w, _) = client_size(self.hwnd);
        let (row_h, _, _) = self.layout();
        let margin = side_margin(w, row_h);
        x >= margin - row_h / 4 && x < w - margin
    }

    /// Over the volume slider (its track, with a little to spare at each end)?
    fn over_volume(&self, x: i32, y: i32) -> bool {
        let v = self.volume_track;
        let grip = self.layout().0 / 3;
        v.right > v.left && x >= v.left - grip && x < v.right + grip && y >= v.top && y < v.bottom
    }

    /// The list moved under a still mouse: light what's under it now.
    fn rehover_list(&mut self) {
        if !self.paths_open && matches!(self.hover, Hover::None | Hover::Game(_) | Hover::Star(_) | Hover::HScroll(_)) {
            self.hover = self.list_hover(self.mouse_pos.0, self.mouse_pos.1);
        }
    }

    /// What in the list is under the mouse: the scroll bar, a letter's sideways scroll
    /// bar, or a game (letter headings light up on their own: `heading_under_mouse`).
    fn list_hover(&self, x: i32, y: i32) -> Hover {
        let (row_h, _, rows) = self.layout();
        let (sl, sr, st, slen) = self.scroll_track();
        if x >= sl - row_h / 2 && x < sr + row_h / 2 && y >= st && y < st + slen && self.launcher.thumb(rows, slen).is_some() {
            return Hover::Scroll;
        }
        let Some(line) = self.line_at(y) else { return Hover::None };
        let (gl, gr, cw) = self.grid();
        if x < gl || x >= gr {
            return Hover::None;
        }
        match self.launcher.hit(line, ((x - gl) / cw) as usize) {
            Hit::Game(i) if self.over_star(x) => Hover::Star(i),
            Hit::Game(i) => Hover::Game(i),
            Hit::HBar(s) => Hover::HScroll(s),
            _ => Hover::None,
        }
    }

    /// Where a game's star goes in the column starting at `x0`: from, to (at the right end
    /// of its row; the column cut off at the list's edge has no room for them).
    fn star_place(&self, x0: i32) -> Option<(i32, i32)> {
        let row_h = self.layout().0;
        let (_, gr, cw) = self.grid();
        let right = x0 + cw - row_h / 4;
        (right <= gr).then_some((right - row_h * 6 / 5, right))
    }

    /// Is `x` where the stars are, in the column it's in?
    fn over_star(&self, x: i32) -> bool {
        let (gl, _, cw) = self.grid();
        x >= gl && self.star_place(gl + (x - gl) / cw * cw).is_some_and(|(l, r)| x >= l && x < r)
    }

    /// The list line under `y`, if any.
    fn line_at(&self, y: i32) -> Option<usize> {
        let (row_h, top, rows) = self.layout();
        (y >= top && y < top + rows as i32 * row_h).then(|| ((y - top) / row_h) as usize)
    }

    /// The letter menu, below the heading on list line `line` clicked at `x`: pick a shelf to
    /// jump to.
    fn shelf_menu(&mut self, x: i32, line: usize, current: char) {
        let window = client_size(self.hwnd);
        let (row_h, top, _) = self.layout();
        let x = (x - row_h).max(side_margin(window.0, row_h));
        let y = top + (line as i32 + 1) * row_h;
        self.open_pick(Pick::letters(&self.launcher.shelves(), current, x, y, row_h, window));
    }

    /// Open one of Bootblock's drop-down lists: it takes the mouse and the keys until
    /// something is picked or it's closed. A game goes on behind it.
    fn open_pick(&mut self, pick: Pick) {
        if self.controls_menu.is_some() {
            // Open as well: a name being typed is kept, and no key is waited for.
            self.finish_rename(true);
            if let Some(m) = self.controls_menu.as_mut() {
                m.waiting = None;
            }
        }
        self.pick = Some(pick);
        self.hover = Hover::None;
        self.hover_heading = None;
        self.redraw = true;
    }

    fn close_pick(&mut self) {
        self.pick = None;
        self.redraw = true;
    }

    /// Item `i` of the open list picked.
    fn picked(&mut self, i: usize) {
        let Some(p) = self.pick.take() else { return };
        self.redraw = true;
        match p.kind {
            pick::Kind::Shelf => {
                let label = &p.items[i].label;
                let letter = if label.len() > 1 { FAVOURITES } else { label.chars().next().unwrap_or('#') };
                let rows = self.rows();
                self.launcher.open_shelf(letter, rows);
            }
            pick::Kind::Profile => {
                if i != self.cfg.profile {
                    self.cfg.switch_profile(i);
                    self.controls_changed();
                }
            }
            pick::Kind::Player => {
                if let Some(m) = self.controls_menu.as_mut() {
                    m.player = i;
                }
            }
        }
    }

    /// A key with a drop-down list open. True if the list took it.
    fn pick_key(&mut self, scancode: u16, repeat: bool) -> bool {
        let dir = match scancode {
            0xE048 => Some(pick::Dir::Up),
            0xE050 => Some(pick::Dir::Down),
            0xE04B => Some(pick::Dir::Left),
            0xE04D => Some(pick::Dir::Right),
            _ => None,
        };
        match scancode {
            _ if dir.is_some() => {
                if let (Some(p), Some(d)) = (self.pick.as_mut(), dir) {
                    p.go(d);
                }
                self.redraw = true;
            }
            0x1C | 0xE01C if !repeat => {
                if let Some(i) = self.pick.as_ref().and_then(|p| p.sel) {
                    self.picked(i);
                }
            }
            0x01 if !repeat => self.close_pick(),
            // Back to the list from a game, as always.
            crate::keymap::SC_F12 if self.session.is_some() && self.controls_menu.is_none() => return false,
            _ => {}
        }
        true
    }

    /// Show Bootblock full screen on the monitor it's on, or in a window with a frame
    /// that can be moved and resized (keeping the screen's shape). The choice and the
    /// window's place are remembered.
    fn set_windowed(&mut self, on: bool) {
        if !on && self.cfg.windowed {
            self.remember_window();
        }
        self.cfg.windowed = on;
        self.apply_window_mode();
        self.cfg.save(&self.exe_dir).ok();
        self.redraw = true;
        self.clear_borders = true;
    }

    /// Note where the window is, if it's a window.
    fn remember_window(&mut self) {
        if self.cfg.windowed {
            let mut r = RECT::default();
            unsafe { GetWindowRect(self.hwnd, &mut r) };
            if r.right > r.left && r.bottom > r.top {
                self.cfg.window = Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
            }
        }
    }

    fn apply_window_mode(&mut self) {
        unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
            let m = mi.rcMonitor;
            let (mw, mh) = (m.right - m.left, m.bottom - m.top);
            if !self.cfg.windowed {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE) as isize);
                SetWindowPos(self.hwnd, null_mut(), m.left, m.top, mw, mh, SWP_NOZORDER | SWP_FRAMECHANGED);
                return;
            }
            ASPECT.with(|a| a.set((mw, mh)));
            let mut frame = RECT::default();
            AdjustWindowRectEx(&mut frame, WS_WINDOWED, 0, 0);
            let (fw, fh) = (frame.right - frame.left, frame.bottom - frame.top);
            let work = mi.rcWork;
            let min = min_client(GetDpiForWindow(self.hwnd), (work.right - work.left, work.bottom - work.top), (fw, fh));
            MIN_CLIENT.with(|c| c.set(min));
            let place = match self.cfg.window {
                // Where it was, if that's still on this monitor's desktop.
                Some([x, y, w, h]) if x < work.right && y < work.bottom && x + w > work.left && y + h > work.top => {
                    let r = keep_aspect(RECT { left: x, top: y, right: x + w, bottom: y + h }, WMSZ_RIGHT, (fw, fh), (mw, mh), min);
                    [r.left, r.top, r.right - r.left, r.bottom - r.top]
                }
                // Otherwise three quarters of the desktop's height, centred.
                _ => {
                    let ch = ((work.bottom - work.top) * 3 / 4 - fh).max(min.1);
                    let (w, h) = (ch * mw / mh + fw, ch + fh);
                    [work.left + (work.right - work.left - w) / 2, work.top + (work.bottom - work.top - h) / 2, w, h]
                }
            };
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, (WS_WINDOWED | WS_VISIBLE) as isize);
            SetWindowPos(self.hwnd, null_mut(), place[0], place[1], place[2], place[3], SWP_NOZORDER | SWP_FRAMECHANGED);
        }
    }

    fn set_capture(&mut self, on: bool) {
        unsafe {
            if on {
                // The inside of the window, in screen coordinates.
                let mut r = RECT::default();
                GetClientRect(self.hwnd, &mut r);
                let mut tl = POINT { x: r.left, y: r.top };
                let mut br = POINT { x: r.right, y: r.bottom };
                ClientToScreen(self.hwnd, &mut tl);
                ClientToScreen(self.hwnd, &mut br);
                ClipCursor(&RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y });
                if !self.cursor_hidden {
                    ShowCursor(0);
                    self.cursor_hidden = true;
                }
            } else {
                ClipCursor(null());
                if self.cursor_hidden {
                    ShowCursor(1);
                    self.cursor_hidden = false;
                }
            }
        }
        GRAB_WIN_KEYS.with(|g| g.set(on));
    }

    /// A folder with several programs: pick one from a list under the mouse cursor.
    /// None if the list was closed without a choice.
    fn choose_program(&mut self, programs: &[String]) -> Option<String> {
        unsafe {
            let menu = CreatePopupMenu();
            for (i, p) in programs.iter().enumerate() {
                let label = wide(p);
                AppendMenuW(menu, MF_STRING, i + 1, label.as_ptr());
            }
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            let id = TrackPopupMenu(menu, TPM_RETURNCMD, pt.x, pt.y, 0, self.hwnd, null());
            DestroyMenu(menu);
            self.after_dialog();
            (id > 0).then(|| programs.get(id as usize - 1).cloned()).flatten()
        }
    }

    /// The players in a list below their drop-down in the Controls menu: whose controller it
    /// shows and sets.
    fn player_menu(&mut self) {
        let r = self.controls_menu_layout().player;
        let now = self.controls_menu.as_ref().map_or(0, |m| m.player);
        let row_h = self.layout().0;
        let width = r.right - r.left - 2 * (row_h / 5);
        let window = client_size(self.hwnd);
        self.open_pick(Pick::list(pick::Kind::Player, &PLAYERS.map(String::from), now, r.left, r.bottom + row_h / 8, false, width, row_h, window));
    }

    /// The profiles in a list below the arrow beside the Controls button: the one picked is
    /// used from now on, in the running game too.
    fn profile_menu(&mut self) {
        self.snap_menu = None;
        self.delete_confirm = None;
        let r = self.profiles_button();
        let row_h = self.layout().0;
        let names: Vec<String> = self.cfg.profiles.iter().map(|p| p.0.clone()).collect();
        let widest = names.iter().map(|n| Self::bold_width(row_h, n)).max().unwrap_or(0);
        let width = (widest + row_h * 8 / 5).max(row_h * 26 / 5);
        let window = client_size(self.hwnd);
        self.open_pick(Pick::list(pick::Kind::Profile, &names, self.cfg.profile, r.right, r.bottom + row_h / 8, true, width, row_h, window));
    }

    fn toggle_controls_menu(&mut self) {
        self.pick = None;
        if self.controls_menu.take().is_none() {
            self.snap_menu = None;
            self.disk_menu = None;
            self.controls_menu = Some(ControlsMenu { waiting: None, buttons_before: [0xFFFF; 2], player: 0, two: self.xinput.poll()[1].is_some(), held_keys: Vec::new(), renaming: None });
            // Keys held now would stay held in the game while the menu takes the keyboard.
            if let Some(s) = self.session.as_mut() {
                s.release_all();
            }
        }
        self.hover = Hover::None;
        self.hover_heading = None;
        self.clear_borders = true;
        self.redraw = true;
    }

    /// The Controls menu's geometry: (panel, the six rows' keyboard and controller
    /// cells, Defaults button, Close button).
    fn controls_menu_layout(&self) -> MenuLayout {
        let (w, h) = client_size(self.hwnd);
        let row_h = self.layout().0;
        let pad = row_h / 2;
        let (label_w, cell_w, gap) = (row_h * 4, row_h * 8, row_h / 3);
        let line = row_h * 6 / 5;
        // The keyboard: a key a little wider than a row is high.
        let unit = row_h * 21 / 20;
        let kb_w = unit * crate::amiga_keys::WIDTH as i32 / 4;
        let key_h = row_h * 21 / 20;
        let kb_h = key_h * crate::amiga_keys::ROWS as i32 + key_h / 3;
        let width = (pad + label_w + 2 * (gap + cell_w) + pad).max(pad + kb_w + pad);
        // Title and its line, headings, six actions; the keyboard's heading, the keyboard, its
        // line; the note, the buttons.
        let height = pad + row_h + row_h + 6 * line + row_h / 2 + row_h + kb_h + row_h / 3 + row_h + row_h + line + pad;
        let panel = RECT { left: (w - width) / 2, top: (h - height) / 2, right: (w + width) / 2, bottom: (h + height) / 2 };
        let x0 = panel.left + pad + label_w + gap;
        let cells = std::array::from_fn(|i| {
            let t = panel.top + pad + 2 * row_h + row_h / 2 + i as i32 * line;
            std::array::from_fn(|c| {
                let l = x0 + c as i32 * (cell_w + gap);
                RECT { left: l, top: t, right: l + cell_w, bottom: t + row_h }
            })
        });
        let kb_head = panel.top + pad + 2 * row_h + row_h / 2 + 6 * line + row_h / 4;
        let kb_top = kb_head + row_h;
        let kb_left = panel.left + (width - kb_w) / 2;
        let gapk = (row_h / 12).max(2);
        let keys = crate::amiga_keys::KEYS
            .iter()
            .map(|k| {
                // The function keys' row stands a third of a key apart.
                let y = |row: u8| kb_top + row as i32 * key_h + if row > 0 { key_h / 3 } else { 0 };
                let l = kb_left + k.x as i32 * unit / 4;
                let r = kb_left + (k.x + k.w) as i32 * unit / 4;
                // (A key spanning the function keys' gap doesn't exist: no need to take it off.)
                RECT { left: l + gapk / 2, top: y(k.y) + gapk / 2, right: r - gapk / 2, bottom: y(k.y + k.h) - (gapk - gapk / 2) }
            })
            .collect();
        let info = kb_top + kb_h + row_h / 3;
        let by = panel.bottom - pad - row_h;
        let bw = row_h * 4;
        let close = RECT { left: panel.right - pad - bw, top: by, right: panel.right - pad, bottom: by + row_h };
        let defaults = RECT { left: close.left - gap - bw, right: close.left - gap, ..close };
        // Profile: < name > + -, along the bottom from the left, just after the label.
        let profile_label = panel.left + pad;
        let mut x = profile_label + Self::bold_width(row_h, "Profile") + gap;
        let widths = [row_h, row_h * 7, row_h, row_h, row_h];
        let profile = std::array::from_fn(|i| {
            let r = RECT { left: x, top: by, right: x + widths[i], bottom: by + row_h };
            x = r.right + gap / 2 + if i == 2 { gap } else { 0 };
            r
        });
        let l = panel.left + pad + Self::bold_width(row_h, CONTROLS_HEADING) + row_h / 2;
        let player = RECT { left: l, top: panel.top + pad, right: l + row_h * 5, bottom: panel.top + pad + row_h };
        MenuLayout { panel, player, cells, defaults, close, kb_head, keys, info, profile_label, profile }
    }

    /// How wide `s` is in the menus' bold headings for rows `row_h` high.
    fn bold_width(row_h: i32, s: &str) -> i32 {
        unsafe {
            let dc = GetDC(null_mut());
            let face = wide("Segoe UI");
            let bold = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let old = SelectObject(dc, bold);
            let v: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            SelectObject(dc, old);
            DeleteObject(bold);
            ReleaseDC(null_mut(), dc);
            sz.cx
        }
    }

    /// A key's name as Windows gives it ("Num 8", "Space"...); "None" for no key.
    fn key_text(scancode: u16) -> String {
        if scancode == 0 {
            return "None".to_string();
        }
        let lparam = ((scancode as i32 & 0xFF) << 16) | if scancode & 0xFF00 == 0xE000 { 1 << 24 } else { 0 };
        let mut buf = [0u16; 64];
        let n = unsafe { GetKeyNameTextW(lparam, buf.as_mut_ptr(), buf.len() as i32) };
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            format!("Key {scancode:X}")
        }
    }

    unsafe fn draw_controls_menu(&self, dc: HDC) {
        let Some(menu) = &self.controls_menu else { return };
        let row_h = self.layout().0;
        let lay = self.controls_menu_layout();
        let (panel, cells, defaults, close) = (lay.panel, lay.cells, lay.defaults, lay.close);
        let pad = row_h / 2;
        let bg = CreateSolidBrush(rgb(0x18, 0x22, 0x40));
        let cell_bg = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
        let lit = CreateSolidBrush(rgb(0x30, 0x60, 0xB0));
        let none_bg = CreateSolidBrush(rgb(0x1C, 0x24, 0x3A));
        let accent = CreateSolidBrush(rgb(0xFF, 0xB0, 0x40));
        // An input being pressed lights what it works.
        let pressed_bg = CreateSolidBrush(rgb(0xFF, 0xE6, 0xB0));
        FillRect(dc, &panel, bg);
        draw_border(dc, &panel, row_h, BORDER);
        let face = wide("Segoe UI");
        let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let bold = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let small = CreateFontW(row_h * 11 / 20, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, bold);
        SetBkMode(dc, TRANSPARENT);
        let text = |x: i32, y: i32, s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            TextOutW(dc, x, y, v.as_ptr(), v.len() as i32);
        };
        let centred = |r: &RECT, s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            TextOutW(dc, r.left + (r.right - r.left - sz.cx) / 2, r.top + (r.bottom - r.top - sz.cy) / 2, v.as_ptr(), v.len() as i32);
        };
        let ty = row_h / 8;
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        // Whose controls: a drop-down, dimmed until a second controller is plugged in. All of
        // the menu is for them, so a line parts it from the rest.
        text(panel.left + pad, panel.top + pad + ty, CONTROLS_HEADING);
        let rule = panel.top + pad + row_h + row_h / 4;
        fill_colour(dc, &RECT { left: panel.left + pad, top: rule, right: panel.right - pad, bottom: rule + border_width(row_h) }, BORDER);
        let player = menu.player;
        {
            let r = lay.player;
            let open = self.pick.as_ref().is_some_and(|p| p.kind == pick::Kind::Player);
            FillRect(dc, &r, if menu.two && (open || self.hover == Hover::ControlsCell(8, true)) { lit } else { cell_bg });
            draw_border(dc, &r, row_h, BORDER);
            let ink = if menu.two { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0x60, 0x70, 0x90) };
            SelectObject(dc, font);
            SetTextColor(dc, ink);
            let arrow = row_h / 3;
            centred(&RECT { right: r.right - arrow - row_h / 4, ..r }, PLAYERS[player]);
            draw_down_arrow(dc, r.right - arrow - row_h * 2 / 5, (r.top + r.bottom) / 2, arrow, ink);
            SelectObject(dc, bold);
        }
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        let head_y = panel.top + pad + row_h + row_h / 2;
        text(panel.left + pad, head_y + ty, "Joystick");
        SetTextColor(dc, rgb(0x90, 0xA0, 0xC0));
        centred(&RECT { top: head_y, bottom: head_y + row_h, ..cells[0][0] }, "Keyboard");
        centred(&RECT { top: head_y, bottom: head_y + row_h, ..cells[0][1] }, "Controller");
        let c = &self.cfg.controls;
        for (i, row) in cells.iter().enumerate() {
            SelectObject(dc, font);
            SetTextColor(dc, rgb(0xE0, 0xE8, 0xF8));
            text(panel.left + pad, row[0].top + ty, controls::ACTIONS[i]);
            for (col, r) in row.iter().enumerate() {
                let key = col == 0;
                let waiting = menu.waiting == Some(Wait::Joy(i, key));
                // (The second player has no keys.)
                let none = key && player == 1;
                let button = c.buttons_of(player)[i];
                let pressed = if key { !none && menu.pressing(controls::Input::Key(c.keys[i])) } else { menu.buttons_held(player) & button != 0 };
                let brush = if none {
                    none_bg
                } else if waiting {
                    accent
                } else if pressed {
                    pressed_bg
                } else if self.hover == Hover::ControlsCell(i, key) {
                    lit
                } else {
                    cell_bg
                };
                FillRect(dc, r, brush);
                draw_border(dc, r, row_h, BORDER);
                SetTextColor(dc, if waiting || pressed { rgb(0x10, 0x18, 0x30) } else { rgb(0xE0, 0xE8, 0xF8) });
                let label = match (waiting, key) {
                    _ if none => String::new(),
                    (true, true) => "Press a key\u{2026}".to_string(),
                    (true, false) => "Press a button\u{2026}".to_string(),
                    (false, true) => Self::key_text(c.keys[i]),
                    (false, false) => controls::button_name(button).to_string(),
                };
                centred(r, &label);
            }
        }

        // The Amiga keyboard, each key coloured by what types it: blue its own PC key, dark
        // nothing, and over that, each in its own half, green (top left) a controller
        // button and light blue (bottom right) another PC key given to it.
        SelectObject(dc, bold);
        // (Player 2 has a joystick only: all of it dimmed.)
        SetTextColor(dc, if player == 1 { rgb(0x60, 0x70, 0x90) } else { rgb(0xFF, 0xFF, 0xFF) });
        text(panel.left + pad, lay.kb_head, "Amiga keyboard");
        SelectObject(dc, small);
        for (k, r) in crate::amiga_keys::KEYS.iter().zip(&lay.keys) {
            if player == 1 {
                FillRect(dc, r, none_bg);
                draw_border(dc, r, row_h, BORDER);
                SetTextColor(dc, rgb(0x50, 0x5C, 0x7A));
                centred(r, k.label);
                continue;
            }
            let waiting = menu.waiting == Some(Wait::Amiga(k.code));
            let inputs = c.inputs(k.code);
            // Being pressed by one of its inputs: lit up.
            let pressed = inputs.iter().any(|&i| menu.pressing(i));
            if waiting {
                FillRect(dc, r, accent);
            } else if pressed {
                FillRect(dc, r, pressed_bg);
            } else {
                let by = c.typed_by(k.code);
                let base = if by.own_key { rgb(0x2C, 0x50, 0x90) } else { rgb(0x1C, 0x24, 0x3A) };
                let top_left = if by.button { rgb(0x2F, 0x86, 0x56) } else { base };
                let bottom_right = if by.new_key { rgb(0x50, 0x88, 0xDC) } else { base };
                if top_left == bottom_right {
                    fill_colour(dc, r, base);
                } else {
                    fill_split(dc, r, top_left, bottom_right);
                }
            }
            // Under the mouse: a white border, the colours still showing.
            let lit = self.hover == Hover::AmigaKey(k.code) && !waiting;
            draw_border(dc, r, row_h, if lit { rgb(0xFF, 0xFF, 0xFF) } else { BORDER });
            SetTextColor(dc, if waiting || pressed { rgb(0x10, 0x18, 0x30) } else if inputs.is_empty() { rgb(0x70, 0x80, 0xA0) } else { rgb(0xF0, 0xF4, 0xFF) });
            centred(r, k.label);
        }
        // What the key under the mouse (or being set) is typed by.
        let shown = match (menu.waiting, self.hover) {
            (Some(Wait::Amiga(a)), _) => Some((a, true)),
            (_, Hover::AmigaKey(a)) => Some((a, false)),
            _ => None,
        };
        let describe = |i: &controls::Input| match i {
            controls::Input::Key(k) => format!("{} key", Self::key_text(*k)),
            controls::Input::Button(b) => format!("controller {}", controls::button_name(*b)),
        };
        let info = match shown {
            Some((a, waiting)) => {
                let name = crate::amiga_keys::KEYS.iter().find(|k| k.code == a).map_or("?", |k| k.name);
                if waiting {
                    SetTextColor(dc, rgb(0xFF, 0xB0, 0x40));
                    format!("Amiga {name}: press a key or button for it (up to two; one it has again takes it off; Esc: cancel)")
                } else {
                    SetTextColor(dc, rgb(0xE0, 0xE8, 0xF8));
                    let inputs = c.inputs(a);
                    if inputs.is_empty() {
                        // Its own key may work the joystick.
                        match crate::keymap::primary_scancode(a).filter(|&sc| c.key_action(sc).is_some()) {
                            Some(sc) => format!("Amiga {name}: nothing ({} works the joystick)", Self::key_text(sc)),
                            None => format!("Amiga {name}: nothing"),
                        }
                    } else {
                        format!("Amiga {name}: {}", inputs.iter().map(describe).collect::<Vec<_>>().join(" and "))
                    }
                }
            }
            None => {
                SetTextColor(dc, rgb(0x90, 0xA0, 0xC0));
                if player == 1 {
                    "Click a box, then press a button on player 2's controller.".to_string()
                } else {
                    "Click a box or Amiga key, then press a key or button. Green: controller; light blue: new PC key.".to_string()
                }
            }
        };
        text(panel.left + pad, lay.info, &info);

        SelectObject(dc, font);
        // The profile switcher, bottom left.
        SelectObject(dc, bold);
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        text(lay.profile_label, lay.profile[0].top + ty, "Profile");
        SelectObject(dc, font);
        let renaming = menu.renaming.as_deref();
        // With one profile, the arrows and the delete button have nothing to do: dimmed.
        let several = self.cfg.profiles.len() > 1;
        for (i, r) in lay.profile.iter().enumerate() {
            let hover = self.hover == Hover::ControlsCell(9 + i, true);
            let usable = several || !matches!(i, 0 | 2 | 4);
            if i == 1 && renaming.is_some() {
                FillRect(dc, r, bg);
                draw_border(dc, r, row_h, rgb(0xFF, 0xB0, 0x40));
            } else {
                FillRect(dc, r, if hover && usable { lit } else { cell_bg });
                draw_border(dc, r, row_h, BORDER);
            }
            let ink = if usable { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0x60, 0x70, 0x90) };
            if i == 1 {
                let label = match renaming {
                    Some(n) => format!("{n}|"),
                    None => self.cfg.profiles.get(self.cfg.profile).map_or(String::new(), |p| p.0.clone()),
                };
                SetTextColor(dc, ink);
                centred(r, &label);
            } else {
                // Drawn, bold and centred: < > + -.
                let glyph = match i {
                    0 => Glyph::Left,
                    2 => Glyph::Right,
                    3 => Glyph::Plus,
                    _ => Glyph::Minus,
                };
                draw_glyph(dc, r, glyph, ink);
            }
        }
        for (r, label, h) in [(defaults, "Defaults", Hover::ControlsCell(6, true)), (close, "Close", Hover::ControlsCell(7, true))] {
            FillRect(dc, &r, if self.hover == h { lit } else { cell_bg });
            draw_border(dc, &r, row_h, BORDER);
            SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
            centred(&r, label);
        }
        SelectObject(dc, old_font);
        for o in [bg, cell_bg, lit, none_bg, accent, pressed_bg, font, bold, small] {
            DeleteObject(o);
        }
    }

    /// What's under the mouse in the Controls menu (Defaults and Close as rows 6, 7).
    fn controls_menu_hover(&self, x: i32, y: i32) -> Hover {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let lay = self.controls_menu_layout();
        let (cells, defaults, close) = (lay.cells, lay.defaults, lay.close);
        let (player, two) = self.controls_menu.as_ref().map_or((0, false), |m| (m.player, m.two));
        if inside(lay.player) {
            return if two { Hover::ControlsCell(8, true) } else { Hover::None };
        }
        // (Player 2 has a joystick only.)
        if let Some(i) = lay.keys.iter().position(|&r| inside(r)).filter(|_| player == 0) {
            return Hover::AmigaKey(crate::amiga_keys::KEYS[i].code);
        }
        for (i, row) in cells.iter().enumerate() {
            for (col, r) in row.iter().enumerate() {
                if inside(*r) {
                    if col == 0 && player == 1 {
                        return Hover::None; // no keys for the second player
                    }
                    return Hover::ControlsCell(i, col == 0);
                }
            }
        }
        if inside(defaults) {
            return Hover::ControlsCell(6, true);
        }
        if let Some(i) = lay.profile.iter().position(|&r| inside(r)) {
            return Hover::ControlsCell(9 + i, true);
        }
        if inside(close) {
            return Hover::ControlsCell(7, true);
        }
        if inside(self.controls_button()) {
            return Hover::Controls;
        }
        if inside(self.profiles_button()) {
            return Hover::Profiles;
        }
        Hover::None
    }

    /// A click with the Controls menu open: choose what to set, reset, or close (a click
    /// outside it closes it too).
    fn controls_menu_click(&mut self, x: i32, y: i32) {
        // A click anywhere finishes a new name.
        self.finish_rename(true);
        let panel = self.controls_menu_layout().panel;
        let inside_panel = x >= panel.left && x < panel.right && y >= panel.top && y < panel.bottom;
        match self.controls_menu_hover(x, y) {
            Hover::ControlsCell(6, _) => {
                let player = self.controls_menu.as_ref().map_or(0, |m| m.player);
                self.cfg.controls.reset(player);
                self.controls_changed();
                if let Some(m) = self.controls_menu.as_mut() {
                    m.waiting = None;
                }
            }
            Hover::ControlsCell(7, _) | Hover::Controls => self.toggle_controls_menu(),
            Hover::ControlsCell(8, _) => self.player_menu(),
            Hover::Profiles => self.profile_menu(),
            // The profile switcher: previous, name (to rename), next, new, delete.
            Hover::ControlsCell(n @ 9..=13, _) => {
                let (p, len) = (self.cfg.profile, self.cfg.profiles.len());
                match n {
                    9 => self.cfg.switch_profile((p + len - 1) % len),
                    11 => self.cfg.switch_profile((p + 1) % len),
                    12 => self.cfg.add_profile(),
                    13 => self.cfg.delete_profile(),
                    _ => {
                        let name = self.cfg.profiles[p].0.clone();
                        if let Some(m) = self.controls_menu.as_mut() {
                            m.waiting = None;
                            m.renaming = Some(name);
                        }
                        self.redraw = true;
                        return;
                    }
                }
                self.controls_changed();
            }
            Hover::ControlsCell(i, key) => self.toggle_wait(Wait::Joy(i, key)),
            Hover::AmigaKey(a) => self.toggle_wait(Wait::Amiga(a)),
            _ if !inside_panel => self.toggle_controls_menu(),
            _ => {}
        }
        self.redraw = true;
    }

    /// Done typing the profile's new name: keep it (`keep`), or not.
    fn finish_rename(&mut self, keep: bool) {
        if let Some(name) = self.controls_menu.as_mut().and_then(|m| m.renaming.take()) {
            if keep {
                self.cfg.rename_profile(&name);
                self.cfg.save(&self.exe_dir).ok();
            }
            self.redraw = true;
        }
    }

    /// Wait for `w` (clicked again: stop waiting).
    fn toggle_wait(&mut self, w: Wait) {
        if let Some(m) = self.controls_menu.as_mut() {
            m.waiting = if m.waiting == Some(w) { None } else { Some(w) };
        }
    }

    /// A key with the Controls menu open (it takes the keyboard): the key being waited
    /// for, or Esc to stop waiting. Otherwise keys only light what they work (Esc too, so
    /// it doesn't close the menu: Close does).
    fn controls_menu_key(&mut self, scancode: u16, down: bool, repeat: bool) {
        let Some(m) = self.controls_menu.as_mut() else { return };
        // Typing a profile's name: Enter keeps it, Esc doesn't (the letters come as
        // characters).
        if m.renaming.is_some() {
            if down && !repeat && matches!(scancode, 0x1C | 0xE01C) {
                self.finish_rename(true);
            } else if down && !repeat && scancode == 0x01 {
                self.finish_rename(false);
            }
            return;
        }
        // Held keys light what they work.
        let was = m.held_keys.contains(&scancode);
        if down && !was {
            m.held_keys.push(scancode);
            self.redraw = true;
        } else if !down && was {
            m.held_keys.retain(|&k| k != scancode);
            self.redraw = true;
        }
        if !down || repeat {
            return;
        }
        // Esc cancels; F12 always returns to the list, so it can't be given to anything.
        let usable = scancode != 0x01 && scancode != crate::keymap::SC_F12;
        match m.waiting {
            Some(Wait::Joy(i, true)) if usable => {
                m.waiting = None;
                self.cfg.controls.set_key(i, scancode);
                self.controls_changed();
            }
            Some(Wait::Amiga(a)) if usable => {
                m.waiting = None;
                self.cfg.controls.bind(a, controls::Input::Key(scancode));
                self.controls_changed();
            }
            Some(_) => m.waiting = None,
            None => {}
        }
        self.redraw = true;
    }

    /// The controllers now, with the Controls menu open: a new press on the one shown is the
    /// button being waited for.
    fn controls_pad(&mut self, pads: [Option<RawPad>; 2]) {
        let Some(m) = self.controls_menu.as_mut() else { return };
        // A second one plugged in or out: the drop-down lights up, or it's back to player 1.
        let two = pads[1].is_some();
        if m.two != two {
            m.two = two;
            if !two {
                if m.player == 1 {
                    m.player = 0;
                    m.waiting = None;
                }
                // (Its list, if it's open, has nothing to choose any more.)
                self.pick = self.pick.take().filter(|p| p.kind != pick::Kind::Player);
            }
            self.redraw = true;
        }
        let now = pads.map(|p| p.map_or(0, |p| p.0));
        let before = std::mem::replace(&mut m.buttons_before, now);
        let player = m.player;
        if before != now {
            self.redraw = true; // held buttons light what they work
        }
        let Some(b) = controls::new_button(before[player], now[player]) else { return };
        match m.waiting {
            Some(Wait::Joy(i, false)) => {
                m.waiting = None;
                self.cfg.controls.set_button(player, i, b);
            }
            Some(Wait::Amiga(a)) => {
                m.waiting = None;
                self.cfg.controls.bind(a, controls::Input::Button(b));
            }
            _ => return,
        }
        self.controls_changed();
        self.redraw = true;
    }

    /// The controls were changed: keep them, and give them to a running game.
    fn controls_changed(&mut self) {
        self.cfg.save(&self.exe_dir).ok();
        if let Some(s) = self.session.as_mut() {
            // Keys held under the old controls are let go first, so none sticks.
            s.release_all();
            s.controls = self.cfg.controls.clone();
        }
    }

    /// A speed button clicked (in the list's header, or in a game): the speed for every game,
    /// saved, and applied at once to the game running.
    fn choose_speed(&mut self, speed: Speed) {
        if speed == self.cfg.speed {
            return;
        }
        self.cfg.speed = speed;
        if let Some(s) = self.session.as_mut() {
            s.set_speed(speed);
        }
        self.cfg.save(&self.exe_dir).ok();
        self.redraw = true;
    }

    /// Pause, fast-forward or play on.
    fn set_play(&mut self, play: Play) {
        let was = std::mem::replace(&mut self.play, play);
        if was == play {
            return;
        }
        if let Some(s) = self.session.as_mut() {
            s.paused = play == Play::Paused;
        }
        if play == Play::Paused {
            if let Some(a) = self.audio.as_mut() {
                a.stop();
            }
            self.warp = false; // (or the still picture would be drawn flat out)
        }
        self.fast_tail.clear();
        self.next_frame = now(self.qpc_freq);
        self.clear_borders = true;
        self.redraw = true;
    }

    fn start_game(&mut self) {
        let Some(mut game) = self.launcher.current().cloned() else { return };
        if self.roms.is_none() {
            self.launcher.status = if self.cfg.roms.is_some() {
                "The ROM path has no kick40068.A1200.rom (Kickstart 3.1).".into()
            } else {
                "Choose your ROM path first (Paths, at the top).".into()
            };
            self.redraw = true;
            return;
        }
        if self.whdloads.is_empty() && !game.self_boot {
            self.launcher.status = if self.cfg.whdload.is_some() {
                "The WHDLoad path has no WHDLoad (C/WHDLoad from the archive at whdload.de).".into()
            } else {
                "Choose your WHDLoad path first (Paths, at the top).".into()
            };
            self.redraw = true;
            return;
        }
        if game.self_boot && game.programs.len() > 1 {
            let programs = game.programs.clone();
            let Some(p) = self.choose_program(&programs) else { return };
            game.slave_file = p;
        }
        self.begin_session(game);
    }

    /// Start `game` (its program already chosen) and switch to it.
    fn begin_session(&mut self, game: machine::whdload::Game) {
        self.doc_panel = None;
        let Some(roms) = self.roms.as_ref() else { return };
        match Session::start(&roms.kick, &roms.kickstarts, &self.whdloads, &game, self.cfg.whdload_options) {
            Ok(mut s) => {
                s.set_speed(self.cfg.speed);
                s.controls = self.cfg.controls.clone();
                self.session = Some(s);
                self.begun = false;
                self.play = Play::Normal;
                self.fast_tail.clear();
                self.xinput.players.settle();
                // Start-up shows nothing: warp from the first frame.
                self.warp = true;
                self.quiet_frames = crate::pacing::QUIET_TO_WARP;
                self.view = AutoView::new(machine::SCREEN_W as u32, machine::SCREEN_H as u32);
                self.audio = Audio::open();
                self.clear_borders = true;
                self.next_frame = now(self.qpc_freq);
                self.mouse_released = false;
                self.set_capture(self.active);
            }
            Err(e) => {
                self.launcher.status = format!("Could not start {}: {e}", game.title());
                self.redraw = true;
            }
        }
    }

    fn open_snap_menu(&mut self, save: bool) {
        let Some(s) = self.session.as_ref() else { return };
        let dir = snapshots::game_dir(&self.exe_dir, &s.game);
        let slots = (0..SLOTS).map(|i| snapshots::read_info(&snapshots::slot_path(&dir, i))).collect();
        self.snap_menu = Some(SnapMenu { save, slots });
        self.controls_menu = None;
        self.disk_menu = None;
        self.clear_borders = true;
    }

    fn close_snap_menu(&mut self) {
        self.snap_menu = None;
        self.delete_confirm = None;
        self.hover = Hover::None;
        self.clear_borders = true;
    }

    fn show_toast(&mut self, msg: String) {
        self.toast = Some((msg, now(self.qpc_freq) + 2.5));
    }

    /// Save the running game into slot `i` (0-based).
    fn save_snapshot(&mut self, i: usize) {
        let Some(s) = self.session.as_mut() else { return };
        let c = self.view.current;
        let (tw, th, thumb) = snapshots::thumbnail(s.framebuffer(), machine::SCREEN_W, c, 200, 150);
        let info = SlotInfo { when: local_time_label(), thumb_w: tw, thumb_h: th, thumb };
        let path = snapshots::slot_path(&snapshots::game_dir(&self.exe_dir, &s.game), i);
        let state = s.snapshot();
        let msg = match snapshots::save(&path, &info, &state) {
            Ok(()) => format!("Saved to slot {}", i + 1),
            Err(e) => format!("Could not save slot {}: {e}", i + 1),
        };
        self.show_toast(msg);
    }

    /// Return the running game to the snapshot in slot `i` (0-based).
    fn load_snapshot(&mut self, i: usize) {
        let Some(s) = self.session.as_mut() else { return };
        let dir = snapshots::game_dir(&self.exe_dir, &s.game);
        let path = snapshots::slot_path(&dir, i);
        let mut resume = false;
        let result = snapshots::read_state(&path).map_err(|e| e.to_string()).and_then(|data| s.restore(&data, &dir.join(snapshots::KEPT)));
        let msg = match result {
            Ok(()) => {
                self.cut_view = true;
                resume = true;
                if let Some(a) = self.audio.as_mut() {
                    a.stop(); // drop sound queued from before
                }
                format!("Loaded slot {}", i + 1)
            }
            Err(e) => format!("Could not load slot {}: {e}", i + 1),
        };
        if resume {
            self.set_play(Play::Normal);
        }
        self.show_toast(msg);
    }

    /// The player leaves the running game: remember where, then end it.
    fn leave_game(&mut self) {
        let failed = self.keep_place().err();
        self.end_game();
        if let Some(e) = failed {
            self.launcher.status = e;
        }
    }

    /// Save where the running game is, for its Continue button (if that's allowed).
    fn keep_place(&mut self) -> Result<(), String> {
        if !self.cfg.allow_continue {
            return Ok(());
        }
        let begun = self.begun;
        let Some(s) = self.session.as_mut() else { return Ok(()) };
        // Still starting, nothing has been seen of it: there's no place to go back to.
        if !begun && !s.restored {
            return Ok(());
        }
        let path = snapshots::place_path(&snapshots::game_dir(&self.exe_dir, &s.game));
        let (tw, th, thumb) = snapshots::thumbnail(s.framebuffer(), machine::SCREEN_W, self.view.current, 480, 360);
        let info = SlotInfo { when: local_time_label(), thumb_w: tw, thumb_h: th, thumb };
        let state = s.snapshot();
        snapshots::save(&path, &info, &state).map_err(|e| format!("{}: could not save your place: {e}", s.game.title()))
    }

    fn end_game(&mut self) {
        self.pick = None;
        self.snap_menu = None;
        self.disk_menu = None;
        self.delete_confirm = None;
        self.controls_menu = None;
        self.toast = None;
        self.launch_slots = None; // snapshots may have been saved
        let Some(s) = self.session.take() else { return };
        self.audio = None;
        self.set_capture(false);
        self.launcher.status = self.write_back(&s);
        self.redraw = true;
    }

    /// Copy the files the game changed back to its folder; the list's status line.
    fn write_back(&self, s: &Session) -> String {
        // Keep what is overwritten for this game's snapshots, if it has any.
        let snaps = snapshots::game_dir(&self.exe_dir, &s.game);
        let kept = snaps.is_dir().then(|| snaps.join(snapshots::KEPT));
        let written = s.write_back(kept.as_deref());
        snapshots::prune_kept(&snaps);
        match written {
            Ok(files) if files.is_empty() => String::new(),
            Ok(files) => format!("{}: saved {} changed file(s)", s.game.title(), files.len()),
            Err(e) => format!("{}: could not save changes: {e}", s.game.title()),
        }
    }

    /// Start the running game again from the beginning, as if just picked from the list
    /// (files it changed are saved first, as on leaving it).
    fn restart_game(&mut self) {
        self.snap_menu = None;
        self.disk_menu = None;
        self.toast = None;
        self.hover = Hover::None;
        let Some(s) = self.session.take() else { return };
        self.audio = None;
        self.launcher.status = self.write_back(&s);
        let game = s.game.clone();
        drop(s);
        self.begin_session(game);
        if self.session.is_none() {
            // It couldn't start again: back to the list, which says why.
            self.set_capture(false);
            self.redraw = true;
        }
    }

    /// Returns false when the program should quit.
    fn handle(&mut self, e: Event) -> bool {
        let rows = self.rows();
        // A drop-down list is laid out for the window as it was when it opened.
        if self.pick.as_ref().is_some_and(|p| p.window != client_size(self.hwnd)) {
            self.close_pick();
        }
        if matches!(e, Event::Key { down: false, .. }) {
            self.pick_typed = false;
        }
        match e {
            Event::Close => {
                self.leave_game();
                return false;
            }
            Event::Activate(on) => {
                self.active = on;
                if !on {
                    self.close_pick();
                }
                // Keys let go of elsewhere never report it here.
                if let Some(m) = self.controls_menu.as_mut() {
                    m.held_keys.clear();
                }
                if let Some(s) = self.session.as_mut() {
                    if !on {
                        s.release_all();
                        if let Some(a) = self.audio.as_mut() {
                            a.stop();
                        }
                    }
                    self.clear_borders = true;
                    self.next_frame = now(self.qpc_freq);
                    self.set_capture(on && !self.mouse_released);
                }
                self.redraw = true;
            }
            Event::Paint => {
                self.redraw = true;
                self.clear_borders = true;
            }
            Event::FullScreen => {
                if self.cfg.windowed {
                    self.set_windowed(false);
                    // A game keeps the mouse it had; the pointer is clipped to the new size.
                    if self.session.is_some() && self.active && !self.mouse_released {
                        self.set_capture(true);
                    }
                }
            }
            // A drop-down list takes the mouse and the keyboard while it's open.
            Event::Key { scancode, down: true, repeat } if self.pick.is_some() => {
                let in_game = self.session.is_some() && self.controls_menu.is_none();
                if self.pick_key(scancode, repeat) {
                    // (The game doesn't hear of its being let go either.)
                    if in_game && !self.swallow_up.contains(&scancode) {
                        self.swallow_up.push(scancode);
                    }
                } else if self.session.as_mut().is_some_and(|s| s.key(scancode, true) == KeyAction::Exit) {
                    self.leave_game();
                }
            }
            Event::Char(c) if self.pick.is_some() => {
                let letters = self.pick.as_ref().filter(|p| p.kind == pick::Kind::Shelf);
                if let Some(i) = letters.and_then(|p| p.typed(c)) {
                    self.picked(i);
                    self.pick_typed = true;
                }
            }
            Event::Char(_) if self.pick_typed => {}
            Event::Click { x, y, .. } if self.pick.is_some() => {
                let (item, over) = self.pick.as_ref().map_or((None, false), |p| (p.at(x, y), p.over_panel(x, y)));
                if let Some(i) = item {
                    self.picked(i);
                } else if !over {
                    self.close_pick();
                }
                // (A double click's second half isn't for what was behind it.)
                self.swallow_double = self.pick.is_none() && self.session.is_none();
            }
            Event::Wheel { .. } | Event::HWheel(_) if self.pick.is_some() => {}
            // The Controls menu takes the keyboard while it's open.
            Event::Key { scancode, down, repeat } if self.controls_menu.is_some() => self.controls_menu_key(scancode, down, repeat),
            Event::Char(c) if self.controls_menu.is_some() => {
                if let Some(name) = self.controls_menu.as_mut().and_then(|m| m.renaming.as_mut()) {
                    match c {
                        '\u{8}' => {
                            name.pop();
                        }
                        c if !c.is_control() && c != ';' && name.chars().count() < 16 => name.push(c),
                        _ => {}
                    }
                    self.redraw = true;
                }
            }
            Event::Click { x, y, .. } if self.controls_menu.is_some() => self.controls_menu_click(x, y),
            // An open ReadMe or Manual: the arrow and page keys scroll it, Esc closes it.
            Event::Key { scancode, down: true, .. } if self.session.is_none() && self.doc_panel.is_some() => {
                let rows = self.doc_panel.as_ref().map_or(1, |p| p.shown.max(1) as isize);
                let by = match scancode {
                    0xE048 => Some(-1),
                    0xE050 => Some(1),
                    0xE049 => Some(-rows),
                    0xE051 => Some(rows),
                    0xE047 => Some(isize::MIN / 2),
                    0xE04F => Some(isize::MAX / 2),
                    _ => None,
                };
                match by {
                    Some(by) => {
                        if let Some(p) = self.doc_panel.as_mut() {
                            p.scroll(by);
                        }
                    }
                    None if scancode == 0x01 => self.doc_panel = None,
                    None => {}
                }
                self.redraw = true;
            }
            Event::Key { .. } | Event::Char(_) if self.session.is_none() && self.doc_panel.is_some() => {}
            // Esc closes the Paths menu.
            Event::Key { scancode: 0x01, down: true, .. } if self.session.is_none() && self.paths_open => {
                self.paths_open = false;
                self.redraw = true;
            }
            // The disk list: up and down choose, Enter puts the disk in, Esc or F11 close.
            Event::Key { scancode, down: true, repeat } if self.disk_menu.is_some() && self.session.is_some() => {
                let n = self.session.as_ref().map_or(0, |s| s.disk_names().len());
                let handled = match scancode {
                    0xE048 | 0xE050 => {
                        if let Some(m) = self.disk_menu.as_mut() {
                            m.sel = if scancode == 0xE048 { (m.sel + n - 1) % n.max(1) } else { (m.sel + 1) % n.max(1) };
                        }
                        self.redraw = true;
                        true
                    }
                    0x1C | 0xE01C if !repeat => {
                        let i = self.disk_menu.as_ref().map_or(0, |m| m.sel);
                        self.pick_disk(i);
                        true
                    }
                    0x01 | crate::keymap::SC_F11 if !repeat => {
                        self.close_disk_menu();
                        true
                    }
                    crate::keymap::SC_F12 => false,
                    _ => true,
                };
                if handled {
                    if !self.swallow_up.contains(&scancode) {
                        self.swallow_up.push(scancode);
                    }
                } else if let Some(s) = self.session.as_mut() {
                    if s.key(scancode, true) == KeyAction::Exit {
                        self.leave_game();
                    }
                }
            }
            Event::Key { scancode, down: false, .. } if self.swallow_up.contains(&scancode) => self.swallow_up.retain(|&k| k != scancode),
            Event::Key { scancode, down, repeat } => {
                if let Some(s) = self.session.as_mut() {
                    if !repeat {
                        match s.key(scancode, down) {
                            KeyAction::Exit => self.leave_game(),
                            KeyAction::DiskMenu => {
                                self.swallow_up.push(scancode);
                                self.open_disk_menu();
                            }
                            _ => {}
                        }
                    }
                } else if down {
                    let nav = match scancode {
                        0xE048 => Some(Nav::Up),
                        0xE050 => Some(Nav::Down),
                        0xE04B => Some(Nav::Left),
                        0xE04D => Some(Nav::Right),
                        0xE049 => Some(Nav::PageUp),
                        0xE051 => Some(Nav::PageDown),
                        0xE047 => Some(Nav::Home),
                        0xE04F => Some(Nav::End),
                        _ => None,
                    };
                    if let Some(n) = nav {
                        self.launcher.nav(n, rows);
                        self.redraw = true;
                    } else if (scancode == 0x1C || scancode == 0xE01C) && !repeat {
                        self.start_game();
                    } else if scancode == 0x01 && !repeat {
                        // Esc clears a search first; with none, it quits.
                        if !self.launcher.searching() {
                            return false;
                        }
                        self.set_search("");
                    }
                }
            }
            Event::Char(c) => {
                // In the list, typing goes into the search box: the list shows the games
                // that match as it's typed. Backspace takes a letter off, Ctrl+Backspace
                // all of it (Esc too: see the keys).
                if self.session.is_none() {
                    let mut q = self.launcher.query.clone();
                    match c {
                        '\u{8}' => {
                            q.pop();
                        }
                        '\u{7F}' => q.clear(),
                        c if !c.is_control() && q.chars().count() < 40 && !(q.is_empty() && c == ' ') => q.push(c),
                        _ => {}
                    }
                    self.set_search(&q);
                }
            }
            Event::Mouse { dx, dy, buttons } => {
                // Middle button: let go of the mouse (pointer back for Windows), or take it
                // again. Its press is Bootblock's, not the Amiga's.
                if self.session.is_some() && self.active && buttons & RI_MOUSE_MIDDLE_BUTTON_DOWN != 0 {
                    self.mouse_released = !self.mouse_released;
                    if self.mouse_released {
                        self.set_mouse_state(false, false);
                    } else {
                        self.pick = None;
                        self.snap_menu = None;
                        self.controls_menu = None;
                        self.disk_menu = None;
                        self.delete_confirm = None;
                    }
                    // Show or remove the window and close buttons.
                    self.hover = Hover::None;
                    self.clear_borders = true;
                    self.redraw = true;
                    self.set_capture(!self.mouse_released);
                    return true;
                }
                if let Some(s) = self.session.as_mut() {
                    if self.active && !self.mouse_released {
                        s.mouse(dx, dy);
                        // Button transitions come as flags: 1/2 left down/up, 4/8 right.
                        let cur = self.mouse_state();
                        let left = if buttons & 1 != 0 { true } else if buttons & 2 != 0 { false } else { cur.0 };
                        let right = if buttons & 4 != 0 { true } else if buttons & 8 != 0 { false } else { cur.1 };
                        self.set_mouse_state(left, right);
                    }
                }
            }
            Event::MouseMove { x, y } => match self.dragging {
                Some(Drag::Scroll(grab)) => {
                    let (_, _, st, slen) = self.scroll_track();
                    self.launcher.drag_thumb(y - st - grab, rows, slen);
                    self.redraw = true;
                }
                Some(Drag::Volume) => self.set_volume_at(x),
                Some(Drag::Doc(grab)) => {
                    if let Some(p) = self.doc_panel.as_mut() {
                        let (t, th) = (p.track, p.thumb.bottom - p.thumb.top);
                        let travel = (t.bottom - t.top - th).max(1);
                        let last = p.lines.len().saturating_sub(p.shown) as i32;
                        let at = (y - grab - t.top).clamp(0, travel);
                        p.first = ((at * last + travel / 2) / travel) as usize;
                        self.redraw = true;
                    }
                }
                Some(Drag::HScroll(shelf, grab)) => {
                    let (tl, _, tlen, _) = self.hbar_track(0);
                    self.launcher.drag_hthumb(shelf, x - tl - grab, tlen);
                    self.redraw = true;
                }
                None => {
                    self.mouse_pos = (x, y);
                    if let Some(p) = self.pick.as_mut() {
                        // Nothing behind it lights.
                        let at = p.at(x, y);
                        if at.is_some() && at != p.sel {
                            p.sel = at;
                            self.redraw = true;
                        }
                    } else if self.controls_menu.is_some() && (self.game_buttons_shown() || self.session.is_none()) {
                        // Only the menu (and the button that closes it) respond.
                        let h = self.controls_menu_hover(x, y);
                        if h != self.hover || self.hover_heading.is_some() {
                            self.hover = h;
                            self.hover_heading = None;
                            self.redraw = true;
                        }
                    } else if self.game_buttons_shown() {
                        let [back, window, close] = self.game_top_buttons();
                        let [restart, save, load] = self.snap_buttons();
                        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                        let slot = self.snap_menu.as_ref().and_then(|_| {
                            let (_, rows, _, _) = self.snap_menu_layout();
                            rows.iter().position(|&r| inside(r))
                        });
                        let disk_row = self.disk_menu.as_ref().and_then(|_| self.disk_menu_layout().1.iter().position(|&r| inside(r)));
                        let h = if let Some(i) = disk_row {
                            Hover::DiskRow(i)
                        } else if self.disk_button().is_some_and(inside) {
                            Hover::DiskButton
                        } else if let Some(h) = self.slot_delete_at(SlotPlace::Menu, x, y) {
                            h
                        } else if inside(close) {
                            Hover::Close
                        } else if inside(window) {
                            Hover::Window
                        } else if inside(back) {
                            Hover::Back
                        } else if inside(self.controls_button()) {
                            Hover::Controls
                        } else if inside(self.profiles_button()) {
                            Hover::Profiles
                        } else if inside(restart) {
                            Hover::Restart
                        } else if inside(save) {
                            Hover::Save
                        } else if inside(load) {
                            Hover::Load
                        } else if let Some(i) = slot {
                            Hover::Slot(i)
                        } else if let Some(s) = speed_at(&self.game_speed_buttons, x, y).filter(|_| self.snap_menu.is_none()) {
                            Hover::Speed(s)
                        } else if let Some(i) = self.play_buttons.iter().position(|&r| inside(r)).filter(|_| self.snap_menu.is_none()) {
                            Hover::Play(i)
                        } else if self.snap_menu.is_none() && self.over_volume(x, y) {
                            Hover::Volume
                        } else {
                            Hover::None
                        };
                        if h != self.hover {
                            self.hover = h;
                            self.redraw = true;
                        }
                    } else if self.session.is_none() {
                        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                        let h = if inside(self.paths_button) {
                            Hover::Paths
                        } else if self.paths_open {
                            // Only the menu responds while it's open: nothing behind it lights.
                            if let Some(i) = self.folder_clear.iter().position(|&r| inside(r)) {
                                Hover::FolderClear(i as u8)
                            } else if let Some(i) = [self.kick_button, self.whdload_button, self.games_button, self.floppies_button].iter().position(|&r| inside(r)) {
                                Hover::Folder(i as u8)
                            } else {
                                Hover::None
                            }
                        } else if inside(self.doc_buttons[0]) {
                            Hover::Doc(Doc::ReadMe)
                        } else if inside(self.doc_buttons[1]) {
                            Hover::Doc(Doc::Manual)
                        } else if let Some(p) = self.doc_panel.as_ref() {
                            // The rest doesn't respond while it's open, but its scroll bar does.
                            let t = p.track;
                            let grip = self.layout().0 / 4;
                            if t.right > t.left && x >= t.left - grip && x < t.right + grip && y >= t.top && y < t.bottom {
                                Hover::DocScroll
                            } else {
                                Hover::None
                            }
                        } else if inside(self.close_button) {
                            Hover::Close
                        } else if inside(self.help_button) {
                            Hover::Help
                        } else if inside(self.window_button) {
                            Hover::Window
                        } else if inside(self.refresh_button) {
                            Hover::Refresh
                        } else if inside(self.search_clear) {
                            Hover::SearchClear
                        } else if inside(self.controls_button()) {
                            Hover::Controls
                        } else if inside(self.profiles_button()) {
                            Hover::Profiles
                        } else if let Some(h) = self.slot_delete_at(SlotPlace::List, x, y) {
                            h
                        } else if let Some(i) = self.launch_slot_rects.iter().position(|&r| inside(r)) {
                            Hover::LaunchSlot(i)
                        } else if inside(self.checkbox) {
                            Hover::Checkbox
                        } else if inside(self.continue_box) {
                            Hover::ContinueBox
                        } else if let Some(s) = speed_at(&self.speed_buttons, x, y) {
                            Hover::Speed(s)
                        } else if inside(self.load_button) {
                            Hover::LoadGame
                        } else if inside(self.continue_button) {
                            if self.delete_confirm.is_some_and(|d| d.0 == SlotPlace::Continue) {
                                Hover::SlotDelete(SlotPlace::Continue, 0)
                            } else {
                                Hover::Continue
                            }
                        } else if inside(self.continue_cross) {
                            Hover::SlotCross(SlotPlace::Continue, 0)
                        } else if self.over_volume(x, y) {
                            Hover::Volume
                        } else {
                            self.list_hover(x, y)
                        };
                        let heading = self.heading_under_mouse();
                        if h != self.hover || heading != self.hover_heading {
                            self.hover = h;
                            self.hover_heading = heading;
                            self.redraw = true;
                        }
                    }
                }
            },
            Event::MouseUp => {
                if let Some(d) = self.dragging.take() {
                    unsafe { ReleaseCapture() };
                    if d == Drag::Volume {
                        self.cfg.save(&self.exe_dir).ok();
                    }
                    self.redraw = true;
                }
            }
            Event::Wheel { delta, .. } if self.session.is_none() && self.controls_menu.is_none() && self.doc_panel.is_some() => {
                if let Some(p) = self.doc_panel.as_mut() {
                    p.scroll(-(delta / 120) as isize * 3);
                }
                self.redraw = true;
            }
            Event::Wheel { delta, shift } => {
                if self.session.is_none() && self.controls_menu.is_none() {
                    // Over a shelf's scroll bar, or with Shift: that shelf sideways.
                    let line = self.line_at(self.mouse_pos.1);
                    let over_bar = line.is_some_and(|l| matches!(self.launcher.hit(l, 0), Hit::HBar(_)));
                    match line.and_then(|l| self.launcher.shelf_at(l)) {
                        Some(sh) if shift || over_bar => self.launcher.hscroll(sh, -(delta / 120) as isize),
                        _ => self.launcher.scroll(-(delta / 120) as isize * 3, rows),
                    }
                    self.rehover_list();
                    self.redraw = true;
                }
            }
            Event::HWheel(delta) => {
                if self.session.is_none() && self.controls_menu.is_none() && self.doc_panel.is_none() {
                    if let Some(sh) = self.line_at(self.mouse_pos.1).and_then(|l| self.launcher.shelf_at(l)) {
                        self.launcher.hscroll(sh, (delta / 120).signum() as isize * (delta.abs() / 120).max(1) as isize);
                        self.rehover_list();
                        self.redraw = true;
                    }
                }
            }
            Event::Click { x, y, double } => {
                if self.game_buttons_shown() {
                    let [back, window, close] = self.game_top_buttons();
                    let [restart, save, load] = self.snap_buttons();
                    let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                    let row_h = self.layout().0;
                    if self.disk_menu.is_some() {
                        let (panel, rows) = self.disk_menu_layout();
                        if let Some(i) = rows.iter().position(|&r| inside(r)) {
                            self.pick_disk(i);
                        } else if !inside(panel) {
                            // Anywhere else closes it (the mouse stays let go).
                            if let Some(m) = self.disk_menu.as_mut() {
                                m.recapture = false;
                            }
                            self.close_disk_menu();
                        }
                        return true;
                    }
                    if self.disk_button().is_some_and(inside) {
                        self.open_disk_menu();
                        return true;
                    }
                    if let Some((SlotPlace::Menu, i)) = self.delete_confirm.take() {
                        // The "Delete?" button deletes; any other click just closes it.
                        if inside(slot_confirm(self.menu_thumb(i), row_h)) {
                            if let Some(g) = self.session.as_ref().map(|s| s.game.clone()) {
                                if let Some(msg) = self.delete_snapshot(&g, i) {
                                    self.show_toast(msg);
                                }
                            }
                        }
                        self.redraw = true;
                        return true;
                    }
                    if self.snap_menu.is_none() {
                        if let Some(s) = speed_at(&self.game_speed_buttons, x, y) {
                            self.choose_speed(s);
                            return true;
                        }
                        if let Some(i) = self.play_buttons.iter().position(|&r| inside(r)) {
                            // Each button's own mode, or back to normal from it.
                            let mode = [Play::Paused, Play::Fast][i];
                            self.set_play(if self.play == mode { Play::Normal } else { mode });
                            return true;
                        }
                    }
                    let v = self.volume_track;
                    let grip = self.layout().0 / 3;
                    if self.snap_menu.is_none() && x >= v.left - grip && x < v.right + grip && y >= v.top && y < v.bottom {
                        self.dragging = Some(Drag::Volume);
                        self.set_volume_at(x);
                        unsafe { SetCapture(self.hwnd) };
                        return true;
                    }
                    if inside(self.controls_button()) {
                        self.toggle_controls_menu();
                        return true;
                    }
                    if inside(self.profiles_button()) {
                        self.profile_menu();
                        return true;
                    }
                    if inside(restart) {
                        self.restart_game();
                        return true;
                    }
                    if let Some(i) = self.snap_menu.as_ref().and_then(|m| (0..SLOTS).find(|&i| m.slots[i].is_some() && inside(slot_cross(self.menu_thumb(i), row_h)))) {
                        self.delete_confirm = Some((SlotPlace::Menu, i));
                        self.redraw = true;
                        return true;
                    }
                    if let Some(menu) = &self.snap_menu {
                        let (panel, rows, _, _) = self.snap_menu_layout();
                        if let Some(i) = rows.iter().position(|&r| inside(r)) {
                            if menu.save {
                                self.save_snapshot(i);
                            } else if menu.slots[i].is_some() {
                                self.load_snapshot(i);
                            } else {
                                return true; // an empty slot: nothing to load
                            }
                            self.close_snap_menu();
                            return true;
                        }
                        if inside(panel) {
                            return true;
                        }
                    }
                    if inside(save) || inside(load) {
                        let want_save = inside(save);
                        if self.snap_menu.as_ref().is_some_and(|m| m.save == want_save) {
                            self.close_snap_menu();
                        } else {
                            self.open_snap_menu(want_save);
                        }
                        return true;
                    }
                    if self.snap_menu.is_some() {
                        // A click anywhere else just closes the menu.
                        self.close_snap_menu();
                        return true;
                    }
                    if inside(close) {
                        return false;
                    }
                    if inside(window) {
                        self.hover = Hover::None;
                        self.set_windowed(!self.cfg.windowed);
                        // The mouse stays let go; the buttons stay up in either mode.
                    }
                    if inside(back) {
                        // As F12: back to the list.
                        self.hover = Hover::None;
                        self.leave_game();
                        self.redraw = true;
                    }
                } else if self.session.is_none() {
                    let (row_h, top, rows) = self.layout();
                    let cb = self.checkbox;
                    let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                    // A slot's "Delete?" button: deletes; any other click just closes it.
                    let confirm = self.delete_confirm.take();
                    if let Some((SlotPlace::Continue, _)) = confirm {
                        if inside(self.continue_button) {
                            self.delete_place();
                        }
                        self.hover = Hover::None;
                        self.redraw = true;
                        return true;
                    }
                    if let Some((SlotPlace::List, i)) = confirm {
                        if let (Some(b), Some(g)) = (self.launch_slot_boxes(), self.launcher.current().cloned()) {
                            if inside(slot_confirm(b[i], row_h)) {
                                self.launcher.status = self.delete_snapshot(&g, i).unwrap_or_default();
                            }
                        }
                        self.redraw = true;
                        return true;
                    }
                    // The Paths menu: its button opens and closes it; while it's open a click
                    // on one of its buttons or bins does that, and anywhere else closes it.
                    if inside(self.paths_button) {
                        self.paths_open = !self.paths_open;
                        self.redraw = true;
                        return true;
                    }
                    if self.paths_open {
                        if let Some(i) = self.folder_clear.iter().position(|&r| inside(r)) {
                            self.clear_folder(i);
                        } else if inside(self.kick_button) {
                            self.choose_roms();
                        } else if inside(self.whdload_button) {
                            self.choose_whdload();
                        } else if inside(self.games_button) {
                            self.choose_games();
                        } else if inside(self.floppies_button) {
                            self.choose_floppies();
                        } else if !inside(self.paths_panel(client_size(self.hwnd).0)) {
                            self.paths_open = false;
                            self.swallow_double = true;
                        }
                        self.redraw = true;
                        return true;
                    }
                    // The ReadMe and Manual buttons open (or close) theirs; while one is open,
                    // a click on it pages through it and a click anywhere else closes it.
                    for (k, doc) in [Doc::ReadMe, Doc::Manual].into_iter().enumerate() {
                        if inside(self.doc_buttons[k]) {
                            self.toggle_doc(doc);
                            return true;
                        }
                    }
                    if let Some(p) = self.doc_panel.as_mut() {
                        if inside(p.rect) {
                            let t = p.track;
                            let th = p.thumb;
                            if x >= t.left - row_h / 4 && x < t.right + row_h / 4 && y >= th.top && y < th.bottom {
                                self.dragging = Some(Drag::Doc(y - th.top));
                                unsafe { SetCapture(self.hwnd) };
                            } else if x >= t.left - row_h / 4 && x < t.right + row_h / 4 && y >= t.top && y < t.bottom {
                                // Above the thumb's middle a page back, below it a page on.
                                let at = (y - t.top) as f64 / (t.bottom - t.top).max(1) as f64;
                                let mid = (p.first as f64 + p.shown as f64 / 2.0) / p.lines.len().max(1) as f64;
                                let by = p.shown as isize;
                                p.scroll(if at < mid { -by } else { by });
                            }
                        } else {
                            self.doc_panel = None;
                            // The second click of a double click doesn't then reach the list.
                            self.swallow_double = true;
                        }
                        self.redraw = true;
                        return true;
                    }
                    if std::mem::take(&mut self.swallow_double) && double {
                        return true;
                    }
                    if inside(self.close_button) {
                        return false;
                    }
                    if inside(self.window_button) {
                        self.set_windowed(!self.cfg.windowed);
                        return true;
                    }
                    if inside(self.controls_button()) {
                        self.toggle_controls_menu();
                        return true;
                    }
                    if inside(self.profiles_button()) {
                        self.profile_menu();
                        return true;
                    }
                    if inside(self.refresh_button) {
                        self.refresh_folders();
                        return true;
                    }
                    if inside(self.search_clear) {
                        self.set_search("");
                        return true;
                    }
                    if inside(self.search_box) {
                        return true; // typing goes there already
                    }
                    if let Some(b) = self.launch_slot_boxes().filter(|_| !self.launch_slot_rects.is_empty()) {
                        let saved = |i: usize| self.launch_slots.as_ref().is_some_and(|(_, s)| s.get(i).is_some_and(Option::is_some));
                        if let Some(i) = (0..SLOTS).find(|&i| saved(i) && inside(slot_cross(b[i], row_h))) {
                            self.delete_confirm = Some((SlotPlace::List, i));
                            self.redraw = true;
                            return true;
                        }
                    }
                    if let Some(i) = self.launch_slot_rects.iter().position(|&r| inside(r)) {
                        self.hover = Hover::None;
                        self.start_from_slot(i);
                        return true;
                    }
                    let (sl, sr, st, slen) = self.scroll_track();
                    let v = self.volume_track;
                    let in_volume = x >= v.left - row_h / 3 && x < v.right + row_h / 3 && y >= v.top && y < v.bottom;
                    let in_bar = x >= sl - row_h / 2 && x < sr + row_h / 2 && y >= st && y < st + slen;
                    if let (true, Some((pos, thumb))) = (in_bar, self.launcher.thumb(rows, slen)) {
                        let off = y - st;
                        if off < pos {
                            self.launcher.scroll(-(rows as isize), rows);
                        } else if off >= pos + thumb {
                            self.launcher.scroll(rows as isize, rows);
                        } else {
                            self.dragging = Some(Drag::Scroll(off - pos));
                            unsafe { SetCapture(self.hwnd) };
                        }
                        self.redraw = true;
                    } else if in_volume {
                        self.dragging = Some(Drag::Volume);
                        self.set_volume_at(x);
                        unsafe { SetCapture(self.hwnd) };
                    } else if x >= cb.left && x < cb.right && y >= cb.top && y < cb.bottom {
                        self.cfg.whdload_options = !self.cfg.whdload_options;
                        self.cfg.save(&self.exe_dir).ok();
                        self.redraw = true;
                    } else if inside(self.continue_box) {
                        self.cfg.allow_continue = !self.cfg.allow_continue;
                        self.cfg.save(&self.exe_dir).ok();
                        self.redraw = true;
                    } else if let Some(s) = speed_at(&self.speed_buttons, x, y) {
                        self.choose_speed(s);
                    } else if inside(self.continue_button) {
                        self.hover = Hover::None;
                        self.continue_game();
                    } else if inside(self.continue_cross) {
                        self.delete_confirm = Some((SlotPlace::Continue, 0));
                        self.redraw = true;
                    } else if inside(self.load_button) {
                        // As a double click on the game: its programs offered first if
                        // its folder has more than one.
                        self.start_game();
                    } else if y >= top && y < top + rows as i32 * row_h {
                        let line = ((y - top) / row_h) as usize;
                        let (gl, gr, cw) = self.grid();
                        let vcol = if x >= gl && x < gr { ((x - gl) / cw) as usize } else { usize::MAX };
                        match self.launcher.hit(line, vcol) {
                            // Its star: a favourite, or no longer one. (Not twice for a double
                            // click, whose second half may land on another game.)
                            Hit::Game(i) if self.over_star(x) => {
                                if !double {
                                    self.launcher.toggle_favourite(i, rows);
                                    self.cfg.favourites = self.launcher.favourites.clone();
                                    self.cfg.save(&self.exe_dir).ok();
                                    self.rehover_list();
                                    self.redraw = true;
                                }
                            }
                            Hit::Game(i) => {
                                self.launcher.selected = i;
                                self.launcher.scroll_into_view(rows);
                                self.redraw = true;
                                if double {
                                    self.start_game();
                                }
                            }
                            Hit::Shelf(c) if self.over_heading_x(x) => self.shelf_menu(x, self.line_at(y).unwrap_or(0), c),
                            Hit::Shelf(_) => {}
                            Hit::HBar(sh) => {
                                let (tl, _, tlen, _) = self.hbar_track(0);
                                if let Some((pos, thumb)) = self.launcher.hthumb(sh, tlen) {
                                    let off = x - tl;
                                    if off < pos {
                                        self.launcher.hscroll(sh, -(crate::launcher::FULL_COLS as isize));
                                    } else if off >= pos + thumb {
                                        self.launcher.hscroll(sh, crate::launcher::FULL_COLS as isize);
                                    } else {
                                        self.dragging = Some(Drag::HScroll(sh, off - pos));
                                        unsafe { SetCapture(self.hwnd) };
                                    }
                                    self.redraw = true;
                                }
                            }
                            Hit::Nothing => {}
                        }
                    }
                }
            }
        }
        true
    }

    /// "Kickstart folder" button: choose the ROMs folder and load what's in it.
    fn choose_roms(&mut self) {
        // Not chosen yet: start beside the games folder, which is usually a neighbour.
        let start = self.dialog_start(self.cfg.roms.as_deref());
        if let Some(dir) = pick_folder(self.hwnd, "Folder with your Kickstart ROMs (subfolders are searched too)", start.as_deref()) {
            // Taken whatever is in it: anything missing shows in red beside the button.
            self.roms = config::find_roms(&dir).ok();
            self.kick_missing = config::missing_in(Some(&dir), self.roms.as_ref());
            self.launcher.status.clear();
            self.cfg.last_folder = Some(dir.clone());
            self.cfg.roms = Some(dir);
            self.cfg.cleared.retain(|c| c != "roms");
            self.cfg.save(&self.exe_dir).ok();
        }
        self.after_dialog();
    }

    /// The search typed so far: the list shows the games that match it.
    fn set_search(&mut self, q: &str) {
        let rows = self.rows();
        self.launcher.set_query(q, rows);
        self.launch_slots = None;
        self.doc_panel = None;
        self.redraw = true;
    }

    /// "WHDLoad folder" button: choose the folder with the user's WHDLoad (the archive
    /// from whdload.de unpacked: its C/WHDLoad is what's run).
    fn choose_whdload(&mut self) {
        // Not chosen yet: start beside the Kickstart folder, which is usually a neighbour.
        let start = self.dialog_start(self.cfg.whdload.as_deref());
        if let Some(dir) = pick_folder(self.hwnd, "Folder with WHDLoad from whdload.de (subfolders are searched too)", start.as_deref()) {
            // Taken whatever is in it: if WHDLoad is missing, that shows in red beside it.
            self.whdloads = machine::whdload::find_whdload(&dir);
            self.launcher.status.clear();
            self.cfg.last_folder = Some(dir.clone());
            self.cfg.whdload = Some(dir);
            self.cfg.cleared.retain(|c| c != "whdload");
            self.cfg.save(&self.exe_dir).ok();
        }
        self.after_dialog();
    }

    /// Refresh button: look through the Kickstart, WHDLoad and games folders again, for
    /// files added, removed or renamed since they were chosen.
    fn refresh_folders(&mut self) {
        if let Some(dir) = self.cfg.roms.clone() {
            self.roms = config::find_roms(&dir).ok();
            self.kick_missing = config::missing_in(Some(&dir), self.roms.as_ref());
        }
        if let Some(dir) = self.cfg.whdload.clone() {
            self.whdloads = machine::whdload::find_whdload(&dir);
        }
        self.launcher = Launcher::with_favourites(list_games(self.games_dir.as_deref(), self.floppies_dir.as_deref()), &self.cfg.favourites);
        self.launcher.status.clear();
        self.doc_files = None; // a ReadMe or Manual may have come or gone
        self.redraw = true;
    }

    /// "Games folder" button: choose the games folder and list what's in it.
    fn choose_games(&mut self) {
        // Not chosen yet: start beside the Kickstart folder, which is usually a neighbour.
        let start = self.dialog_start(self.cfg.games.as_deref());
        if let Some(dir) = pick_folder(self.hwnd, "Folder with your WHDLoad games (subfolders are searched too)", start.as_deref()) {
            self.games_dir = Some(dir.clone());
            self.launcher = Launcher::with_favourites(list_games(self.games_dir.as_deref(), self.floppies_dir.as_deref()), &self.cfg.favourites);
            self.cfg.last_folder = Some(dir.clone());
            self.cfg.games = Some(dir);
            self.cfg.cleared.retain(|c| c != "games");
            self.cfg.save(&self.exe_dir).ok();
        }
        self.after_dialog();
    }

    /// "Floppies folder" button: choose the folder of games on floppy disk images (a
    /// folder of .adf or .zip files per game) and list them with the others.
    fn choose_floppies(&mut self) {
        // Not chosen yet: start beside the games folder, which is usually a neighbour.
        let start = self.dialog_start(self.cfg.floppies.as_deref());
        if let Some(dir) = pick_folder(self.hwnd, "Folder with your floppy games: a folder of .adf or .zip disk images per game", start.as_deref()) {
            self.floppies_dir = Some(dir.clone());
            self.launcher = Launcher::with_favourites(list_games(self.games_dir.as_deref(), self.floppies_dir.as_deref()), &self.cfg.favourites);
            self.cfg.last_folder = Some(dir.clone());
            self.cfg.floppies = Some(dir);
            self.cfg.cleared.retain(|c| c != "floppies");
            self.cfg.save(&self.exe_dir).ok();
        }
        self.after_dialog();
    }

    /// Whether the games can run: the ROMs all there, a games folder chosen, and WHDLoad
    /// found if it's for WHDLoad games. Until then the Paths button is red (and its menu
    /// opens by itself at start).
    fn paths_ready(&self) -> bool {
        self.kick_missing.is_empty() && (self.games_dir.is_some() || self.floppies_dir.is_some()) && (self.games_dir.is_none() || !self.whdloads.is_empty())
    }

    /// The open Paths menu's panel: under the header, three quarters of the list's
    /// width, centred.
    fn paths_panel(&self, w: i32) -> RECT {
        let row_h = self.layout().0;
        let margin = side_margin(w, row_h);
        let top = header_bar(row_h).0 + row_h / 4;
        let rows = row_h * (3 * FOLDER_STEP + 8) / 8;
        let half = (w - 2 * margin + 2 * (row_h / 3)) * 3 / 8;
        RECT { left: w / 2 - half, top, right: w / 2 + half, bottom: top + rows + 2 * (row_h / 3) }
    }

    /// A folder's bin: forget the folder (0 ROM, 1 WHDLoad, 2 WHDLoad games, 3 floppy
    /// games), as if never chosen.
    fn clear_folder(&mut self, i: usize) {
        match i {
            0 => {
                self.cfg.roms = None;
                self.roms = None;
                self.kick_missing = config::missing_in(None, None);
            }
            1 => {
                self.cfg.whdload = None;
                self.whdloads = Vec::new();
            }
            2 => {
                self.cfg.games = None;
                self.games_dir = None;
            }
            _ => {
                self.cfg.floppies = None;
                self.floppies_dir = None;
            }
        }
        // Not looked for beside the program again until a folder is chosen.
        let name = ["roms", "whdload", "games", "floppies"][i.min(3)].to_string();
        if !self.cfg.cleared.contains(&name) {
            self.cfg.cleared.push(name);
        }
        if i >= 2 {
            self.launcher = Launcher::with_favourites(list_games(self.games_dir.as_deref(), self.floppies_dir.as_deref()), &self.cfg.favourites);
            self.launch_slots = None;
            self.doc_panel = None;
        }
        self.launcher.status.clear();
        self.cfg.save(&self.exe_dir).ok();
        self.folder_clear = [RECT::default(); 4];
        self.hover = Hover::None;
        self.redraw = true;
    }

    /// Where a path button's dialog opens: its own folder; else the folder above the
    /// one last picked with any of them (another path is usually its neighbour); else
    /// (the first choice) This PC. A folder that has gone opens at the nearest one above
    /// it that's still there.
    fn dialog_start(&self, own: Option<&Path>) -> Option<PathBuf> {
        let existing = |p: Option<&Path>| p.and_then(|p| p.ancestors().find(|a| a.is_dir()).map(Path::to_path_buf));
        let above_last = self.cfg.last_folder.as_deref().map(|l| l.parent().unwrap_or(l));
        existing(own).or_else(|| existing(above_last))
    }

    fn after_dialog(&mut self) {
        // Clicks and keys meant for the dialog may have reached the window too.
        EVENTS.with(|q| q.borrow_mut().clear());
        self.dragging = None;
        self.redraw = true;
        self.clear_borders = true;
    }

    fn set_volume_at(&mut self, x: i32) {
        let t = self.volume_track;
        let w = (t.right - t.left).max(1);
        let v = ((x - t.left) * 100 + w / 2) / w;
        self.cfg.volume = v.clamp(0, 100) as u8;
        self.redraw = true;
    }

    fn mouse_state(&self) -> (bool, bool) {
        MOUSE.with(Cell::get)
    }

    fn set_mouse_state(&mut self, left: bool, right: bool) {
        MOUSE.with(|m| m.set((left, right)));
        if let Some(s) = self.session.as_mut() {
            s.mouse_buttons(left, right);
        }
    }

    /// The open ReadMe or Manual: a panel over the list and nothing else, from the list's
    /// bottom up (all of it, for a long one), with a point down to its button. At most half
    /// the window wide, its text wrapped to fit.
    unsafe fn draw_doc_panel(&mut self, dc: HDC, margin: i32) {
        let (w, _) = client_size(self.hwnd);
        let (row_h, list_top, rows) = self.layout();
        let k = |d: Doc| if d == Doc::ReadMe { 0 } else { 1 };
        let Some(button) = self.doc_panel.as_ref().map(|p| self.doc_buttons[k(p.doc)]) else { return };
        if button.right <= button.left {
            self.doc_panel = None; // its button has gone (another game)
            return;
        }
        let dragging = matches!(self.dragging, Some(Drag::Doc(_)));
        let hover_bar = self.hover == Hover::DocScroll;
        let Some(panel) = self.doc_panel.as_mut() else { return };
        let mono_face = wide("Consolas");
        let mono_font = |h: i32| CreateFontW(h, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 49, mono_face.as_ptr());
        let mut mono_h = row_h * 5 / 8;
        let mut mono = mono_font(mono_h);
        let face = wide("Segoe UI");
        let head = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let small = CreateFontW(row_h * 5 / 8, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old = SelectObject(dc, mono);
        let mut sz = SIZE::default();
        let m: Vec<u16> = "M".encode_utf16().collect();
        GetTextExtentPoint32W(dc, m.as_ptr(), 1, &mut sz);
        let pad = row_h / 2;
        let bar = (row_h / 4).max(5);
        // The widest it gets, and how much text fits across that (beside a scroll bar).
        let widest = (w / 2).min(w - 2 * margin);
        let across = widest - 2 * pad - bar - pad / 2;
        // Many were laid out for an Amiga screen's 80 columns, drawings and all: a slightly
        // smaller font if that gets them in.
        while across / sz.cx.max(1) < 80 && mono_h > row_h * 9 / 16 {
            mono_h -= 1;
            let smaller = mono_font(mono_h);
            SelectObject(dc, smaller);
            DeleteObject(mono);
            mono = smaller;
            GetTextExtentPoint32W(dc, m.as_ptr(), 1, &mut sz);
        }
        let (cw, line_h) = (sz.cx.max(1), sz.cy.max(1) * 11 / 10);
        let cols = (across / cw).max(1) as usize;
        if cols != panel.cols {
            // (In a window of another size, about the same place in it stays in view.)
            let at = panel.first as f64 / panel.lines.len().max(1) as f64;
            panel.lines = docs::wrap(&panel.text, cols);
            panel.first = (at * panel.lines.len() as f64).round() as usize;
            panel.cols = cols;
        }
        let longest = panel.lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as i32;
        let head_h = row_h;
        // (The border goes outside these.)
        let t = border_width(row_h);
        let bottom = list_top + rows as i32 * row_h - t;
        let top_limit = list_top + t;
        let room = ((bottom - top_limit - head_h - 2 * pad) / line_h).max(1) as usize;
        let shown = panel.lines.len().min(room);
        panel.shown = shown;
        panel.scroll(0);
        let scrolls = panel.lines.len() > shown;
        let pw = (longest * cw + 2 * pad + if scrolls { bar + pad / 2 } else { 0 }).max(row_h * 16).min(widest);
        // (A long one takes the whole list, not just what its whole lines fill.)
        let ph = if scrolls { bottom - top_limit } else { head_h + shown as i32 * line_h + 2 * pad };
        // Under its button where it fits, else as far left as it must go.
        let left = (button.left - row_h).min(w - margin - pw).max(margin);
        let rect = RECT { left, top: bottom - ph, right: left + pw, bottom };
        let border = CreateSolidBrush(BORDER);
        let fill = CreateSolidBrush(rgb(0x18, 0x24, 0x44));
        FillRect(dc, &RECT { left: rect.left - t, top: rect.top - t, right: rect.right + t, bottom: rect.bottom + t }, border);
        FillRect(dc, &rect, fill);
        // The point down to the button.
        let cx = (button.left + button.right) / 2;
        let tip = row_h / 4;
        for i in 0..tip {
            let half = tip - i;
            FillRect(dc, &RECT { left: cx - half, top: rect.bottom + t + i, right: cx + half, bottom: rect.bottom + t + i + 1 }, border);
        }
        // The heading, with how to scroll when there's more.
        SelectObject(dc, head);
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        let draw = |x: i32, y: i32, s: &str, clip: &RECT| {
            let v: Vec<u16> = s.encode_utf16().collect();
            ExtTextOutW(dc, x, y, ETO_CLIPPED, clip, v.as_ptr(), v.len() as u32, null());
        };
        let width = |s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            sz.cx
        };
        draw(rect.left + pad, rect.top + pad * 2 / 3, panel.doc.name(), &rect);
        if scrolls {
            SelectObject(dc, small);
            SetTextColor(dc, rgb(0x80, 0x90, 0xB0));
            let hint = format!("Lines {}\u{2013}{} of {}  \u{2022}  Scroll: mouse wheel", panel.first + 1, panel.first + shown, panel.lines.len());
            draw(rect.right - pad - width(&hint), rect.top + pad * 2 / 3 + row_h / 16, &hint, &rect);
        }
        // The text.
        SelectObject(dc, mono);
        SetTextColor(dc, rgb(0xE0, 0xE8, 0xF8));
        let text_top = rect.top + pad + head_h;
        let clip = RECT { left: rect.left + pad / 2, top: text_top, right: rect.right - pad / 2 - if scrolls { bar + pad / 2 } else { 0 }, bottom: rect.bottom - pad / 2 };
        for (i, l) in panel.lines.iter().skip(panel.first).take(shown).enumerate() {
            draw(rect.left + pad, text_top + i as i32 * line_h, l, &clip);
        }
        // Scroll bar.
        panel.track = RECT::default();
        if scrolls {
            let track = RECT { left: rect.right - pad / 2 - bar, top: text_top, right: rect.right - pad / 2, bottom: text_top + shown as i32 * line_h };
            let tb = CreateSolidBrush(rgb(0x20, 0x2C, 0x48));
            let kb = CreateSolidBrush(if dragging {
                rgb(0xFF, 0xB0, 0x40)
            } else if hover_bar {
                rgb(0x40, 0x78, 0xD0)
            } else {
                rgb(0x30, 0x60, 0xB0)
            });
            FillRect(dc, &track, tb);
            let len = track.bottom - track.top;
            let n = panel.lines.len() as i32;
            let thumb = (len * shown as i32 / n).max(bar * 2).min(len);
            let pos = (len - thumb) * panel.first as i32 / (n - shown as i32).max(1);
            panel.thumb = RECT { left: track.left, top: track.top + pos, right: track.right, bottom: track.top + pos + thumb };
            FillRect(dc, &panel.thumb, kb);
            DeleteObject(tb);
            DeleteObject(kb);
            panel.track = track;
        }
        panel.rect = rect;
        SelectObject(dc, old);
        for o in [mono, head, small, border, fill] {
            DeleteObject(o);
        }
    }

    /// Opens the selected game's ReadMe or Manual over the list, or closes it if it's the
    /// one already open.
    fn toggle_doc(&mut self, doc: Doc) {
        if self.doc_panel.as_ref().is_some_and(|p| p.doc == doc) {
            self.doc_panel = None;
        } else {
            let k = if doc == Doc::ReadMe { 0 } else { 1 };
            let path = self.doc_files.as_ref().and_then(|(_, f)| f[k].clone());
            self.doc_panel = path.map(|p| DocPanel { doc, text: docs::load(&p, doc), lines: Vec::new(), cols: 0, first: 0, rect: RECT::default(), track: RECT::default(), thumb: RECT::default(), shown: 1 });
        }
        self.redraw = true;
    }

    fn draw_launcher(&mut self) {
        self.redraw = false;
        let (w, h) = client_size(self.hwnd);
        let (row_h, top, rows) = self.layout();
        unsafe {
            let wdc = GetDC(self.hwnd);
            let dc = CreateCompatibleDC(wdc);
            let bmp = CreateCompatibleBitmap(wdc, w, h);
            let old_bmp = SelectObject(dc, bmp);
            let bg = CreateSolidBrush(rgb(0x10, 0x18, 0x30));
            let sel = CreateSolidBrush(rgb(0x30, 0x60, 0xB0));
            let accent = CreateSolidBrush(rgb(0xFF, 0xB0, 0x40));
            let accent_lit = CreateSolidBrush(rgb(0xFF, 0xE6, 0xB0));
            let heading_bg = CreateSolidBrush(rgb(0x22, 0x30, 0x58));
            // Lit under the mouse: scroll bar thumbs, a lighter blue.
            let sel_lit = CreateSolidBrush(rgb(0x40, 0x78, 0xD0));
            // The game under the mouse, worked out afresh (the list may have scrolled
            // under a still mouse).
            let hover_game = match (self.hover, self.list_hover(self.mouse_pos.0, self.mouse_pos.1)) {
                (Hover::Game(_) | Hover::Star(_), Hover::Game(i) | Hover::Star(i)) => Some(i),
                _ => None,
            };
            let white = CreateSolidBrush(rgb(0xE0, 0xE8, 0xF8));
            FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, bg);
            // The header: a bar like the footer, with a line along its bottom.
            let (bar_h, bar_top) = header_bar(row_h);
            fill_colour(dc, &RECT { left: 0, top: 0, right: w, bottom: bar_h }, FOOTER_BG);
            fill_colour(dc, &RECT { left: 0, top: bar_h, right: w, bottom: bar_h + border_width(row_h) }, BORDER);
            let face = wide("Segoe UI");
            let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let bold = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let big = CreateFontW(row_h * 6 / 5, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let old_font = SelectObject(dc, big);
            SetBkMode(dc, TRANSPARENT);
            let text = |x: i32, y: i32, s: &str| -> i32 {
                let v: Vec<u16> = s.encode_utf16().collect();
                TextOutW(dc, x, y, v.as_ptr(), v.len() as i32);
                let mut sz = SIZE::default();
                GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                sz.cx
            };
            let margin = side_margin(w, row_h);
            SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
            let all = self.launcher.all.len();
            // (Out of a search the favourites are listed twice.)
            let n = if self.launcher.searching() { self.launcher.games.len() } else { all };
            let count = if self.launcher.searching() {
                format!("{n} of {all} game{}", if all == 1 { "" } else { "s" })
            } else {
                format!("{n} game{}", if n == 1 { "" } else { "s" })
            };
            // Every game listed: WHDLoad ones and floppy ones alike.
            let title = |count: &str| format!("Bootblock  \u{2022}  {count}");
            let tw = text(margin, bar_top, &title(&count));
            // After the count: the Paths menu's button, then close beside it the Refresh
            // button (look through the folders again). They stay put as the count changes,
            // clear of the widest one (only thousands of games push them along).
            let widest: Vec<u16> = title("999 of 999 games").encode_utf16().collect();
            let mut room = SIZE::default();
            GetTextExtentPoint32W(dc, widest.as_ptr(), widest.len() as i32, &mut room);
            let tw = tw.max(room.cx);
            {
                let bsz = row_h * 6 / 5;
                let p = RECT { left: margin + tw + row_h / 2, top: bar_top, right: margin + tw + row_h / 2 + row_h * 3, bottom: bar_top + bsz };
                let r = RECT { left: p.right + row_h / 4, top: bar_top, right: p.right + row_h / 4 + bsz, bottom: bar_top + bsz };
                let bg = if self.hover == Hover::Refresh { 0x30_60B0 } else { 0x28_3C68 };
                let pixels = refresh_icon(bsz, 0xFF_FFFF, bg);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bsz,
                        biHeight: -bsz,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    bmiColors: [0],
                };
                StretchDIBits(dc, r.left, r.top, bsz, bsz, 0, 0, bsz, bsz, pixels.as_ptr().cast(), &bmi, DIB_RGB_COLORS, SRCCOPY);
                draw_border(dc, &r, row_h, BORDER);
                self.refresh_button = r;
                // The Paths button: "Paths" and a down arrow, in red while something the
                // games need is missing.
                let fill = CreateSolidBrush(if self.hover == Hover::Paths || self.paths_open { rgb(0x30, 0x60, 0xB0) } else { rgb(0x28, 0x3C, 0x68) });
                FillRect(dc, &p, fill);
                DeleteObject(fill);
                draw_border(dc, &p, row_h, BORDER);
                SelectObject(dc, font);
                let label: Vec<u16> = "Paths".encode_utf16().collect();
                let mut sz = SIZE::default();
                GetTextExtentPoint32W(dc, label.as_ptr(), label.len() as i32, &mut sz);
                let arrow = row_h / 3;
                let total = sz.cx + row_h / 3 + arrow;
                let lx = p.left + (p.right - p.left - total) / 2;
                let ready = self.paths_ready();
                SetTextColor(dc, if ready { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0xFF, 0x60, 0x60) });
                TextOutW(dc, lx, p.top + (p.bottom - p.top - sz.cy) / 2, label.as_ptr(), label.len() as i32);
                // The arrow: rows narrowing to a point (pointing up while open).
                let ink = CreateSolidBrush(if ready { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0xFF, 0x60, 0x60) });
                let (ax, ah) = (lx + sz.cx + row_h / 3, arrow / 2 + 1);
                let ay = (p.top + p.bottom) / 2 - ah / 2;
                for k in 0..ah {
                    let row = if self.paths_open { ah - 1 - k } else { k };
                    let inset = arrow * row / (2 * ah);
                    FillRect(dc, &RECT { left: ax + inset, top: ay + k, right: ax + arrow - inset, bottom: ay + k + 1 }, ink);
                }
                DeleteObject(ink);
                SelectObject(dc, big);
                self.paths_button = p;
            }

            // About (question mark), window and close (cross) buttons, top right, with the
            // volume slider to their left.
            let [help, window, close] = self.top_buttons();
            self.draw_volume(dc, help, false);
            let red = CreateSolidBrush(rgb(0xC0, 0x30, 0x30));
            let button_bg = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
            FillRect(dc, &close, if self.hover == Hover::Close { red } else { button_bg });
            FillRect(dc, &help, if self.hover == Hover::Help { sel } else { button_bg });
            FillRect(dc, &window, if self.hover == Hover::Window { sel } else { button_bg });
            let controls = self.controls_button();
            FillRect(dc, &controls, if self.hover == Hover::Controls || self.controls_menu.is_some() { sel } else { button_bg });
            for r in [&close, &help, &window, &controls] {
                draw_border(dc, r, row_h, BORDER);
            }
            draw_joystick_icon(dc, &controls, white);
            self.draw_profiles_button(dc);
            DeleteObject(red);
            DeleteObject(button_bg);
            SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
            let centre = |r: &RECT, s: &str| {
                let v: Vec<u16> = s.encode_utf16().collect();
                let mut sz = SIZE::default();
                GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                TextOutW(dc, r.left + (r.right - r.left - sz.cx) / 2, r.top + (r.bottom - r.top - sz.cy) / 2, v.as_ptr(), v.len() as i32);
            };
            draw_cross(dc, &close, white);
            // The question mark's painted shape centred on the button, like the cross
            // (centring its text box would put it low: the box leaves room below the line).
            let mut gm = GLYPHMETRICS::default();
            if GetGlyphOutlineW(dc, '?' as u32, GGO_METRICS, &mut gm, 0, null_mut(), &MAT2_IDENTITY) != GDI_ERROR && gm.black_box_y > 0 {
                let (hx, hy) = ((help.left + help.right) / 2, (help.top + help.bottom) / 2);
                let x = hx - gm.origin.x - gm.black_box_x as i32 / 2;
                let baseline = hy + gm.origin.y - gm.black_box_y as i32 / 2;
                let q: Vec<u16> = "?".encode_utf16().collect();
                SetTextAlign(dc, TA_BASELINE);
                TextOutW(dc, x, baseline, q.as_ptr(), 1);
                SetTextAlign(dc, TA_TOP);
            } else {
                centre(&help, "?");
            }
            draw_window_icon(dc, &window, self.cfg.windowed, white);
            self.close_button = close;
            self.help_button = help;
            self.window_button = window;


            SelectObject(dc, font);
            let width_of = |s: &str| -> i32 {
                let v: Vec<u16> = s.encode_utf16().collect();
                let mut sz = SIZE::default();
                GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                sz.cx
            };
            // The speed, for every game; then the tick boxes; and the search box at the right.
            let cy = row_h * HEADER_ROW / 8;
            const WHDLOAD_OPTIONS: &str = "Show WHDLoad options";
            const ALLOW_CONTINUE: &str = "Allow game continue";
            let bs = row_h / 2;
            let box_w = |label: &str| bs + row_h / 3 + width_of(label);
            let boxes = [box_w(WHDLOAD_OPTIONS), box_w(ALLOW_CONTINUE)];
            let (gap, search_w) = options_row(w - 2 * margin, row_h, boxes[0] + boxes[1]);
            {
                let lit = match self.hover {
                    Hover::Speed(s) => Some(s),
                    _ => None,
                };
                let right = w - margin - search_w - 3 * gap - boxes[0] - boxes[1];
                let place = SpeedRow::Header { left: margin, top: cy, right };
                self.speed_buttons = draw_speed_row(dc, place, row_h, self.cfg.speed, lit);
                SelectObject(dc, font);
            }
            let tick_box = |x: i32, label: &str, on: bool, lit: bool| {
                let by = cy + (row_h - bs) / 2;
                FillRect(dc, &RECT { left: x, top: by, right: x + bs, bottom: by + bs }, white);
                let inset = (bs / 8).max(2);
                FillRect(dc, &RECT { left: x + inset, top: by + inset, right: x + bs - inset, bottom: by + bs - inset }, if lit { heading_bg } else { bg });
                if on {
                    let i2 = inset * 2;
                    FillRect(dc, &RECT { left: x + i2, top: by + i2, right: x + bs - i2, bottom: by + bs - i2 }, accent);
                }
                SetTextColor(dc, if lit { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0xC0, 0xC8, 0xE0) });
                let tw = text(x + bs + row_h / 3, cy + row_h / 8, label);
                RECT { left: x - 4, top: cy, right: x + bs + row_h / 3 + tw, bottom: cy + row_h }
            };
            let x = self.speed_buttons[2].right + border_width(row_h) + gap;
            self.checkbox = tick_box(x, WHDLOAD_OPTIONS, self.cfg.whdload_options, self.hover == Hover::Checkbox);
            self.continue_box = tick_box(x + boxes[0] + gap, ALLOW_CONTINUE, self.cfg.allow_continue, self.hover == Hover::ContinueBox);

            // The search box, right-aligned on the same row: a magnifying glass, then what's
            // been typed (with a caret) or a hint that typing searches; a cross clears it.
            {
                let bw = search_w;
                let r = RECT { left: w - margin - bw, top: cy, right: w - margin, bottom: cy + row_h };
                let searching = self.launcher.searching();
                fill_colour(dc, &r, rgb(0x18, 0x22, 0x40));
                draw_border(dc, &r, row_h, if searching { rgb(0xFF, 0xB0, 0x40) } else { BORDER });
                let icon = row_h * 2 / 3;
                let iy = cy + (row_h - icon) / 2;
                blit_pixels(dc, r.left + row_h / 4, iy, icon, &search_icon(icon, 0x90_A0C0, 0x18_2240));
                let tx = r.left + row_h / 4 + icon + row_h / 4;
                let cross = row_h * 3 / 5;
                let room = r.right - row_h / 4 - cross - row_h / 4 - tx;
                let clip = RECT { left: tx, top: r.top, right: tx + room, bottom: r.bottom };
                let out = |x: i32, s: &str| {
                    let v: Vec<u16> = s.encode_utf16().collect();
                    ExtTextOutW(dc, x, cy + row_h / 8, ETO_CLIPPED, &clip, v.as_ptr(), v.len() as u32, null());
                };
                if searching {
                    // The end of a long search stays in view.
                    let q = &self.launcher.query;
                    let qw = width_of(q);
                    let x = if qw + 4 > room { tx + room - 4 - qw } else { tx };
                    SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
                    out(x, q);
                    let caret = x + qw + 1;
                    FillRect(dc, &RECT { left: caret, top: cy + row_h / 6, right: caret + 2, bottom: cy + row_h - row_h / 6 }, white);
                    // The clear cross.
                    let c = RECT { left: r.right - row_h / 4 - cross, top: cy + (row_h - cross) / 2, right: r.right - row_h / 4, bottom: cy + (row_h - cross) / 2 + cross };
                    // (The cross fills two fifths of the square it's drawn in.)
                    let ink = CreateSolidBrush(if self.hover == Hover::SearchClear { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0x90, 0xA0, 0xC0) });
                    let (mx, my) = ((c.left + c.right) / 2, (c.top + c.bottom) / 2);
                    draw_cross(dc, &RECT { left: mx - cross, top: my - cross, right: mx + cross, bottom: my + cross }, ink);
                    DeleteObject(ink);
                    self.search_clear = c;
                } else {
                    SetTextColor(dc, rgb(0x70, 0x80, 0xA0));
                    out(tx, "Type to search");
                    self.search_clear = RECT::default();
                }
                self.search_box = r;
            }

            // A letter heading: its letter and a rule across; lit up under the mouse,
            // since a click there opens the letter menu.
            let lit = self.heading_under_mouse();
            let heading = |y: i32, c: char, lit: bool| {
                if lit {
                    FillRect(dc, &RECT { left: margin - row_h / 4, top: y, right: w - margin, bottom: y + row_h }, heading_bg);
                }
                SelectObject(dc, bold);
                SetTextColor(dc, if lit { rgb(0xFF, 0xE6, 0xB0) } else { rgb(0xFF, 0xB0, 0x40) });
                let tw = if c == FAVOURITES {
                    let size = row_h * 3 / 5;
                    let (ink, under) = if lit { (0xFF_E6B0, 0x22_3058) } else { (0xFF_B040, 0x10_1830) };
                    blit_pixels(dc, margin, y + (row_h - size) / 2, size, &star_icon(size, ink, ink, under));
                    let tx = size + row_h / 5;
                    tx + text(margin + tx, y + row_h / 8, "Favourites")
                } else {
                    text(margin, y + row_h / 8, &c.to_string())
                };
                let ly = y + row_h / 2;
                FillRect(dc, &RECT { left: margin + tw + row_h / 2, top: ly, right: w - margin, bottom: ly + 2 }, if lit { accent_lit } else { accent });
                SelectObject(dc, font);
            };
            let first = self.launcher.first;
            for (line, row) in self.launcher.rows.iter().skip(first).take(rows).enumerate() {
                let y = top + line as i32 * row_h;
                match *row {
                    Row::Shelf(c) => heading(y, c, lit == Some(line)),
                    Row::Line { shelf, line } => {
                        // One line of the shelf's columns, from its first column in view;
                        // the last one in view is cut off at the right edge.
                        let g = self.launcher.groups[shelf];
                        let (gl, gr, cw) = self.grid();
                        let pad = row_h / 2;
                        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
                        for v in 0.. {
                            let x0 = gl + v * cw;
                            let Some(i) = g.game_at(g.offset + v as usize, line) else { break };
                            if x0 >= gr {
                                break;
                            }
                            let cell = RECT { left: x0, top: y, right: (x0 + cw - pad / 2).min(gr), bottom: y + row_h };
                            if i == self.launcher.selected {
                                FillRect(dc, &cell, sel);
                            } else if hover_game == Some(i) {
                                // Under the mouse: a faint bar with a blue edge, unlike the
                                // selected game's solid one.
                                FillRect(dc, &cell, heading_bg);
                                draw_border(dc, &cell, row_h, BORDER);
                            }
                            // The colour behind it.
                            let under = if i == self.launcher.selected {
                                0x30_60B0
                            } else if hover_game == Some(i) {
                                0x22_3058
                            } else {
                                0x10_1830
                            };
                            // At the end of its row a star: gold for a favourite, and an
                            // outline to make it one on the selected game and under the mouse.
                            let favourite = self.launcher.is_favourite(&self.launcher.games[i]);
                            let star = self.star_place(x0).filter(|_| favourite || i == self.launcher.selected || hover_game == Some(i));
                            let star_room = star.map_or(0, |(l, r)| r - l);
                            if let Some((l, r)) = star {
                                let size = row_h * 3 / 5;
                                let lit = hover_game == Some(i) && self.over_star(self.mouse_pos.0);
                                let (fill, edge) = match (favourite, lit) {
                                    (true, false) => (0xFF_B040, 0xFF_B040),
                                    (true, true) => (0xFF_E6B0, 0xFF_E6B0),
                                    (false, true) => (under, 0xFF_B040),
                                    (false, false) => (under, if i == self.launcher.selected { 0xFF_FFFF } else { 0xA8_B8D8 }),
                                };
                                blit_pixels(dc, l + (r - l - size) / 2, y + (row_h - size) / 2, size, &star_icon(size, fill, edge, under));
                            }
                            // A floppy game has a stack of disks after its title.
                            let floppy = !self.launcher.games[i].floppies.is_empty();
                            let icon = row_h * 4 / 5;
                            let icon_room = if floppy { icon + pad / 2 } else { 0 };
                            let label = fit_title(dc, self.launcher.games[i].title(), cw - pad - pad / 2 - icon_room - star_room);
                            let v16: Vec<u16> = label.encode_utf16().collect();
                            ExtTextOutW(dc, x0 + pad / 2, y + row_h / 8, ETO_CLIPPED, &cell, v16.as_ptr(), v16.len() as u32, null());
                            if floppy {
                                let mut sz = SIZE::default();
                                GetTextExtentPoint32W(dc, v16.as_ptr(), v16.len() as i32, &mut sz);
                                let ix = x0 + pad / 2 + sz.cx + pad / 3;
                                if ix + icon <= cell.right - star_room {
                                    blit_pixels(dc, ix, y + (row_h - icon) / 2, icon, &floppy_icon(icon, under));
                                }
                            }
                        }
                    }
                    Row::HBar(shelf) => {
                        let (tl, tt, tlen, th) = self.hbar_track(y);
                        let track = CreateSolidBrush(rgb(0x20, 0x2C, 0x48));
                        FillRect(dc, &RECT { left: tl, top: tt, right: tl + tlen, bottom: tt + th }, track);
                        DeleteObject(track);
                        if let Some((pos, thumb)) = self.launcher.hthumb(shelf, tlen) {
                            let knob = if matches!(self.dragging, Some(Drag::HScroll(s, _)) if s == shelf) {
                                accent
                            } else if self.hover == Hover::HScroll(shelf) {
                                sel_lit
                            } else {
                                sel
                            };
                            FillRect(dc, &RECT { left: tl + pos, top: tt, right: tl + pos + thumb, bottom: tt + th }, knob);
                        }
                    }
                }
            }
            // The current shelf's heading stays at the top while its games scroll past.
            if let Some(c) = self.launcher.sticky() {
                FillRect(dc, &RECT { left: margin, top, right: w - margin, bottom: top + row_h }, bg);
                heading(top, c, lit == Some(0));
            }
            // Scroll bar.
            let (sl, sr, st, slen) = self.scroll_track();
            if let Some((pos, thumb)) = self.launcher.thumb(rows, slen) {
                let track = CreateSolidBrush(rgb(0x20, 0x2C, 0x48));
                FillRect(dc, &RECT { left: sl, top: st, right: sr, bottom: st + slen }, track);
                let knob = if matches!(self.dragging, Some(Drag::Scroll(_))) {
                    accent
                } else if self.hover == Hover::Scroll {
                    sel_lit
                } else {
                    sel
                };
                FillRect(dc, &RECT { left: sl, top: st + pos, right: sr, bottom: st + pos + thumb }, knob);
                DeleteObject(track);
            }
            // The footer: a lighter band under the list, across the window, with a blue
            // line along its top, holding the selected game's title, speed and slots.
            {
                let band_top = top + rows as i32 * row_h + row_h / 4;
                let band = CreateSolidBrush(FOOTER_BG);
                FillRect(dc, &RECT { left: 0, top: band_top, right: w, bottom: h }, band);
                fill_colour(dc, &RECT { left: 0, top: band_top, right: w, bottom: band_top + border_width(row_h) }, BORDER);
                DeleteObject(band);
            }
            // The selected game's snapshot slots take the bottom right corner; the lines
            // on the left (status, title, key help) end short of them.
            let slot_boxes = if self.launcher.current().is_some() { self.launch_slot_boxes() } else { None };
            let text_right = slot_boxes.map_or(w, |b| b[0].left - row_h);
            // `s` shortened to fit between `left` and the end of the lines.
            let fit_from = |s: &str, left: i32| -> String {
                let width_of = |s: &str| -> i32 {
                    let v: Vec<u16> = s.encode_utf16().collect();
                    let mut sz = SIZE::default();
                    GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                    sz.cx
                };
                let room = text_right - left;
                if width_of(s) <= room {
                    return s.to_string();
                }
                let mut c: Vec<char> = s.chars().collect();
                while !c.is_empty() && width_of(&format!("{}\u{2026}", c.iter().collect::<String>())) > room {
                    c.pop();
                }
                format!("{}\u{2026}", c.iter().collect::<String>().trim_end())
            };
            let fit = |s: &str| fit_from(s, margin);
            SetTextColor(dc, rgb(0x90, 0xA0, 0xC0));
            // In the footer: the selected game's whole title (for names cut short in the
            // columns), at twice the list's size, its capitals' tops level with the
            // snapshot pictures' tops; under it its speed, then the status line. Without
            // room for the pictures, where they were before.
            let footer = h - row_h * 3;
            let title_h = row_h * 3 / 2;
            // (Segoe UI's capitals start about 0.285 of its line height down.)
            // Everything in the footer sits FOOTER_DROP lower (the pictures too: see
            // `launch_slot_boxes`), and the title that much again, nearer its speed.
            let drop = row_h * FOOTER_DROP / 8;
            let (title_top, speed_top, status_y) = match self.launch_slot_boxes() {
                Some(b) => {
                    // (The pictures have dropped already.)
                    let t = b[0].top - title_h * 285 / 1000;
                    let sp = t + row_h * 15 / 8;
                    (t + drop, sp, sp + row_h + row_h / 4)
                }
                None => (footer - row_h + row_h / 8 + 2 * drop, footer + row_h + drop, footer - row_h * 2 + drop),
            };
            self.doc_buttons = [RECT::default(); 2];
            if let Some(g) = self.launcher.current() {
                // The game's ReadMe and Manual, looked for again when the selection moves.
                if self.doc_files.as_ref().is_none_or(|(d, _)| *d != g.dir) {
                    let found = [docs::find(&g.dir, Doc::ReadMe), docs::find(&g.dir, Doc::Manual)];
                    self.doc_files = Some((g.dir.clone(), found));
                }
                let have = self.doc_files.as_ref().map_or([false; 2], |(_, f)| [f[0].is_some(), f[1].is_some()]);
                let icon = row_h * 19 / 20;
                let gap = row_h / 3;
                let icons_w: i32 = have.iter().filter(|&&b| b).count() as i32 * (icon + gap);
                let face = wide("Segoe UI");
                let title_font = CreateFontW(row_h * 3 / 2, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                SelectObject(dc, title_font);
                SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
                // The title, shortened to leave room for the buttons after it.

                let title = {
                    let room = text_right - margin - icons_w - gap;
                    let width_of = |s: &str| -> i32 {
                        let v: Vec<u16> = s.encode_utf16().collect();
                        let mut sz = SIZE::default();
                        GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                        sz.cx
                    };
                    let mut c: Vec<char> = g.title().chars().collect();
                    let mut t = g.title().to_string();
                    while width_of(&t) > room && !c.is_empty() {
                        c.pop();
                        t = format!("{}\u{2026}", c.iter().collect::<String>().trim_end());
                    }
                    t
                };
                let tw = text(margin, title_top, &title);
                SelectObject(dc, font);
                DeleteObject(title_font);
                // Centred on the capitals' middle (about 55% down the font's line).
                let cy = title_top + row_h * 3 / 2 * 55 / 100;
                let mut x = margin + tw + gap;
                for (k, doc) in [Doc::ReadMe, Doc::Manual].into_iter().enumerate() {
                    if !have[k] {
                        continue;
                    }
                    let open = self.doc_panel.as_ref().is_some_and(|p| p.doc == doc);
                    let lit = self.hover == Hover::Doc(doc) || open;
                    let pixels = doc_icon(icon, doc, if lit { 0x30_60B0 } else { 0x28_3C68 }, border_width(row_h), FOOTER_PIXEL);
                    let r = RECT { left: x, top: cy - icon / 2, right: x + icon, bottom: cy - icon / 2 + icon };
                    blit_pixels(dc, r.left, r.top, icon, &pixels);
                    self.doc_buttons[k] = r;
                    x += icon + gap;
                }
            }
            if self.launcher.current().is_none() {
                self.doc_panel = None;
            }
            if self.launcher.searching() && self.launcher.games.is_empty() {
                SetTextColor(dc, rgb(0x90, 0xA0, 0xC0));
                text(margin, top, &fit(&format!("No games match \u{201C}{}\u{201D}", self.launcher.query)));
            }
            // Under the selected game's title: Load, and Continue if it was left somewhere, with
            // any message after them on their row.
            self.load_button = RECT::default();
            self.continue_button = RECT::default();
            self.continue_cross = RECT::default();
            let (mut status_x, mut status_y) = (margin, status_y);
            if self.launcher.current().is_some() {
                let lw = row_h * 4;
                let r = RECT { left: margin, top: speed_top, right: margin + lw, bottom: speed_top + row_h };
                let fill = CreateSolidBrush(if self.hover == Hover::LoadGame { rgb(0x30, 0x60, 0xB0) } else { rgb(0x28, 0x3C, 0x68) });
                FillRect(dc, &r, fill);
                DeleteObject(fill);
                draw_border(dc, &r, row_h, BORDER);
                SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
                let label = "Load";
                let lv: Vec<u16> = label.encode_utf16().collect();
                let mut sz = SIZE::default();
                GetTextExtentPoint32W(dc, lv.as_ptr(), lv.len() as i32, &mut sz);
                // (A play mark, then the word.)
                let (mark, half, gap) = (row_h * 2 / 5, row_h / 4, row_h / 4);
                let (x, mid) = (r.left + (lw - mark - gap - sz.cx) / 2, (r.top + r.bottom) / 2);
                for dy in -half..=half {
                    let len = mark * (half - dy.abs()) / half.max(1);
                    fill_colour(dc, &RECT { left: x, top: mid + dy, right: x + len, bottom: mid + dy + 1 }, rgb(0xFF, 0xFF, 0xFF));
                }
                text(x + mark + gap, r.top + row_h / 8, label);
                (status_x, status_y) = (r.right + row_h / 2, speed_top);
                self.load_button = r;
                self.read_launch_slots();
                if self.place_left().is_some() {
                    let label: Vec<u16> = "Continue".encode_utf16().collect();
                    GetTextExtentPoint32W(dc, label.as_ptr(), label.len() as i32, &mut sz);
                    // (The in-game Load snapshot button's picture, then the word. It fills the
                    // middle five eighths of its square, and is a sixteenth above its middle.)
                    let icon = row_h * 9 / 10;
                    let mark = icon * 5 / 8;
                    let cw = sz.cx + mark + gap + row_h;
                    let r = RECT { left: r.right + row_h / 4, right: r.right + row_h / 4 + cw, ..r };
                    fill_colour(dc, &r, if self.hover == Hover::Continue { rgb(0x30, 0x60, 0xB0) } else { rgb(0x28, 0x3C, 0x68) });
                    draw_border(dc, &r, row_h, BORDER);
                    let x = r.left + row_h / 2;
                    let (il, it) = (x - icon * 3 / 16, (r.top + r.bottom - icon) / 2 + icon / 16);
                    let ink = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
                    draw_snap_icon(dc, &RECT { left: il, top: it, right: il + icon, bottom: it + icon }, false, ink);
                    DeleteObject(ink);
                    text(x + mark + gap, r.top + row_h / 8, "Continue");
                    // Joined to it, a cross to delete the place; its left line is the
                    // button's right one.
                    let cross = RECT { left: r.right, right: r.right + row_h, ..r };
                    let asked = self.delete_confirm.is_some_and(|d| d.0 == SlotPlace::Continue);
                    let whole = RECT { left: cross.left - border_width(row_h), ..cross };
                    draw_red_cross(dc, &whole, row_h, self.slot_delete_hover(SlotPlace::Continue, 0) == 1);
                    if asked {
                        // (In the button's place, inside its white edge.)
                        let b = RECT { left: r.left + 2, top: r.top + 2, right: r.right - 2, bottom: r.bottom - 2 };
                        draw_confirm(dc, b, row_h, self.slot_delete_hover(SlotPlace::Continue, 0) == 2);
                    }
                    status_x = cross.right + row_h / 2;
                    self.continue_button = r;
                    self.continue_cross = cross;
                }
            }
            if !self.launcher.status.is_empty() {
                SetTextColor(dc, rgb(0xFF, 0xD0, 0x60));
                text(status_x, status_y, &fit_from(&self.launcher.status, status_x));
            }
            // A click on a saved slot starts the game straight from it.
            self.launch_slot_rects.clear();
            if let Some(boxes) = slot_boxes {
                self.draw_launch_slots(dc, boxes, row_h);
                SelectObject(dc, font);
            }
            self.draw_doc_panel(dc, margin);
            // (Over its cross too: what would go.)
            let over = matches!(self.hover, Hover::Continue | Hover::SlotCross(SlotPlace::Continue, _) | Hover::SlotDelete(SlotPlace::Continue, _));
            if over && !self.paths_open {
                self.draw_place(dc);
                SelectObject(dc, font);
            }
            if self.paths_open {
                // The Paths menu, open: a panel over the list with the folder buttons, each
                // followed by the folder and what was found in it, and a bin to clear it.
                SelectObject(dc, font);
                let button = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
                let width_of = |s: &str| -> i32 {
                    let v: Vec<u16> = s.encode_utf16().collect();
                    let mut sz = SIZE::default();
                    GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                    sz.cx
                };
                // All four as wide as the longest label needs.
                let bw = FOLDER_LABELS.iter().map(|l| width_of(l)).max().unwrap_or(0) + row_h;
                // Inside the panel's edges.
                let panel = self.paths_panel(w);
                let (pl, pr) = (panel.left + row_h / 3, panel.right - row_h / 3);
                // The folder, shortened from the left to fit before the text that follows it.
                // The bin after a chosen folder.
                let bin = row_h * 3 / 4;
                // The missing ROM files, in red in a smaller font, two to a column: the A500's
                // in the first, the A1200's in the second.
                let small = CreateFontW(row_h * 17 / 32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                let missing_cols: Vec<Vec<&str>> = ["A500", "A1200"]
                    .iter()
                    .map(|m| self.kick_missing.iter().copied().filter(|f| f.contains(&format!(".{m}."))).collect::<Vec<_>>())
                    .filter(|c| !c.is_empty())
                    .collect();
                SelectObject(dc, small);
                let col_w: Vec<i32> = missing_cols.iter().map(|c| c.iter().map(|f| width_of(f)).max().unwrap_or(0)).collect();
                SelectObject(dc, font);
                let cols_room: i32 = col_w.iter().map(|w| w + row_h).sum();
                let fit_path = |dir: &Path, after: &str, reserve: i32| -> String {
                    let room = pr - (pl + bw + row_h / 2) - width_of(after) - reserve - row_h - bin - row_h;
                    let full = dir.display().to_string();
                    let chars: Vec<char> = full.chars().collect();
                    let mut skip = 0;
                    let mut s = full.clone();
                    while width_of(&s) > room && skip < chars.len() {
                        skip += 1;
                        s = format!("\u{2026}{}", chars[skip..].iter().collect::<String>());
                    }
                    s
                };
                let grey = rgb(0x90, 0xA0, 0xC0);
                let red = rgb(0xFF, 0x60, 0x60);
                // Kickstart folder: "4 of 4 found" in grey once it has them all; until then
                // the missing ones, in columns (see `missing_cols`).
                let kick_found = format!("{} of {} found", config::REQUIRED.len() - self.kick_missing.len(), config::REQUIRED.len());
                let mut kick_items: Vec<(&str, u32)> = Vec::new();
                if self.cfg.roms.is_some() && self.kick_missing.is_empty() {
                    kick_items.push((kick_found.as_str(), grey));
                }
                // WHDLoad folder: the WHDLoad program in it (its version), or missing in red.
                let whdload_version = self.whdloads.first().and_then(|d| machine::whdload::whdload_version(d));
                let whdload_items: Vec<(&str, u32)> = match (&self.cfg.whdload, &whdload_version) {
                    (Some(_), Some(v)) => vec![(v.as_str(), grey)],
                    (Some(_), None) => vec![("WHDLoad", red)],
                    (None, _) => Vec::new(),
                };
                let gap = row_h;
                let folder_rows: [(&str, Option<&Path>, Vec<(&str, u32)>); 4] = [
                    (FOLDER_LABELS[0], self.cfg.roms.as_deref(), kick_items),
                    (FOLDER_LABELS[1], self.cfg.whdload.as_deref(), whdload_items),
                    (FOLDER_LABELS[2], self.games_dir.as_deref(), Vec::new()),
                    (FOLDER_LABELS[3], self.floppies_dir.as_deref(), Vec::new()),
                ];
                fill_colour(dc, &panel, rgb(0x18, 0x22, 0x40));
                draw_border(dc, &panel, row_h, BORDER);
                for (i, (label, dir, items)) in folder_rows.into_iter().enumerate() {
                    let y = panel.top + row_h / 3 + i as i32 * row_h * FOLDER_STEP / 8;
                    let r = RECT { left: pl, top: y, right: pl + bw, bottom: y + row_h };
                    FillRect(dc, &r, if self.hover == Hover::Folder(i as u8) { sel } else { button });
                    draw_border(dc, &r, row_h, BORDER);
                    SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
                    text(pl + (bw - width_of(label)) / 2, y + row_h / 8, label);
                    let x = pl + bw + row_h / 2;
                    // The folder (shortened to fit), or that none is chosen.
                    let after: String = items.iter().map(|(t, _)| *t).collect::<Vec<_>>().join("  ");
                    let pw = match dir {
                        Some(d) => {
                            SetTextColor(dc, rgb(0xC0, 0xC8, 0xE0));
                            text(x, y + row_h / 8, &fit_path(d, &after, if i == 0 { cols_room } else { 0 }))
                        }
                        None => {
                            SetTextColor(dc, grey);
                            text(x, y + row_h / 8, "Not chosen yet")
                        }
                    };
                    let mut ix = x + pw + gap;
                    // What was found (or is missing), as much as fits before the bin; then
                    // how many more there are.
                    let end = pr - if dir.is_some() { bin + gap } else { 0 };
                    for (k, (t, colour)) in items.iter().enumerate() {
                        let more = format!("+{} more", items.len() - k);
                        let last = k + 1 == items.len();
                        if ix + width_of(t) > end || (!last && ix + width_of(t) + gap + width_of(&more) > end) {
                            SetTextColor(dc, *colour);
                            ix += text(ix, y + row_h / 8, &more) + gap;
                            break;
                        }
                        SetTextColor(dc, *colour);
                        ix += text(ix, y + row_h / 8, t) + gap;
                    }
                    if i == 0 && !missing_cols.is_empty() {
                        SelectObject(dc, small);
                        SetTextColor(dc, red);
                        let line = row_h / 2;
                        for (col, cw) in missing_cols.iter().zip(&col_w) {
                            // Two lines fill the row; one alone sits in its middle.
                            let y0 = y + (row_h - line * col.len() as i32) / 2 - row_h / 32;
                            for (k, f) in col.iter().enumerate() {
                                text(ix, y0 + k as i32 * line, f);
                            }
                            ix += cw + gap;
                        }
                        SelectObject(dc, font);
                    }
                    // A chosen folder ends with a bin that clears it.
                    self.folder_clear[i] = match dir {
                        Some(_) => {
                            let b = RECT { left: ix, top: y + (row_h - bin) / 2, right: ix + bin, bottom: y + (row_h - bin) / 2 + bin };
                            let lit = self.hover == Hover::FolderClear(i as u8);
                            blit_pixels(dc, b.left, b.top, bin, &bin_icon(bin, if lit { 0xFF_6060 } else { 0x90_A0C0 }, 0x18_2240));
                            b
                        }
                        None => RECT::default(),
                    };
                    match i {
                        0 => self.kick_button = r,
                        1 => self.whdload_button = r,
                        2 => self.games_button = r,
                        _ => self.floppies_button = r,
                    }
                }
                DeleteObject(button);
                DeleteObject(small);
            } else {
                self.folder_clear = [RECT::default(); 4];
                self.kick_button = RECT::default();
                self.whdload_button = RECT::default();
                self.games_button = RECT::default();
                self.floppies_button = RECT::default();
            }
            if self.hover == Hover::Help {
                // The about panel, below the header and right-aligned with the cross.
                SelectObject(dc, font);
                let width_of = |s: &str| -> i32 {
                    let v: Vec<u16> = s.encode_utf16().collect();
                    let mut sz = SIZE::default();
                    GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
                    sz.cx
                };
                let pad = row_h / 2;
                let pw = ABOUT.iter().map(|l| width_of(l)).max().unwrap_or(0) + 2 * pad;
                // Lines a little closer than the list's rows.
                let line_h = row_h * 4 / 5;
                let ph = ABOUT.len() as i32 * line_h + 2 * pad;
                let right = self.close_button.right;
                let ptop = bar_h + row_h / 4;
                let panel = RECT { left: (right - pw).max(0), top: ptop, right, bottom: ptop + ph };
                fill_colour(dc, &panel, rgb(0x18, 0x24, 0x44));
                draw_border(dc, &panel, row_h, BORDER);
                SetTextColor(dc, rgb(0xE0, 0xE8, 0xF8));
                for (i, l) in ABOUT.iter().enumerate() {
                    text(panel.left + pad, panel.top + pad + i as i32 * line_h, l);
                }
            }
            self.draw_controls_menu(dc);
            self.draw_pick(dc);
            BitBlt(wdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old_font);
            SelectObject(dc, old_bmp);
            for o in [font, bold, big, bg, sel, accent, accent_lit, heading_bg, sel_lit, white, bmp] {
                DeleteObject(o);
            }
            DeleteDC(dc);
            ReleaseDC(self.hwnd, wdc);
        }
    }

    fn present(&mut self) {
        let Some(s) = self.session.as_ref() else { return };
        let (w, h) = client_size(self.hwnd);
        // Show the area the game uses, as large as fits at the PAL aspect ratio.
        // The game's area, as large as the screen allows.
        let c = self.view.current;
        let (dw, dh) = scale::fill(w as u32, h as u32, c[2] - c[0], c[3] - c[1]);
        let (dw, dh) = (dw as i32, dh as i32);
        let (dx, dy) = ((w - dw) / 2, (h - dh) / 2);
        if self.last_dest != (dx, dy, dw, dh) {
            self.last_dest = (dx, dy, dw, dh);
            self.clear_borders = true;
        }
        if s.interlaced() {
            // Both fields: every row, twice as many as lines.
            self.scaler.run(s.framebuffer(), machine::SCREEN_W as u32, [c[0], 2 * c[1], c[2], 2 * c[3]], dw as u32, dh as u32);
        } else {
            // One row per line (the pairs are the same): read every other row.
            self.scaler.run(s.framebuffer(), 2 * machine::SCREEN_W as u32, c, dw as u32, dh as u32);
        }
        // Wait for the desktop compositor's refresh, then draw straight away, so the whole
        // frame is in place before the following refresh (no half-old, half-new pictures:
        // a moving helicopter would otherwise show a ghost). Locked to a 50 Hz multiple,
        // this is the frame pacing: wait for the refresh nearest 1/50 s after the previous
        // frame's, however long this frame took to make. (Waiting for a fixed number of
        // refreshes after the work would lose a whole refresh whenever the work took longer
        // than one, slowing the game and starving the sound.)
        if !self.warp {
            match self.refreshes {
                Some(n) => {
                    let target = self.vsync_at + 1.0 / FRAME_HZ;
                    let mut t = now(self.qpc_freq);
                    if t > target + 0.1 {
                        // Far behind (start, or after a pause): just resynchronise.
                        unsafe { DwmFlush() };
                    } else {
                        while crate::pacing::keep_waiting(t, self.vsync_at, n) {
                            unsafe { DwmFlush() };
                            let t2 = now(self.qpc_freq);
                            if t2 - t < 0.0005 {
                                // The compositor didn't wait (nothing to compose): sleep instead.
                                unsafe { Sleep(1) };
                            }
                            t = now(self.qpc_freq);
                        }
                    }
                    self.vsync_at = now(self.qpc_freq);
                }
                None => unsafe {
                    DwmFlush();
                },
            }
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dw,
                biHeight: -dh,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            bmiColors: [0],
        };
        unsafe {
            let wdc = GetDC(self.hwnd);
            // With buttons or a message over the picture, the frame is put together off
            // screen and copied in one go, so the screen never shows the new picture
            // without them (which flickered).
            // Paused with no buttons up to show it: a note says so.
            let paused = self.play == Play::Paused && !self.game_buttons_shown();
            let overlay = self.game_buttons_shown() || self.toast.is_some() || paused;
            let dc = if overlay { self.back_buffer(wdc, w, h) } else { wdc };
            if overlay {
                PatBlt(dc, 0, 0, w, h, BLACKNESS);
            } else if self.clear_borders || self.overlaid {
                self.clear_borders = false;
                PatBlt(dc, 0, 0, w, dy, BLACKNESS);
                PatBlt(dc, 0, dy + dh, w, h - dy - dh, BLACKNESS);
                PatBlt(dc, 0, dy, dx, dh, BLACKNESS);
                PatBlt(dc, dx + dw, dy, w - dx - dw, dh, BLACKNESS);
            }
            self.overlaid = overlay;
            StretchDIBits(dc, dx, dy, dw, dh, 0, 0, dw, dh, self.scaler.out.as_ptr().cast(), &bmi, DIB_RGB_COLORS, SRCCOPY);
            if self.game_buttons_shown() {
                let [back, window, close] = self.game_top_buttons();
                let button_bg = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
                let lit = CreateSolidBrush(rgb(0x30, 0x60, 0xB0));
                let red = CreateSolidBrush(rgb(0xC0, 0x30, 0x30));
                let white = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
                FillRect(dc, &back, if self.hover == Hover::Back { lit } else { button_bg });
                FillRect(dc, &window, if self.hover == Hover::Window { lit } else { button_bg });
                FillRect(dc, &close, if self.hover == Hover::Close { red } else { button_bg });
                self.draw_volume(dc, back, true);
                let controls = self.controls_button();
                FillRect(dc, &controls, if self.hover == Hover::Controls || self.controls_menu.is_some() { lit } else { button_bg });
                let row_h = self.layout().0;
                for r in [&back, &window, &close, &controls] {
                    draw_border(dc, r, row_h, BORDER);
                }
                draw_joystick_icon(dc, &controls, white);
                self.draw_profiles_button(dc);
                draw_back_arrow(dc, &back, white);
                draw_window_icon(dc, &window, self.cfg.windowed, white);
                draw_cross(dc, &close, white);
                let [restart, save, load] = self.snap_buttons();
                let bsz = restart.right - restart.left;
                let bg = if self.hover == Hover::Restart { 0x30_60B0 } else { 0x28_3C68 };
                if !self.restart_icon.as_ref().is_some_and(|(sz, c, _)| (*sz, *c) == (bsz, bg)) {
                    self.restart_icon = Some((bsz, bg, refresh_icon(bsz, 0xFF_FFFF, bg)));
                }
                let pixels = &self.restart_icon.as_ref().unwrap().2;
                let icon = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bsz,
                        biHeight: -bsz,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    bmiColors: [0],
                };
                StretchDIBits(dc, restart.left, restart.top, bsz, bsz, 0, 0, bsz, bsz, pixels.as_ptr().cast(), &icon, DIB_RGB_COLORS, SRCCOPY);
                let open = self.snap_menu.as_ref().map(|m| m.save);
                FillRect(dc, &save, if self.hover == Hover::Save || open == Some(true) { lit } else { button_bg });
                FillRect(dc, &load, if self.hover == Hover::Load || open == Some(false) { lit } else { button_bg });
                for r in [&restart, &save, &load] {
                    draw_border(dc, r, row_h, BORDER);
                }
                draw_snap_icon(dc, &save, true, white);
                draw_snap_icon(dc, &load, false, white);
                if let Some(b) = self.disk_button() {
                    let on = self.hover == Hover::DiskButton || self.disk_menu.is_some();
                    let under = if on { 0x30_60B0 } else { 0x28_3C68 };
                    FillRect(dc, &b, if on { lit } else { button_bg });
                    draw_border(dc, &b, row_h, BORDER);
                    let isz = (b.right - b.left) * 3 / 4;
                    let (ix, iy) = (b.left + (b.right - b.left - isz) / 2, b.top + (b.bottom - b.top - isz) / 2);
                    blit_pixels(dc, ix, iy, isz, &floppy_icon(isz, under));
                }
                self.draw_game_speed(dc);
                for b in [button_bg, lit, red, white] {
                    DeleteObject(b);
                }
                if let Some(menu) = &self.snap_menu {
                    self.draw_snap_menu(dc, menu);
                }
                if let Some(menu) = &self.disk_menu {
                    self.draw_disk_menu(dc, menu);
                }
                self.draw_controls_menu(dc);
                self.draw_pick(dc);
            }
            self.draw_toast(dc, w, h);
            if overlay {
                BitBlt(wdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
            }
            ReleaseDC(self.hwnd, wdc);
        }
    }

    /// An off-screen bitmap the size of the window to compose frames in (kept between
    /// frames, made again when the window size changes).
    unsafe fn back_buffer(&mut self, wdc: HDC, w: i32, h: i32) -> HDC {
        if let Some(b) = &self.back {
            if (b.w, b.h) == (w, h) {
                return b.dc;
            }
        }
        if let Some(b) = self.back.take() {
            SelectObject(b.dc, b.old);
            DeleteObject(b.bmp);
            DeleteDC(b.dc);
        }
        let dc = CreateCompatibleDC(wdc);
        let bmp = CreateCompatibleBitmap(wdc, w, h);
        let old = SelectObject(dc, bmp);
        self.back = Some(BackBuffer { dc, bmp, old, w, h });
        dc
    }

    /// The drop-down list that's open, over everything else.
    unsafe fn draw_pick(&self, dc: HDC) {
        let Some(p) = &self.pick else { return };
        let row_h = self.layout().0;
        fill_colour(dc, &p.panel, rgb(0x18, 0x22, 0x40));
        draw_border(dc, &p.panel, row_h, BORDER);
        let face = wide("Segoe UI");
        let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT);
        let measure = |s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            (sz.cx, sz.cy)
        };
        for (i, item) in p.items.iter().enumerate() {
            let favourites = p.kind == pick::Kind::Shelf && item.label.len() > 1;
            // The one in use is blue, the one the mouse or the arrow keys are on lighter.
            let under = match (p.now == Some(i), p.sel == Some(i)) {
                (true, true) => 0x3C_74D0,
                (true, false) => 0x30_60B0,
                (false, true) if favourites => 0x34_4E86,
                (false, true) => 0x28_3C68,
                (false, false) if favourites => 0x28_3C68,
                (false, false) => 0x18_2240,
            };
            // (A little space between one and the next.)
            let r = RECT { left: item.rect.left + 1, top: item.rect.top + 1, right: item.rect.right - 1, bottom: item.rect.bottom - 1 };
            fill_colour(dc, &r, rgb((under >> 16) as u8, (under >> 8) as u8, under as u8));
            SetTextColor(dc, if !item.enabled {
                rgb(0x48, 0x54, 0x74)
            } else if under == 0x18_2240 {
                rgb(0xE0, 0xE8, 0xF8)
            } else {
                rgb(0xFF, 0xFF, 0xFF)
            });
            let (tw, th) = measure(&item.label);
            let mid = (r.top + r.bottom) / 2;
            let icon = row_h * 3 / 5;
            let x = if favourites {
                // Its star before it, the two in the middle.
                let left = (r.left + r.right - tw - icon - row_h / 5) / 2;
                blit_pixels(dc, left, mid - icon / 2, icon, &star_icon(icon, 0xFF_B040, 0xFF_B040, under));
                left + icon + row_h / 5
            } else if p.kind == pick::Kind::Shelf {
                (r.left + r.right - tw) / 2
            } else {
                // Room for a tick beside the one in use.
                if p.now == Some(i) {
                    blit_pixels(dc, r.left + row_h / 4, mid - icon / 2, icon, &tick_icon(icon, 0xFF_FFFF, under));
                }
                r.left + row_h * 11 / 10
            };
            let label: Vec<u16> = item.label.encode_utf16().collect();
            TextOutW(dc, x, mid - th / 2, label.as_ptr(), label.len() as i32);
        }
        SelectObject(dc, old_font);
        DeleteObject(font);
    }

    /// The arrow joined to the Controls button, for the profiles.
    unsafe fn draw_profiles_button(&self, dc: HDC) {
        let r = self.profiles_button();
        let open = self.pick.as_ref().is_some_and(|p| p.kind == pick::Kind::Profile);
        let lit = open || self.hover == Hover::Profiles;
        fill_colour(dc, &r, if lit { rgb(0x30, 0x60, 0xB0) } else { rgb(0x28, 0x3C, 0x68) });
        let w = r.right - r.left;
        // Its left line is the Controls button's right one.
        let row_h = self.layout().0;
        draw_border(dc, &RECT { left: r.left - border_width(row_h), ..r }, row_h, BORDER);
        let size = w / 2;
        draw_down_arrow(dc, r.left + (w - size) / 2, (r.top + r.bottom) / 2, size, rgb(0xFF, 0xFF, 0xFF));
    }

    /// The disk list over the game: a title with the game's folder name, then a row per
    /// disk ("Disk 2"), the one in the drive marked.
    unsafe fn draw_disk_menu(&self, dc: HDC, menu: &DiskMenu) {
        let Some(s) = self.session.as_ref() else { return };
        let current = s.disk_in();
        let row_h = self.layout().0;
        let (panel, rows) = self.disk_menu_layout();
        let pad = row_h / 3;
        let bg = CreateSolidBrush(rgb(0x18, 0x22, 0x40));
        let lit = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
        FillRect(dc, &panel, bg);
        draw_border(dc, &panel, row_h, BORDER);
        let face = wide("Segoe UI");
        let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let bold = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, bold);
        SetBkMode(dc, TRANSPARENT);
        let text = |x: i32, y: i32, s: &str| -> i32 {
            let v: Vec<u16> = s.encode_utf16().collect();
            TextOutW(dc, x, y, v.as_ptr(), v.len() as i32);
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            sz.cx
        };
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        let hx = panel.left + pad + text(panel.left + pad, panel.top + pad / 2, "Floppy disks") + pad;
        // The game's folder name beside it, in grey.
        let folder = s.game.dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        SelectObject(dc, font);
        SetTextColor(dc, rgb(0xC8, 0xD0, 0xE0));
        text(hx, panel.top + pad / 2, &fit_title(dc, folder, (panel.right - pad - hx).max(0)));
        let icon = row_h * 4 / 5;
        for (i, row) in rows.iter().enumerate() {
            let on = self.hover == Hover::DiskRow(i) || (menu.sel == i && !matches!(self.hover, Hover::DiskRow(_)));
            if on {
                FillRect(dc, row, lit);
            }
            let ty = row.top + (row.bottom - row.top - row_h) / 2 + row_h / 16;
            let ix = row.left + pad / 2;
            blit_pixels(dc, ix, row.top + (row.bottom - row.top - icon) / 2, icon, &floppy_icon(icon, if on { 0x28_3C68 } else { 0x18_2240 }));
            let mut x = ix + icon + pad;
            SelectObject(dc, bold);
            SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
            x += text(x, ty, &format!("Disk {}", i + 1)) + pad;
            SelectObject(dc, font);
            if current == Some(i) {
                SetTextColor(dc, rgb(0xFF, 0xB0, 0x40));
                text(x, ty, "in drive");
            }
        }
        SelectObject(dc, old_font);
        for o in [bg, lit, font, bold] {
            DeleteObject(o);
        }
    }

    /// The snapshot menu over the game: a title, then a row per slot with its picture,
    /// number and date ("Empty" for an unused slot, greyed when loading).
    unsafe fn draw_snap_menu(&self, dc: HDC, menu: &SnapMenu) {
        let row_h = self.layout().0;
        let (panel, rows, tw, th) = self.snap_menu_layout();
        let pad = row_h / 3;
        let bg = CreateSolidBrush(rgb(0x18, 0x22, 0x40));
        let lit = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
        let empty = CreateSolidBrush(rgb(0x0C, 0x10, 0x1C));
        FillRect(dc, &panel, bg);
        draw_border(dc, &panel, row_h, BORDER);
        let face = wide("Segoe UI");
        let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let bold = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, bold);
        SetBkMode(dc, TRANSPARENT);
        let text = |x: i32, y: i32, s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            TextOutW(dc, x, y, v.as_ptr(), v.len() as i32);
        };
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        text(panel.left + pad, panel.top + pad / 2, if menu.save { "Save snapshot" } else { "Load snapshot" });
        for (i, row) in rows.iter().enumerate() {
            let slot = menu.slots[i].as_ref();
            let usable = menu.save || slot.is_some();
            if self.hover == Hover::Slot(i) && usable {
                FillRect(dc, row, lit);
            }
            let (bx, by) = (row.left + pad / 2, row.top + pad / 4);
            let thumb = RECT { left: bx, top: by, right: bx + tw, bottom: by + th };
            draw_thumb(dc, slot, thumb, empty);
            draw_border(dc, &thumb, row_h, BORDER);
            if slot.is_some() {
                draw_slot_delete(dc, self.menu_thumb(i), row_h, self.delete_confirm == Some((SlotPlace::Menu, i)), self.slot_delete_hover(SlotPlace::Menu, i));
            }
            let tx = bx + tw + pad;
            SelectObject(dc, bold);
            SetTextColor(dc, if usable { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0x70, 0x78, 0x90) });
            text(tx, by + th / 2 - row_h, &format!("Slot {}", i + 1));
            SelectObject(dc, font);
            SetTextColor(dc, if usable { rgb(0xC8, 0xD0, 0xE0) } else { rgb(0x70, 0x78, 0x90) });
            text(tx, by + th / 2, slot.map_or("Empty", |s| s.when.as_str()));
        }
        SelectObject(dc, old_font);
        for o in [bg, lit, empty, font, bold] {
            DeleteObject(o);
        }
    }

    /// The pictures of the selected game's snapshot slots, side by side in the bottom
    /// right corner below the list (with "Slot n" and when it was saved under each);
    /// None when the window is too small for them.
    fn launch_slot_boxes(&self) -> Option<[RECT; SLOTS]> {
        let (w, h) = client_size(self.hwnd);
        let (row_h, top, rows) = self.layout();
        let margin = side_margin(w, row_h);
        let pad = row_h / 4;
        let line = row_h * 3 / 4;
        let bottom = h - row_h / 4;
        let list_bottom = top + rows as i32 * row_h;
        let th = (bottom - list_bottom - row_h / 3 - 2 * line - pad).min(row_h * 3);
        let tw = th * 4 / 3;
        let gap = pad * 2;
        if th < row_h * 3 / 2 || SLOTS as i32 * (tw + gap) > w / 2 {
            return None;
        }
        // (Lowered with the rest of the footer: FOOTER_DROP.)
        let ttop = bottom - 2 * line - pad / 2 - th + row_h * FOOTER_DROP / 8;
        let right = w - margin;
        Some(std::array::from_fn(|i| {
            let left = right - (SLOTS - i) as i32 * tw - (SLOTS - 1 - i) as i32 * gap;
            RECT { left, top: ttop, right: left + tw, bottom: ttop + th }
        }))
    }

    /// Look at the selected game's snapshot slots, and where it was left, again if the
    /// selection has changed.
    fn read_launch_slots(&mut self) {
        let Some(game) = self.launcher.current() else { return };
        let dir = snapshots::game_dir(&self.exe_dir, game);
        if self.launch_slots.as_ref().is_none_or(|(d, _)| *d != dir) {
            let paths = (0..SLOTS).map(|i| snapshots::slot_path(&dir, i)).chain([snapshots::place_path(&dir)]);
            let slots = paths.map(|p| snapshots::read_info(&p)).collect();
            self.launch_slots = Some((dir, slots));
            if self.delete_confirm.is_some_and(|d| d.0 != SlotPlace::Menu) {
                self.delete_confirm = None; // another game's slots
            }
        }
    }

    /// Where the selected game was left, if it was (see `read_launch_slots`) and going on from
    /// there is allowed.
    fn place_left(&self) -> Option<&SlotInfo> {
        self.launch_slots.as_ref().filter(|_| self.cfg.allow_continue)?.1.get(SLOTS)?.as_ref()
    }

    /// The picture of where the selected game was left, and when: over the list, with a
    /// point down to the Continue button, as the ReadMe's panel.
    unsafe fn draw_place(&self, dc: HDC) {
        let Some(info) = self.place_left().filter(|i| i.thumb_w > 0 && i.thumb_h > 0) else { return };
        let (row_h, list_top, rows) = self.layout();
        let button = self.continue_button;
        let (pad, caption) = (row_h * 3 / 10, row_h);
        let bottom = list_top + rows as i32 * row_h;
        let ph = (row_h * 7).min(bottom - list_top - pad - caption);
        if ph < row_h * 2 {
            return;
        }
        let pw = ph * info.thumb_w as i32 / info.thumb_h as i32;
        let cx = (button.left + button.right) / 2;
        let left = (cx - pw / 2 - pad).max(row_h / 4);
        let panel = RECT { left, top: bottom - caption - ph - pad, right: left + pw + 2 * pad, bottom };
        fill_colour(dc, &panel, rgb(0x18, 0x22, 0x40));
        draw_border(dc, &panel, row_h, BORDER);
        for i in 0..row_h / 4 {
            let half = row_h / 4 - i;
            fill_colour(dc, &RECT { left: cx - half, top: bottom + i, right: cx + half, bottom: bottom + i + 1 }, BORDER);
        }
        let empty = CreateSolidBrush(rgb(0x0C, 0x10, 0x1C));
        draw_thumb(dc, Some(info), RECT { left: left + pad, top: panel.top + pad, right: left + pad + pw, bottom: panel.top + pad + ph }, empty);
        DeleteObject(empty);
        let face = wide("Segoe UI");
        let small = CreateFontW(row_h * 5 / 8, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, small);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(0xC0, 0xC8, 0xE0));
        let v: Vec<u16> = info.when.encode_utf16().collect();
        let mut sz = SIZE::default();
        GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
        TextOutW(dc, (panel.left + panel.right - sz.cx) / 2, bottom - (caption + sz.cy) / 2, v.as_ptr(), v.len() as i32);
        SelectObject(dc, old_font);
        DeleteObject(small);
    }

    /// The selected game's snapshot slots in `boxes`, remembering where each can be clicked.
    unsafe fn draw_launch_slots(&mut self, dc: HDC, boxes: [RECT; SLOTS], row_h: i32) {
        if self.launcher.current().is_none() {
            return;
        }
        self.read_launch_slots();
        let h = client_size(self.hwnd).1;
        let pad = row_h / 4;
        let line = row_h * 3 / 4;
        let face = wide("Segoe UI");
        let small = CreateFontW(row_h * 3 / 5, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let bold = CreateFontW(row_h * 3 / 5, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, bold);
        SetBkMode(dc, TRANSPARENT);
        let text_c = |x: i32, y: i32, w: i32, s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            TextOutW(dc, x + (w - sz.cx) / 2, y, v.as_ptr(), v.len() as i32);
        };
        let empty = CreateSolidBrush(rgb(0x0C, 0x10, 0x1C));
        let lit = CreateSolidBrush(rgb(0x30, 0x60, 0xB0));
        let slots = self.launch_slots.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
        for (i, b) in boxes.iter().enumerate() {
            let cell = RECT { left: b.left - pad / 2, top: b.top - pad / 2, right: b.right + pad / 2, bottom: (b.bottom + pad / 2 + 2 * line).min(h) };
            let slot = slots.get(i).and_then(|s| s.as_ref());
            let usable = slot.is_some();
            if self.hover == Hover::LaunchSlot(i) && usable {
                FillRect(dc, &cell, lit);
            }
            draw_thumb(dc, slot, *b, empty);
            draw_border(dc, b, row_h, BORDER);
            if slot.is_some() {
                draw_slot_delete(dc, *b, row_h, self.delete_confirm == Some((SlotPlace::List, i)), self.slot_delete_hover(SlotPlace::List, i));
            }
            let tw = b.right - b.left;
            let ty = b.bottom + pad / 2;
            SelectObject(dc, bold);
            SetTextColor(dc, if usable { rgb(0xFF, 0xFF, 0xFF) } else { rgb(0x70, 0x78, 0x90) });
            text_c(b.left, ty, tw, &format!("Slot {}", i + 1));
            SelectObject(dc, small);
            SetTextColor(dc, if usable { rgb(0xC8, 0xD0, 0xE0) } else { rgb(0x70, 0x78, 0x90) });
            text_c(b.left, ty + line, tw, slot.map_or("Empty", |s| s.when.as_str()));
            self.launch_slot_rects.push(cell);
        }
        SelectObject(dc, old_font);
        for o in [small, bold, empty, lit] {
            DeleteObject(o);
        }
    }

    /// Start the selected game straight from its snapshot in slot `i` (0-based).
    fn start_from_slot(&mut self, i: usize) {
        let Some(game) = self.launcher.current().cloned() else { return };
        let path = snapshots::slot_path(&snapshots::game_dir(&self.exe_dir, &game), i);
        match self.start_from(game, &path) {
            Ok(true) => self.show_toast(format!("Loaded slot {}", i + 1)),
            Ok(false) => {}
            Err(e) => self.launcher.status = format!("Could not load slot {}: {e}", i + 1),
        }
    }

    /// Go on with the selected game from where it was left.
    fn continue_game(&mut self) {
        let Some(game) = self.launcher.current().cloned() else { return };
        let path = snapshots::place_path(&snapshots::game_dir(&self.exe_dir, &game));
        if let Err(e) = self.start_from(game, &path) {
            self.launcher.status = format!("Could not continue: {e}");
        }
    }

    /// Start `game` straight from the snapshot in `path`: whether it did (an empty slot
    /// starts nothing, and what else is missing is said), or why the snapshot won't load.
    fn start_from(&mut self, game: machine::whdload::Game, path: &Path) -> Result<bool, String> {
        let dir = snapshots::game_dir(&self.exe_dir, &game);
        let Ok(data) = snapshots::read_state(path) else { return Ok(false) };
        if self.roms.is_none() {
            self.start_game(); // says what is missing
            return Ok(false);
        }
        // The snapshot holds the whole machine, so WHDLoad's options window (and which of
        // several programs) don't matter: it all comes back as it was saved.
        let options = std::mem::replace(&mut self.cfg.whdload_options, false);
        self.begin_session(game);
        self.cfg.whdload_options = options;
        let Some(s) = self.session.as_mut() else { return Ok(false) };
        match s.restore(&data, &dir.join(snapshots::KEPT)) {
            Ok(()) => {
                self.warp = false;
                self.cut_view = true;
                Ok(true)
            }
            Err(e) => {
                // Back to the list, which says why.
                self.session = None;
                self.audio = None;
                self.set_capture(false);
                self.redraw = true;
                Err(e)
            }
        }
    }

    /// The volume slider ("Volume", track, percentage), its right end a little left of
    /// `beside` and centred on that button's row. Over a game it sits on a panel so it
    /// reads against the picture. Remembers the track for clicks and drags.
    unsafe fn draw_volume(&mut self, dc: HDC, beside: RECT, panel: bool) {
        let row_h = self.layout().0;
        let face = wide("Segoe UI");
        let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT);
        let measure = |s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
            (sz.cx, sz.cy)
        };
        let text = |x: i32, y: i32, s: &str| {
            let v: Vec<u16> = s.encode_utf16().collect();
            TextOutW(dc, x, y, v.as_ptr(), v.len() as i32);
        };
        let label = "Volume";
        let (lw, th) = measure(label);
        let (pw, _) = measure("100%");
        let (top, bottom) = (beside.top, beside.bottom);
        let ty = (top + bottom) / 2;
        let pad = row_h / 3;
        let right = beside.left - row_h / 2;
        let pct_x = right - pad - pw;
        let fit = if panel {
            Some((row_h * 5, true))
        } else {
            volume_fit(pct_x - pad - (self.refresh_button.right + pad), row_h, lw + pad)
        };
        let Some((track_w, labelled)) = fit else {
            SelectObject(dc, old_font);
            DeleteObject(font);
            self.volume_track = RECT::default();
            return;
        };
        let tl = pct_x - pad - track_w;
        let lx = tl - pad - lw;
        if panel {
            let r = RECT { left: lx - pad, top, right, bottom };
            fill_colour(dc, &r, rgb(0x18, 0x22, 0x40));
            draw_border(dc, &r, row_h, BORDER);
        }
        SetTextColor(dc, rgb(0xC0, 0xC8, 0xE0));
        if labelled {
            text(lx, ty - th / 2, label);
        }
        // (Darker on the list's header, lighter than the panel in a game.)
        let track = CreateSolidBrush(if panel { rgb(0x20, 0x2C, 0x48) } else { rgb(0x10, 0x18, 0x30) });
        let fill = CreateSolidBrush(rgb(0x30, 0x60, 0xB0));
        let knob = CreateSolidBrush(if self.dragging == Some(Drag::Volume) {
            rgb(0xFF, 0xB0, 0x40)
        } else if self.hover == Hover::Volume {
            rgb(0xFF, 0xD8, 0xA0)
        } else {
            rgb(0xFF, 0xFF, 0xFF)
        });
        FillRect(dc, &RECT { left: tl, top: ty - 3, right: tl + track_w, bottom: ty + 3 }, track);
        let fill_x = tl + track_w * self.cfg.volume as i32 / 100;
        FillRect(dc, &RECT { left: tl, top: ty - 3, right: fill_x, bottom: ty + 3 }, fill);
        let k = row_h / 4;
        FillRect(dc, &RECT { left: fill_x - k / 2, top: ty - k, right: fill_x + k / 2, bottom: ty + k }, knob);
        for b in [track, fill, knob] {
            DeleteObject(b);
        }
        text(pct_x, ty - th / 2, &format!("{}%", self.cfg.volume));
        SelectObject(dc, old_font);
        DeleteObject(font);
        self.volume_track = RECT { left: tl, top, right: tl + track_w, bottom };
    }

    /// The last message, for a moment: in the middle, a fifth of the way down the window
    /// (clear of the buttons along the top).
    unsafe fn draw_toast(&mut self, dc: HDC, w: i32, h: i32) {
        if self.toast.as_ref().is_some_and(|t| now(self.qpc_freq) > t.1) {
            self.toast = None;
            self.clear_borders = true;
        }
        let msg = match &self.toast {
            Some((msg, _)) => msg.as_str(),
            None if self.play == Play::Paused && !self.game_buttons_shown() => "Paused",
            None => return,
        };
        let row_h = self.layout().0;
        let face = wide("Segoe UI");
        let font = CreateFontW(row_h * 3 / 4, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, font);
        let v: Vec<u16> = msg.encode_utf16().collect();
        let mut sz = SIZE::default();
        GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz);
        let pad = row_h / 2;
        let top = h / 5 - (sz.cy + pad) / 2;
        let r = RECT { left: (w - sz.cx) / 2 - pad, top, right: (w + sz.cx) / 2 + pad, bottom: top + sz.cy + pad };
        let bg = CreateSolidBrush(rgb(0x28, 0x3C, 0x68));
        FillRect(dc, &r, bg);
        draw_border(dc, &r, row_h, BORDER);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
        TextOutW(dc, r.left + pad, r.top + pad / 2, v.as_ptr(), v.len() as i32);
        SelectObject(dc, old_font);
        DeleteObject(bg);
        DeleteObject(font);
    }

    /// Run one frame of the game and wait for its time slot.
    fn game_frame(&mut self) {
        let raw = self.xinput.poll();
        // With the Controls menu open the controllers work that, not the game.
        let in_menu = self.controls_menu.is_some();
        if in_menu {
            self.controls_pad(raw);
        }
        if self.play == Play::Paused {
            // The same picture again, with what's over it, at the usual pace.
            self.present();
            self.wait_for_next_frame();
            return;
        }
        let Some(s) = self.session.as_mut() else { return };
        for (player, raw) in raw.into_iter().enumerate() {
            let held = raw.filter(|_| !in_menu);
            let mut pad = held.map_or_else(session::Pad::default, |(b, x, y)| self.cfg.controls.pad(player, b, x, y));
            pad.connected = raw.is_some();
            s.set_pad(player, pad);
            if player == 0 {
                // Its buttons that type Amiga keys.
                s.set_buttons(held.map_or(0, |r| r.0));
            }
        }
        // Nothing to see or hear (start-up, loading, black pauses): run flat out, in
        // slices of about 15 ms so the window stays responsive, until the first frame
        // with a picture or a sound, which is shown and played as normal.
        let t0 = now(self.qpc_freq);
        let was_warp = self.warp;
        let mut blank_seen = false;
        // Fast-forward: several frames in the time of one (fewer if the PC can't).
        let want = if self.play == Play::Fast { crate::pacing::FAST } else { 1 };
        let mut ran = 0;
        self.audio_buf.clear();
        loop {
            if self.warp {
                self.audio_buf.clear();
                ran = 0;
            }
            let from = self.audio_buf.len();
            s.frame(&mut self.audio_buf, want);
            ran += 1;
            let blank = s.m.picture_blank();
            blank_seen |= blank;
            let quiet = blank && crate::pacing::is_silent(&self.audio_buf[from..]);
            self.quiet_frames = if quiet { self.quiet_frames.saturating_add(1) } else { 0 };
            self.warp = self.quiet_frames >= crate::pacing::QUIET_TO_WARP && !s.finished();
            self.begun |= !self.warp;
            if (!self.warp && ran >= want) || now(self.qpc_freq) - t0 > 0.015 {
                break;
            }
        }
        if want > 1 {
            let frame = self.audio_buf.len() / ran.max(1);
            self.audio_buf = crate::pacing::fast_sound(&self.audio_buf, frame, &mut self.fast_tail);
        }
        if was_warp {
            self.next_frame = now(self.qpc_freq);
        }
        self.view.update(s.m.display_area, blank_seen || std::mem::take(&mut self.cut_view));
        let finished = s.finished();
        // A floppy went in (the game asked for it, or F11): say which.
        let disk_news = s.disk_news();
        let volume = self.cfg.volume;
        if let Some(a) = self.audio.as_mut() {
            a.submit(&self.audio_buf, volume);
        }
        if let Some(msg) = disk_news {
            self.show_toast(msg);
        }
        self.present();
        if finished {
            self.end_game();
            return;
        }
        self.wait_for_next_frame();
    }

    /// Frame pacing: none while warping; by the display when locked to it (done in
    /// present), else by timer.
    fn wait_for_next_frame(&mut self) {
        if self.warp {
            self.next_frame = now(self.qpc_freq);
            return;
        }
        if self.refreshes.is_some() {
            return;
        }
        self.next_frame += 1.0 / FRAME_HZ;
        let t = now(self.qpc_freq);
        if t > self.next_frame + 0.1 {
            self.next_frame = t; // fell far behind (e.g. a dialog): don't try to catch up
        }
        loop {
            let left = self.next_frame - now(self.qpc_freq);
            if left <= 0.0 {
                break;
            }
            if left > 0.002 {
                unsafe { Sleep(((left - 0.0015) * 1000.0) as u32) };
            } else {
                std::hint::spin_loop();
            }
        }
    }
}

/// A title for a column `max_w` pixels wide: at most 40 characters (then "..."), and
/// shorter still, ending in "...", if that doesn't fit.
fn fit_title(dc: HDC, title: &str, max_w: i32) -> String {
    let width = |s: &str| -> i32 {
        let v: Vec<u16> = s.encode_utf16().collect();
        let mut sz = SIZE::default();
        unsafe { GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut sz) };
        sz.cx
    };
    let mut s = crate::launcher::short_title(title);
    if width(&s) <= max_w {
        return s;
    }
    let mut chars: Vec<char> = title.chars().take(crate::launcher::MAX_TITLE).collect();
    while !chars.is_empty() {
        chars.pop();
        s = format!("{}...", chars.iter().collect::<String>().trim_end());
        if width(&s) <= max_w {
            break;
        }
    }
    s
}

/// What the mouse is over in the game list (for highlights and the about panel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hover {
    None,
    Close,
    Help,
    Window,
    Back,
    Refresh,
    /// The search box's clear cross.
    SearchClear,
    /// Snapshot buttons (in a game) and the slots of their menu.
    Save,
    Load,
    Slot(usize),
    /// In a game: start it again.
    Restart,
    /// In the list: one of the selected game's snapshot slots.
    LaunchSlot(usize),
    /// A saved slot's red cross, and its "Delete?" button.
    SlotCross(SlotPlace, usize),
    SlotDelete(SlotPlace, usize),
    /// The Controls button, and the rows of its menu (action, keyboard or controller).
    Controls,
    /// The arrow beside it: the profiles.
    Profiles,
    ControlsCell(usize, bool),
    /// An Amiga key on the Controls menu's keyboard.
    AmigaKey(u8),
    /// The ReadMe or Manual button beside the selected game's title.
    Doc(Doc),
    /// In a floppy game: the disk button, and a disk in its list.
    DiskButton,
    DiskRow(usize),
    /// In a game: Pause (0) and Fast-forward (1).
    Play(usize),
    /// A game's star in the list (by index into its games).
    Star(usize),
    /// A game in the list (by index into its games).
    Game(usize),
    /// The Kickstart, WHDLoad or Games folder button (0, 1, 2).
    Folder(u8),
    /// The bin that clears a chosen folder (0-3, as Folder).
    FolderClear(u8),
    /// The Paths menu's button.
    Paths,
    /// The "Show WHDLoad options" tick box.
    Checkbox,
    /// The "Allow game continue" one.
    ContinueBox,
    /// The Load button under the selected game's title.
    LoadGame,
    /// The Continue button beside it.
    Continue,
    /// A speed's button.
    Speed(Speed),
    /// The volume slider.
    Volume,
    /// The list's scroll bar.
    Scroll,
    /// A letter's sideways scroll bar.
    HScroll(usize),
    /// The open ReadMe or Manual's scroll bar.
    DocScroll,
}

/// The list's footer (the selected game's title, speed and snapshot slots): lighter
/// than the list, as a COLORREF and as a picture's pixel (0x00RRGGBB).
const FOOTER_BG: u32 = 0x5C_3222;

/// How far the footer's contents sit below where they were first laid out, in eighths of
/// a row (5 pixels at 1080p); the game's title drops twice this.
const FOOTER_DROP: i32 = 1;
const FOOTER_PIXEL: u32 = 0x22_325C;

/// The about panel shown while the mouse is over the question mark.
const ABOUT: &[&str] = &[
    "An Amiga emulator that runs pre-installed WHDLoad",
    "games. Choose the ROM, WHDLoad and game paths",
    "first.",
    "",
    "Untrap the mouse and open the in-game UI with",
    "MMB. F12 exits the game and returns to this screen.",
    "",
    "Floppies work too so keep games in their own folder",
    "and name files as Disk 1, Disk 2 etc and Bootblock will",
    "automatically insert the correct one. When a disk choice",
    "is required press F11 or choose the floppy icon from the",
    "in-game UI.",
    "",
    "2 MB Chip RAM, 8 MB Fast RAM with AGA on an 030",
    "then choose the Speed as required.",
    "",
    "Change your monitor refresh rate Hz to a multiple of",
    "50 for best results.",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    /// Scroll bar, with the pointer's offset from the top of the thumb.
    Scroll(i32),
    /// A shelf's sideways scroll bar (shelf, pointer offset from the thumb's left).
    HScroll(usize, i32),
    Volume,
    /// The open ReadMe or Manual's scroll bar, with the pointer's offset from the thumb's top.
    Doc(i32),
}

thread_local! {
    static MOUSE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

pub fn run() {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."));
    // There is no console: report a crash in a dialog, and free the mouse first.
    std::panic::set_hook(Box::new(|info| {
        unsafe {
            ClipCursor(null());
        }
        message_box(null_mut(), &format!("The emulator stopped because of an internal error:\n\n{info}"), MB_OK | MB_ICONERROR);
    }));
    unsafe {
        SetProcessDpiAwarenessContext(-4isize as HANDLE); // per-monitor v2
        CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
        timeBeginPeriod(1);
    }
    let instance = unsafe { GetModuleHandleW(null()) };
    let class = wide("BootblockWindow");
    let title = wide(TITLE);
    // Bootblock's icon (put in the .exe by build.rs: resource 1), at the sizes Windows
    // wants for the taskbar and the title bar.
    let icon = |metric: i32| unsafe {
        let side = GetSystemMetrics(metric);
        LoadImageW(instance, 1 as *const u16, IMAGE_ICON, side, side, 0) as HICON
    };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon(SM_CXICON),
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW as *const u16) },
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
        hIconSm: icon(SM_CXSMICON),
    };
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 640, 480, null_mut(), null_mut(), instance, null_mut());
        // Cover the whole monitor (borderless fullscreen).
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let r = mi.rcMonitor;
        SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER);
        hwnd
    };
    if hwnd.is_null() {
        message_box(null_mut(), "Could not create the window.", MB_OK | MB_ICONERROR);
        return;
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        let rid = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: 0, hwndTarget: hwnd };
        RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
        HOOK.with(|h| h.set(SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_hook, instance, 0)));
    }

    let (roms, cfg) = setup(&exe_dir);
    let whdloads = cfg.whdload.as_deref().map(machine::whdload::find_whdload).unwrap_or_default();
    let games_dir = cfg.games.clone();
    let floppies_dir = cfg.floppies.clone();
    let kick_missing = config::missing_in(cfg.roms.as_deref(), roms.as_ref());
    let refreshes = smooth_refresh();
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let mut app = App {
        hwnd,
        roms,
        kick_missing,
        whdloads,
        launcher: Launcher::with_favourites(list_games(games_dir.as_deref(), floppies_dir.as_deref()), &cfg.favourites),
        games_dir,
        floppies_dir,
        kick_button: RECT::default(),
        whdload_button: RECT::default(),
        games_button: RECT::default(),
        floppies_button: RECT::default(),
        paths_button: RECT::default(),
        paths_open: false,
        folder_clear: [RECT::default(); 4],
        search_box: RECT::default(),
        search_clear: RECT::default(),
        close_button: RECT::default(),
        help_button: RECT::default(),
        window_button: RECT::default(),
        refresh_button: RECT::default(),
        hover: Hover::None,
        hover_heading: None,
        mouse_pos: (0, 0),
        cfg,
        exe_dir,
        checkbox: RECT::default(),
        continue_box: RECT::default(),

        speed_buttons: [RECT::default(); 3],
        load_button: RECT::default(),
        continue_button: RECT::default(),
        continue_cross: RECT::default(),
        begun: false,

        game_speed_buttons: [RECT::default(); 3],
        play_buttons: [RECT::default(); 2],
        play: Play::Normal,
        fast_tail: Vec::new(),
        controls_menu: None,
        delete_confirm: None,
        doc_files: None,
        doc_buttons: [RECT::default(); 2],
        doc_panel: None,
        swallow_double: false,
        dragging: None,
        volume_track: RECT::default(),
        launch_slots: None,
        launch_slot_rects: Vec::new(),
        warp: false,
        quiet_frames: 0,
        refreshes,
        scaler: Scaler::default(),
        view: AutoView::new(machine::SCREEN_W as u32, machine::SCREEN_H as u32),
        last_dest: (0, 0, 0, 0),
        session: None,
        audio: None,
        xinput: XInput::load(),
        active: true,
        cursor_hidden: false,
        mouse_released: false,
        snap_menu: None,
        disk_menu: None,
        pick: None,
        pick_typed: false,
        swallow_up: Vec::new(),
        toast: None,
        cut_view: false,
        back: None,
        overlaid: false,
        restart_icon: None,
        redraw: true,
        clear_borders: true,
        audio_buf: Vec::new(),
        next_frame: 0.0,
        vsync_at: 0.0,
        qpc_freq: freq as f64,
    };
    // Something the games need is missing: the Paths menu opens to say so.
    app.paths_open = !app.paths_ready();
    if app.cfg.windowed {
        app.apply_window_mode();
    }
    // Started with a game folder on the command line (or dropped onto the program)?
    if let Some(arg) = std::env::args_os().nth(1) {
        if let Some(g) = machine::whdload::game_in_dir(Path::new(&arg)) {
            app.launcher = Launcher::with_favourites(vec![g], &[]);
            app.start_game();
        }
    }

    'main: loop {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    break 'main;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // (For the messages to come: only while a game is in the window in front.)
        // (Also with the Controls menu open, which shows keys as they're pressed.)
        let in_game = (app.session.is_some() || app.controls_menu.is_some()) && app.active;
        if !in_game && KEYS_FROM_HOOK.with(Cell::get) {
            HOOK_HELD.with(|h| *h.borrow_mut() = [false; 512]);
        }
        KEYS_FROM_HOOK.with(|f| f.set(in_game));
        while let Some(e) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
            if !app.handle(e) {
                app.leave_game();
                if app.cfg.windowed {
                    app.remember_window();
                    app.cfg.save(&app.exe_dir).ok();
                }
                app.set_capture(false);
                unsafe { DestroyWindow(hwnd) };
                continue 'main; // WM_DESTROY posts WM_QUIT
            }
        }
        if app.session.is_some() && app.active {
            app.game_frame();
        } else {
            if app.redraw {
                if app.session.is_some() {
                    app.present();
                    app.redraw = false;
                } else {
                    app.draw_launcher();
                }
            }
            if app.controls_menu.is_some() {
                // The Controls menu may be waiting for a controller button: look ~60
                // times a second rather than only when a message comes.
                let pads = app.xinput.poll();
                app.controls_pad(pads);
                unsafe { Sleep(15) };
            } else {
                unsafe { WaitMessage() };
            }
        }
    }
    unsafe {
        let h = HOOK.with(Cell::get);
        if !h.is_null() {
            UnhookWindowsHookEx(h);
        }
        timeEndPeriod(1);
    }
}

/// Refreshes per emulated frame when the display's refresh rate is a multiple of 50 Hz,
/// so frames can be paced by the display itself (else by timer). The rate is the user's
/// to set (the about panel recommends a multiple of 50); it's never changed here.
fn smooth_refresh() -> Option<u32> {
    let mut cur = DEVMODEW::default();
    if unsafe { EnumDisplaySettingsW(null(), ENUM_CURRENT_SETTINGS, &mut cur) } == 0 {
        return None;
    }
    crate::pacing::refreshes_per_frame(cur.dmDisplayFrequency)
}

#[cfg(test)]
mod window_tests {
    use super::*;

    /// On every shape of screen from 5:4 to 32:9, of any size, the header's left and right
    /// halves keep apart with the volume between them, and the sides are never cramped.
    #[test]
    fn header_fits_any_shape() {
        for h in [600, 768, 1080, 1440, 2160] {
            for w in (h * 5 / 4..=h * 32 / 9).step_by(7) {
                let row_h = (h / 26).max(16);
                let margin = super::side_margin(w, row_h);
                assert!(margin >= row_h * 3 / 2 && margin <= w / 12, "{w}x{h}: {margin}");
                let (bsz, gap) = (row_h * 6 / 5, row_h / 3);
                // The title at its widest, Paths and Refresh; and the buttons at the right,
                // with the percentage before them.
                let left = margin + row_h * 13 + row_h / 2 + row_h * 3 + row_h / 4 + bsz;
                let help = w - margin - 2 * bsz - 3 * gap - bsz - row_h * 2 / 3 - bsz;
                let pct = help - row_h / 2 - gap - row_h * 7 / 4;
                let fit = super::volume_fit(pct - gap - (left + gap), row_h, row_h * 19 / 10 + gap);
                let (track, labelled) = fit.unwrap_or_else(|| panic!("{w}x{h}: no volume"));
                let label = if labelled { row_h * 19 / 10 + gap } else { 0 };
                assert!(pct - gap - track - label >= left + gap, "{w}x{h}");
                if w * 10 >= h * 15 {
                    assert!(labelled && track == row_h * 5, "{w}x{h}: {track} {labelled}");
                }
            }
        }
        // 16:9 is as it always was.
        assert_eq!(super::side_margin(1920, 1080 / 26), 160);
        assert_eq!(super::side_margin(3840, 2160 / 26), 320);
    }

    /// The row under the header fits the screen's shape: all of it full size on a wide one.
    #[test]
    fn options_row_fits() {
        let row_h = 1080 / 26;
        let boxes = row_h * 27 / 2;
        for (w, search, speeds) in [(2560, 9, 11), (1920, 9, 11), (1728, 8, 11), (1620, 8, 11), (1440, 5, 11)] {
            let room = w - 2 * super::side_margin(w, row_h);
            let (gap, search_w) = super::options_row(room, row_h, boxes);
            assert!(search_w >= row_h * search, "{w}: search {search_w}");
            assert!(room - search_w - 3 * gap - boxes >= row_h * speeds, "{w}: speeds {}", room - search_w - 3 * gap - boxes);
        }
    }

    /// A slot's "Delete?" button is on its picture and clear of its cross, whatever the size.
    #[test]
    fn delete_buttons_keep_apart() {
        for row_h in 16..90 {
            for th in row_h * 3 / 2..=row_h * 3 {
                let thumb = super::RECT { left: 100, top: 50, right: 100 + th * 4 / 3, bottom: 50 + th };
                let (x, b) = (super::slot_cross(thumb, row_h), super::slot_confirm(thumb, row_h));
                assert!(b.top - 2 > x.bottom, "row {row_h}, picture {th}");
                assert!(b.bottom + 2 <= thumb.bottom && b.bottom - b.top >= row_h / 2, "row {row_h}, picture {th}");
                assert!(x.right == thumb.right && x.top == thumb.top);
            }
        }
    }

    #[test]
    fn resizing_keeps_the_screen_shape() {
        let frame = (16, 39);
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        let inside = |x: RECT| (x.right - x.left - frame.0, x.bottom - x.top - frame.1);
        // Dragging the right edge to a 1280 wide inside: 16:9 makes it 720 high.
        let none = (0, 0);
        let a = keep_aspect(r(100, 100, 100 + 1280 + 16, 100 + 500), WMSZ_RIGHT, frame, (1920, 1080), none);
        assert_eq!((a.left, a.top, inside(a)), (100, 100, (1280, 720)));
        // Dragging the bottom edge: the width follows.
        let b = keep_aspect(r(100, 100, 900, 100 + 360 + 39), WMSZ_BOTTOM, frame, (1920, 1080), none);
        assert_eq!(inside(b), (640, 360));
        // The top-left corner: the bottom-right corner stays where it is.
        let c = keep_aspect(r(50, 10, 1000, 800), WMSZ_TOPLEFT, frame, (1920, 1080), none);
        assert_eq!((c.right, c.bottom), (1000, 800));
        assert_eq!(inside(c).1, inside(c).0 * 1080 / 1920);
    }

    #[test]
    fn windows_stay_readable() {
        let frame = (16, 39);
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        let inside = |x: RECT| (x.right - x.left - frame.0, x.bottom - x.top - frame.1);
        let min = (1280, 720);
        // Dragged smaller from any side: stops at 1280 x 720, the far side staying put.
        let a = keep_aspect(r(100, 100, 100 + 640 + 16, 100 + 360 + 39), WMSZ_BOTTOMRIGHT, frame, (1920, 1080), min);
        assert_eq!((a.left, a.top, inside(a)), (100, 100, (1280, 720)));
        let b = keep_aspect(r(900, 500, 1500, 900), WMSZ_TOPLEFT, frame, (1920, 1080), min);
        assert_eq!((b.right, b.bottom, inside(b)), (1500, 900, (1280, 720)));
        let c = keep_aspect(r(100, 100, 600, 300), WMSZ_TOP, frame, (1920, 1080), min);
        assert_eq!((c.bottom, inside(c)), (300, (1280, 720)));
        // A 16:10 screen: 720 high would be 1152 wide, so 1280 wide sets it (800 high).
        let d = keep_aspect(r(0, 0, 300, 200), WMSZ_RIGHT, frame, (1920, 1200), min);
        assert_eq!(inside(d), (1280, 800));
        // Bigger is untouched.
        let e = keep_aspect(r(0, 0, 1600 + 16, 0), WMSZ_RIGHT, frame, (1920, 1080), min);
        assert_eq!(inside(e), (1600, 900));
        // The minimum: 1280 x 720 at 100%, scaled with Windows' scaling, within the desktop.
        assert_eq!(min_client(96, (2560, 1400), frame), (1280, 720));
        assert_eq!(min_client(144, (3840, 2100), frame), (1920, 1080));
        // 150% on a 1080p desktop: three quarters of it at most (741 high, 16:9).
        assert_eq!(min_client(144, (1920, 1040), frame), (1317, 741));
        assert_eq!(min_client(96, (1366, 728), frame), (901, 507), "a small laptop: still smaller than its screen");
    }
}

#[cfg(test)]
mod speed_label_tests {
    use super::*;

    #[test]
    fn speed_names() {
        assert_eq!(SPEEDS.map(speed_text), ["7 MHz", "14 MHz", "Max"]);
    }

    /// The speed buttons fill their strip side by side, and only a click on one chooses it.
    #[test]
    fn speed_button_places() {
        let b = speed_buttons(RECT { left: 100, top: 10, right: 402, bottom: 50 }, 2);
        for (x, speed) in [(99, None), (100, Some(Speed::Fixed7)), (199, Some(Speed::Fixed7)), (200, Some(Speed::Fixed)), (299, Some(Speed::Fixed)), (300, Some(Speed::Max)), (399, Some(Speed::Max)), (402, None)] {
            assert_eq!(speed_at(&b, x, 30), speed, "{x}");
        }
        assert_eq!(speed_at(&b, 150, 9), None);
        assert_eq!(speed_at(&b, 150, 50), None);
        // Not drawn yet: nothing to click.
        assert_eq!(speed_at(&[RECT::default(); 3], 0, 0), None);
    }
}

#[cfg(test)]
mod icon_preview {
    /// Writes the refresh icon at a few sizes to AMIGA_ICON_PREVIEW (a PNG path).
    #[test]
    fn refresh_icon_preview() {
        let Ok(path) = std::env::var("AMIGA_ICON_PREVIEW") else { return };
        let sizes = [24, 32, 43, 64];
        let (w, h) = (sizes.iter().sum::<i32>() * 4 + 40, 64 * 4);
        let mut img = vec![0x10_1830u32; (w * h) as usize];
        let mut x0 = 0;
        for s in sizes {
            let icon = match std::env::var("AMIGA_ICON_KIND").as_deref() {
                Ok("readme") => super::doc_icon(s, super::Doc::ReadMe, 0x28_3C68, 2, 0x10_1830),
                Ok("readme_lit") => super::doc_icon(s, super::Doc::ReadMe, 0x30_60B0, 2, 0x10_1830),
                Ok("manual") => super::doc_icon(s, super::Doc::Manual, 0x28_3C68, 2, 0x10_1830),
                Ok("manual_lit") => super::doc_icon(s, super::Doc::Manual, 0x30_60B0, 2, 0x10_1830),
                Ok("search") => super::search_icon(s, 0x90_A0C0, 0x18_2240),
                Ok("floppy") => super::floppy_icon(s, 0x10_1830),
                Ok("bin") => super::bin_icon(s, 0x90_A0C0, 0x10_1830),
                Ok("floppy_sel") => super::floppy_icon(s, 0x30_60B0),
                // The program's icon, over the taskbar's dark grey.
                Ok("program") => crate::icon_art::b_icon(s as u32)
                    .iter()
                    .map(|&p| {
                        let a = p >> 24;
                        let ch = |sh: u32| ((((p >> sh) & 0xFF) * a + 0x20 * (255 - a)) / 255) << sh;
                        ch(16) | ch(8) | ch(0)
                    })
                    .collect(),
                _ => super::refresh_icon(s, 0xFF_FFFF, 0x28_3C68),
            };
            for y in 0..s * 4 {
                for x in 0..s * 4 {
                    img[(y * w + x0 + x) as usize] = icon[((y / 4) * s + x / 4) as usize];
                }
            }
            x0 += s * 4 + 10;
        }
        std::fs::write(path, machine::png::encode(&img, w as usize, h as usize, 1)).unwrap();
    }
}

#[cfg(test)]
mod folder_tests {
    /// A floppies folder lists its game folders, or is one game's folder itself.
    #[test]
    fn floppy_games_are_listed() {
        let root = std::env::temp_dir().join(format!("bootblock-floppies-{}", std::process::id()));
        let game = root.join("Floppies").join("Liberation");
        std::fs::create_dir_all(&game).unwrap();
        for n in ["Lib (Disk 2 of 2).adf", "Lib (Disk 1 of 2).adf"] {
            std::fs::write(game.join(n), b"DOS\0").unwrap();
        }
        let list = super::list_games(None, Some(&root.join("Floppies")));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title(), "Liberation");
        assert!(list[0].floppies[0].ends_with("Lib (Disk 1 of 2).adf"));
        assert_eq!(super::list_games(None, Some(&game)).len(), 1);
        std::fs::remove_dir_all(&root).ok();
    }
}
