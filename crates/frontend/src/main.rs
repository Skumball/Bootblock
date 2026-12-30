//! Bootblock for Windows: a fixed A1200 (AGA, PAL) with a 68030 and fast RAM that lists
//! the WHDLoad games in a folder and runs them fullscreen. WHDLoad itself is built in.
//!
//! Controls: Enter starts the selected game; F12 (or the game's WHDLoad quit key) returns
//! to the list, saving any files the game changed; Esc in the list quits. The mouse is
//! the Amiga mouse; an Xbox-style controller (or the keypad: 8/5/4/6, 0 = fire; or W/A/S/D with the WASD profile) is the
//! joystick. The Windows keys are the Amiga keys.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod config;
mod amiga_keys;
mod controls;
mod docs;
#[cfg_attr(not(test), allow(dead_code))]
mod icon_art;
mod keymap;
mod launcher;
mod pacing;
mod pick;
mod scale;
mod session;
mod snapshots;
mod win32;

fn main() {
    #[cfg(windows)]
    app::run();
    #[cfg(not(windows))]
    {
        // Never runs here, but keeps unused-code warnings the same as on Windows.
        if std::env::var_os("BOOTBLOCK_NEVER").is_some() && false {
            app::run();
        }
        eprintln!("Bootblock is the Windows frontend. On this system use bootblock-headless instead.");
        std::process::exit(1);
    }
}
