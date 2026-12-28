# Bootblock

A WHDLoad-focused Amiga emulator for Windows 11, written in Rust with no external
crates. It emulates one machine, an A1200 with a 68030 and fast RAM, so there is
nothing to configure beyond a few folders: your Kickstart ROMs, WHDLoad, your games and
(if you have any) your floppy games.

- A1200, AGA chipset, PAL; 2 MB chip RAM + 8 MB fast RAM
- 68030 (no FPU), its speed set for every game with three buttons (beside Show
  WHDLoad options in the list, or in a game with the mouse let go):
  - **7 MHz** (fixed): about an A500's speed, a 68000 on a 16-bit bus
    (SysInfo: about 537 Dhrystones vs 528-539 on a real A500 or A600), for older games
    that run too fast even at 14 MHz. The overall speed, not cycle-exact timing.
  - **14 MHz** (fixed): a stock A1200, memory as slow as chip RAM
    (SysInfo: 1695 Dhrystones vs 1710 on a real one), for games that run too fast.
  - **Max** (the setting at first): as fast as your PC keeps up with.
    Every game climbs from 56 to 168 MHz; one that would show more pictures with more
    speed (3D games above all) goes on climbing, up to 336 MHz. The PC's clock is looked
    at many times a frame, so it backs off before sound or picture would suffer. The CPU
    also gets a quicker way to chip RAM (a write buffer, so it carries on while a write
    finishes). DMA, custom chips and CIAs keep real timing, so music, timers
    and the 50 Hz frame are unchanged.
- Chip-bus sharing between CPU, copper and bitplanes, display changes placed along the
  line, full sprite collisions, Gayle IDE
- Three snapshot slots per game, saves and high scores written back to the game folder
- Floppy games too: a folder of `.adf` disk images (or `.zip`s with one inside) boots
  from its first disk, loads at turbo speed, and has the next disk put in when the game
  asks for it

## Quick start

`Bootblock.exe` needs no installing. Put it in a folder you can write to (not
`C:\Program Files`) with these beside it:

```
Bootblock\
  Bootblock.exe
  ROMs\       kick40068.A1200.rom, kick34005.A500.rom,
              kick40068.A1200.RTB, kick34005.A500.RTB
  WHDLoad\    the WHDLoad user package from whdload.de, unpacked
  Games\      one folder per WHDLoad game, e.g. Games\CannonFodder\
  Floppies\   one folder per floppy game, e.g. Floppies\Liberation\ with its
              disk images (.adf, or .zip with an .adf inside)
```

Run it, pick a game, press Enter. F12 returns to the list. Folders kept elsewhere are
chosen from the **Paths** menu beside the title (ROM, WHDLoad, WHDLoad games, Floppy
games); missing ROM files are listed in red beside the ROM path
(the A500's, then the A1200's). Until everything needed is there the Paths button is
red and the menu opens by itself at start. The grey bin at the
end of a chosen path clears it. The floppy games are listed together with the WHDLoad
ones.

**Not included:**
- **Kickstart ROMs**: from your own Amiga or Amiga Forever. They're recognised by
  content, whatever their names, and an Amiga Forever `rom.key` beside an encrypted ROM
  is used automatically. Kickstart 1.3 is only needed by games whose install runs it
  (Another World, Wing Commander…). The `.RTB` files come from SKick on Aminet
  (`util/boot/skick346.lha`).
- **WHDLoad**: Bert Jahn's, free to use from https://www.whdload.de/. Bootblock runs
  its `C/WHDLoad` and shows the version found. A snapshot needs the WHDLoad version it
  was made with, so when updating, keep the old one in the folder under another name
  (`WHDLoad.old`, say).

Settings live in `bootblock.cfg` beside the program, and snapshots in a `snapshot`
folder, so the whole `Bootblock` folder can be copied to another PC.

For smooth scrolling, set your monitor to a multiple of 50 Hz (50, 100, 150 or
200 Hz). Bootblock then paces each frame to the display; at other rates it uses a
timer.

## Using it

**The list**
- Games sit on letter shelves, ten to a column, four columns across; a letter with
  more gets its own sideways scroll bar. Titles come from folder names, made readable
  (`AlienBreed3D2AGA` → "Alien Breed 3D 2 AGA"; styled names like `WiZKiD` stay as
  they are).
- **Type to search**: results update with each letter, in one column, matching title
  or folder name. Esc or the cross clears it, leaving the game you found selected.
- Arrows, Page Up/Down and Home/End move; Enter, double-click or Load plays; click a letter
  heading to jump to another letter.
- Under the selected title: its speed, ⓘ / book buttons to read its ReadMe or
  Manual, and its three snapshot slots (click one to start from it; the red cross
  deletes).
- Top right: volume, ? (about), the Controls menu (joystick icon), window/full screen,
  quit. The window keeps the screen's shape and won't go below 1280 × 720.
- "Show WHDLoad options" opens WHDLoad's own window (trainers, options) before each
  game.

**In a game**
- Middle mouse button lets the mouse go: back, restart, snapshot save/load,
  window/full screen, close, volume, and the speed buttons appear.
- Joystick (port 2): an Xbox-style controller (D-pad or left stick, A fire, B second
  button) or keypad 8/5/4/6 with 0 and `.` for the buttons. Both can be remapped in
  the Controls menu, whose second profile, **WASD**, moves with W/A/S/D and fires
  with keypad 4 and 8 instead.
- The Controls menu also shows the whole Amiga keyboard: click an Amiga key, then press
  a PC key or controller button to type it (say, controller Y for Space). Each Amiga
  key holds up to two, in any mix; pressing one it already has takes it off, and a
  third replaces the older. Keys are coloured by what types them: blue a PC key, green
  a controller button, split corner to corner for two, dark for nothing (the keypad
  keys the joystick uses, until given something). The line below names what types the
  key under the mouse, and pressing any key or button (Esc too) lights up the joystick
  box and Amiga keys it works; the cross at the top right or Close shuts the menu.
- Profiles (bottom left of the Controls menu) keep whole sets of controls to switch
  between, say one with a pinball game's flippers on the controller's bumpers: ‹ and ›
  switch, + adds a copy of the one in use, − deletes it, and clicking the name renames
  it (Enter keeps it). Right-clicking the Controls button lists them for a quick
  switch, in the list and in a game. Defaults resets only the profile in use. All are kept in
  `bootblock.cfg`, with the one in use. Kept in `bootblock.cfg`; Defaults puts everything back.
- Mouse is port 1. Windows keys are the Amiga keys; Delete is Del, End or Insert is Help.
- In a game, keys are read straight from the keyboard, so several held together all
  count (both flippers on the two Shift keys in Pinball Fantasies) and reach the Amiga
  within a millisecond of each other, as on the real keyboard.

**Good to know**
- Tool types in a game's icon (`CUSTOM1`, `DATA`, `NoCache`…) are passed to WHDLoad,
  as on a real Amiga.
- WHDLoad runs with the 030's instruction cache on (`Cache`), as on a real 030 card:
  3D games run up to half as fast again. `NoCache` in the icon turns it off.
- Folders of plain Amiga programs (no slave) are listed too and booted directly.
  So are hard-disk installs started by an IconX script; its Assign lines work through
  a small Assign of Bootblock's own (assigning a path, or REMOVE).
- Blank, silent stretches (loading, start-up) run flat out; you rarely wait.

**Floppy games**
- Keep floppy games in their own folders, inside the folder chosen with **Floppy
  games** in the Paths menu. A game folder with `.adf` images, or `.zip`s each
  holding one, and nothing else to run is listed as a floppy game (one among the
  WHDLoad games is listed too), with a small stack of two disks after its title.
- No WHDLoad and no hard disk: it boots from disk 1 in DF0:, as on a real A1200 with
  nothing else attached.
- Name the disks as Disk 1, Disk 2 etc and Bootblock will automatically insert the
  correct one. They are put in order by that number (`(Disk 2 of 5)`, `Disk2` and
  `Disk_2_of_5` work too); names without a number come after, alphabetically.
- When the game asks for another disk, by its volume name (`CaptiveII_Disk2:`) or with
  AmigaDOS's "Please insert volume" requester, that disk goes in by itself and a note
  at the top says which.
- When a disk choice is required (for games that ask with a loader of their own),
  press F11 or choose the floppy icon from the in-game untrapped UI (middle button;
  it's below the snapshot buttons). Either opens a list of the disks, headed with the
  game's folder name, the one in the drive marked: pick one with the cursor keys and
  Enter, or click it. Esc or F11 closes the list.
- Loading is turbo: a track is read the moment it is asked for, not over the 200 ms a
  real disk takes to turn. A full disk loads in seconds.
- Disks the game writes to (saves) are kept in a `Saves` folder inside the game's
  folder and used from then on; the original images are never changed.
- Images must be standard AmigaDOS-format tracks (plain `.adf`); copy-protected disk
  formats (extended ADF, IPF) aren't read.
- The picture is cropped to what the game shows and scaled with crisp, even pixels.

## Building

```
cargo build --release          # target\release\Bootblock.exe
cargo test --release
```

The program's icon (a white B on blue) is drawn by `crates/frontend/build.rs` and built
into the .exe with the Microsoft (MSVC) toolchain; nothing else is needed for it.

`pgo-build.ps1` builds with profile-guided optimisation: it plays a dozen of
your games for a minute each at 7 MHz, 14 MHz and Max, then rebuilds. Games run identically on about a quarter
less CPU time.

The workspace is split into `m68030` (CPU), `chipset` (AGA, Paula, CIAs, Gayle),
`storage` (FFS and RDB writer and reader, zip reader), `snap` (snapshot format), `machine` (memory
map, timing, floppy drive, WHDLoad disk builder) and `frontend` (the Windows program, written
directly against Win32).

`bootblock-headless` runs the emulator without a window for testing:

```
bootblock-headless --kick kick40068.A1200 --whdload WHDLoad --game Games/Zool \
    --frames 2000 --screenshot title.png
```

It takes scripted input (`--fire`, `--joy`, `--key`, `--type`, `--mouse`), saves and loads
snapshots, and has tracing aids (`AMIGA_REG_TRACE`, `AMIGA_COPPER_TRACE` and more; see
the top of `bootblock-headless.rs`).

## How it's tested

A set of 27 games, AGA and OCS (Alien Breed 2 and 3D 2, Apidya, Cannon Fodder, Golden
Axe, James Pond 2, Lionheart, Soccer Kid, Superfrog, Zeewolf among them), is played
through after every emulation change and compared picture by picture, so fixing one
game doesn't break another. Fixes are always to the emulation itself, never
game-specific.

## Known gaps

- The blitter's own bus slots and sprite/audio/refresh DMA aren't modelled in bus
  sharing; blits finish over the right time but are worked out at once.
- Switching lores to hires part-way along a line isn't exact.
- Instruction timing is approximate; no FPU, no MMU translation.
- The floppy drive is DF0: only, and reads AmigaDOS-format tracks only.
- Games on floppies that ask for a disk with their own loader (not through AmigaDOS)
  need the disk picked from the F11 list.

## Licence

Copyright © 2026 Skumball.

Bootblock is free software: you can redistribute it and/or modify it under the terms
of the GNU General Public License as published by the Free Software Foundation, either
version 3 of the License, or (at your option) any later version. It is distributed in
the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied
warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General
Public License (`LICENSE`) for more details.

Kickstart ROMs, WHDLoad (© Bert Jahn) and the games are not part of Bootblock and are
not included.
