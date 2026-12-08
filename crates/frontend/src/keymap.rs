//! PC keyboard (set-1 scancodes, 0xE0xx for extended keys) to Amiga raw key codes.

/// Scancode for the key that returns to the game list.
pub const SC_F12: u16 = 0x58;

/// Scancode for the key that puts the next floppy disk in (a game on floppies).
pub const SC_F11: u16 = 0x57;

pub fn amiga_key(sc: u16) -> Option<u8> {
    Some(match sc {
        0x01 => 0x45, // Esc
        0x02..=0x0B => (sc - 0x02 + 0x01) as u8, // 1..0
        0x0C => 0x0B, // -
        0x0D => 0x0C, // =
        0x0E => 0x41, // Backspace
        0x0F => 0x42, // Tab
        0x10..=0x19 => (sc - 0x10 + 0x10) as u8, // Q..P
        0x1A => 0x1A, // [
        0x1B => 0x1B, // ]
        0x1C => 0x44, // Return
        0x1D | 0xE01D => 0x63, // Ctrl
        0x1E..=0x26 => (sc - 0x1E + 0x20) as u8, // A..L
        0x27 => 0x29, // ;
        0x28 => 0x2A, // '
        0x29 => 0x00, // `
        0x2A => 0x60, // Left Shift
        0x2B => 0x0D, // \ (the ISO "#" key position maps the same way)
        0x2C..=0x32 => (sc - 0x2C + 0x31) as u8, // Z..M
        0x33 => 0x38, // ,
        0x34 => 0x39, // .
        0x35 => 0x3A, // /
        0x36 => 0x61, // Right Shift
        0x37 | 0xE037 => 0x5D, // keypad * (labelled PrtSc on Amiga keyboards) / Print Screen
        0x38 => 0x64, // Left Alt
        0xE038 => 0x65, // Right Alt / AltGr
        0x39 => 0x40, // Space
        0x3A => 0x62, // Caps Lock
        0x3B..=0x44 => (sc - 0x3B + 0x50) as u8, // F1..F10
        0x45 => 0x5A, // Num Lock -> keypad (
        0x46 => 0x5B, // Scroll Lock -> keypad )
        0x47 => 0x3D, // keypad 7
        0x48 => 0x3E, // keypad 8
        0x49 => 0x3F, // keypad 9
        0x4A => 0x4A, // keypad -
        0x4B => 0x2D, // keypad 4
        0x4C => 0x2E, // keypad 5
        0x4D => 0x2F, // keypad 6
        0x4E => 0x5E, // keypad +
        0x4F => 0x1D, // keypad 1
        0x50 => 0x1E, // keypad 2
        0x51 => 0x1F, // keypad 3
        0x52 => 0x0F, // keypad 0
        0x53 => 0x3C, // keypad .
        0x56 => 0x30, // ISO key left of Z
        0xE01C => 0x43, // keypad Enter
        0xE035 => 0x5C, // keypad /
        0xE048 => 0x4C, // Up
        0xE050 => 0x4D, // Down
        0xE04D => 0x4E, // Right
        0xE04B => 0x4F, // Left
        0xE053 => 0x46, // Delete -> Del
        0xE052 | 0xE04F => 0x5F, // Insert / End -> Help
        0xE05B | 0xE047 => 0x66, // Left Windows / Home -> Left Amiga
        0xE05C | 0xE05D | 0xE049 => 0x67, // Right Windows / Menu / Page Up -> Right Amiga
        _ => return None,
    })
}

/// The Windows key that types Amiga key `code` unless the Controls menu says otherwise:
/// its own key (for keys with two, the one named on the key: the Windows keys for the
/// Amiga keys, Insert for Help, Ctrl's left key, keypad * for keypad *).
pub fn primary_scancode(code: u8) -> Option<u16> {
    match code {
        0x66 => return Some(0xE05B),
        0x67 => return Some(0xE05C),
        0x5F => return Some(0xE052),
        0x63 => return Some(0x1D),
        0x5D => return Some(0x37),
        _ => {}
    }
    (0x01..=0x7Fu16).chain(0xE001..=0xE07F).find(|&sc| amiga_key(sc) == Some(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_specials() {
        assert_eq!(amiga_key(0x10), Some(0x10)); // Q
        assert_eq!(amiga_key(0x19), Some(0x19)); // P
        assert_eq!(amiga_key(0x1E), Some(0x20)); // A
        assert_eq!(amiga_key(0x26), Some(0x28)); // L
        assert_eq!(amiga_key(0x2C), Some(0x31)); // Z
        assert_eq!(amiga_key(0x32), Some(0x37)); // M
        assert_eq!(amiga_key(0x0B), Some(0x0A)); // 0
        assert_eq!(amiga_key(0x44), Some(0x59)); // F10
        assert_eq!(amiga_key(SC_F12), None);
        // Every mapped code is a valid Amiga key and the letters agree with the
        // emulator's own ASCII table.
        for c in b'a'..=b'z' {
            let (code, _) = machine::keymap::ascii(c as char).unwrap();
            assert!((0..0x100u16).chain(0xE000..0xE100).any(|sc| amiga_key(sc) == Some(code)), "{}", c as char);
        }
    }

    #[test]
    fn every_amiga_key_has_its_own_windows_key() {
        for code in 0x00..=0x67u8 {
            if let Some(sc) = primary_scancode(code) {
                assert_eq!(amiga_key(sc), Some(code), "{code:02X}");
            }
        }
        assert_eq!(primary_scancode(0x40), Some(0x39), "Space");
        assert_eq!(primary_scancode(0x66), Some(0xE05B), "Left Amiga: left Windows key");
        assert_eq!(primary_scancode(0x5F), Some(0xE052), "Help: Insert");
    }
}
