# Bootblock

An Amiga emulator for Windows 11 that runs WHDLoad and floppy games. It emulates one
machine, an A1200 with a 68030 and extra memory, so there is nothing to configure: tell
it where your files are, pick a game and play.

- AGA A1200 (PAL), 68030, 2 MB chip + 8 MB fast RAM
- Three speeds: 7 MHz (A500), 14 MHz (A1200) and Max
- Leave any game and continue from where you were
- Three snapshot slots per game; saves and high scores are kept
- Floppy games load at turbo speed, with disks swapped for you
- Keyboard, mouse and Xbox-style controllers, with remappable controls
- One small program: no installer and no dependencies

## Getting started

You supply these; none are included:

- **Kickstart ROMs**, from your own Amiga or Amiga Forever: `kick34005.A500.rom` and
  `kick40068.A1200.rom`. They're recognised by content, so the names don't matter.
  If yours are from Amiga Forever, keep its `rom.key` file with them.
- **Their `.RTB` files**, `kick34005.A500.RTB` and `kick40068.A1200.RTB`, from
  [SKick](https://aminet.net/package/util/boot/skick346) on Aminet.
- **WHDLoad**, free from [whdload.de](https://www.whdload.de/), unpacked.
- **Games**: a folder for each, installed for WHDLoad or as floppy disk images.

Put `Bootblock.exe` in a folder you can write to (not `Program Files`) and run it.
Choose your folders from the **Paths** menu; anything missing is shown in red. Folders
named `ROMs`, `WHDLoad`, `Games` and `Floppies` beside the program are found by
themselves.

For smooth scrolling, set your monitor to 50, 100, 150 or 200 Hz.

## The games list

- Type to search. Double-click a game or press Enter to play.
- Point at a game and click its star to add it to **Favourites** at the top of the list.
- Click a letter heading to jump to another letter.
- **Load** starts a game afresh. Tick **Allow game continue** and each game also remembers
  where you leave it: **Continue** goes on from there, and its red cross forgets it.
- Below the list are the selected game's ReadMe, Manual and snapshots. Click a snapshot
  to carry on from it.
- **Show WHDLoad options** opens WHDLoad's own options (trainers and so on) before a game.

**Speed** applies to every game. Leave it on Max, and try 14 MHz or 7 MHz if an older
game runs too fast.

## In a game

| Key | Does |
| --- | --- |
| F12 | Back to the list |
| Middle mouse button | Lets the mouse go and shows the buttons: speed, pause, 2x fast-forward, volume, snapshots, restart, controls |
| F11 | Choose a disk (floppy games) |
| Windows keys | Amiga keys |
| End or Insert | Help |

The joystick is a controller (D-pad or left stick, A and B to fire) or the numeric
keypad (8, 4, 5, 6 to move, 0 and `.` to fire). Plug in a second controller for player 2;
it takes the mouse's port, and using the mouse takes it back.

Change any of it from the **Controls** button, where you can also put Amiga keys on
controller buttons and, with two controllers plugged in, switch to player 2's. Profiles
keep different sets of controls (**WASD** is included): the arrow beside the button
switches between them.

## Floppy games

Give each game its own folder of `.adf` files (or `.zip` files with one `.adf` in each)
and name them Disk 1, Disk 2 and so on. Bootblock starts from the first and usually swaps
disks by itself; if a game still asks for one, press F11 (a wrong pick is usually put right
for you). Saves go to a `Saves` folder beside the disks, and your original files are never
changed.

## Good to know

- Settings (`bootblock.cfg`) and snapshots are kept beside the program, so you can copy
  the whole folder to another PC.
- A snapshot needs the WHDLoad version it was made with. When you update WHDLoad, keep the
  old one in the same folder under another name, such as `WHDLoad.old`.
- Copy-protected disk images (IPF, extended ADF) and programs that need an FPU aren't
  supported.
- Timing is close to a real Amiga's but not cycle-exact.

## Building

With [Rust](https://rustup.rs/) installed:

```
cargo build --release
```

The program is `target\release\Bootblock.exe`. For a faster one, `pgo-build.ps1` tunes the
build by playing a dozen of your games first.

## Licence

Copyright © 2026 Skumball. Free software under the GNU General Public License, version 3
or later, without any warranty: see `LICENSE`. Kickstart, WHDLoad and the games belong to
their owners.
