//! The A1200 keyboard as the Controls menu draws it: each key's Amiga code, its legend,
//! a fuller name, and its place in quarters of a key width (x, width) and rows (y, height).

pub struct Key {
    pub code: u8,
    pub label: &'static str,
    pub name: &'static str,
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
}

/// Width of the whole keyboard, in quarter keys; rows (the function keys' row first).
pub const WIDTH: u8 = 92;
pub const ROWS: u8 = 6;

const fn k(code: u8, label: &'static str, name: &'static str, x: u8, y: u8, w: u8, h: u8) -> Key {
    Key { code, label, name, x, y, w, h }
}

/// Main block 60 wide (15 keys), cursor keys at 62-74, keypad at 76-92.
pub const KEYS: &[Key] = &[
    // Function keys: Esc, F1-F5, F6-F10.
    k(0x45, "Esc", "Esc", 0, 0, 5, 1),
    k(0x50, "F1", "F1", 7, 0, 5, 1),
    k(0x51, "F2", "F2", 12, 0, 5, 1),
    k(0x52, "F3", "F3", 17, 0, 5, 1),
    k(0x53, "F4", "F4", 22, 0, 5, 1),
    k(0x54, "F5", "F5", 27, 0, 5, 1),
    k(0x55, "F6", "F6", 34, 0, 5, 1),
    k(0x56, "F7", "F7", 39, 0, 5, 1),
    k(0x57, "F8", "F8", 44, 0, 5, 1),
    k(0x58, "F9", "F9", 49, 0, 5, 1),
    k(0x59, "F10", "F10", 54, 0, 6, 1),
    // Numbers.
    k(0x00, "`", "`", 0, 1, 4, 1),
    k(0x01, "1", "1", 4, 1, 4, 1),
    k(0x02, "2", "2", 8, 1, 4, 1),
    k(0x03, "3", "3", 12, 1, 4, 1),
    k(0x04, "4", "4", 16, 1, 4, 1),
    k(0x05, "5", "5", 20, 1, 4, 1),
    k(0x06, "6", "6", 24, 1, 4, 1),
    k(0x07, "7", "7", 28, 1, 4, 1),
    k(0x08, "8", "8", 32, 1, 4, 1),
    k(0x09, "9", "9", 36, 1, 4, 1),
    k(0x0A, "0", "0", 40, 1, 4, 1),
    k(0x0B, "-", "-", 44, 1, 4, 1),
    k(0x0C, "=", "=", 48, 1, 4, 1),
    k(0x0D, "\\", "\\", 52, 1, 4, 1),
    k(0x41, "\u{2190}", "Backspace", 56, 1, 4, 1),
    k(0x46, "Del", "Del", 62, 1, 6, 1),
    k(0x5F, "Help", "Help", 68, 1, 6, 1),
    k(0x5A, "(", "keypad (", 76, 1, 4, 1),
    k(0x5B, ")", "keypad )", 80, 1, 4, 1),
    k(0x5C, "/", "keypad /", 84, 1, 4, 1),
    k(0x5D, "*", "keypad *", 88, 1, 4, 1),
    // Q row.
    k(0x42, "Tab", "Tab", 0, 2, 6, 1),
    k(0x10, "Q", "Q", 6, 2, 4, 1),
    k(0x11, "W", "W", 10, 2, 4, 1),
    k(0x12, "E", "E", 14, 2, 4, 1),
    k(0x13, "R", "R", 18, 2, 4, 1),
    k(0x14, "T", "T", 22, 2, 4, 1),
    k(0x15, "Y", "Y", 26, 2, 4, 1),
    k(0x16, "U", "U", 30, 2, 4, 1),
    k(0x17, "I", "I", 34, 2, 4, 1),
    k(0x18, "O", "O", 38, 2, 4, 1),
    k(0x19, "P", "P", 42, 2, 4, 1),
    k(0x1A, "[", "[", 46, 2, 4, 1),
    k(0x1B, "]", "]", 50, 2, 4, 1),
    k(0x44, "Ret", "Return", 55, 2, 5, 2),
    k(0x3D, "7", "keypad 7", 76, 2, 4, 1),
    k(0x3E, "8", "keypad 8", 80, 2, 4, 1),
    k(0x3F, "9", "keypad 9", 84, 2, 4, 1),
    k(0x4A, "-", "keypad -", 88, 2, 4, 1),
    // A row.
    k(0x63, "Ctrl", "Ctrl", 0, 3, 4, 1),
    k(0x62, "Caps", "Caps Lock", 4, 3, 4, 1),
    k(0x20, "A", "A", 8, 3, 4, 1),
    k(0x21, "S", "S", 12, 3, 4, 1),
    k(0x22, "D", "D", 16, 3, 4, 1),
    k(0x23, "F", "F", 20, 3, 4, 1),
    k(0x24, "G", "G", 24, 3, 4, 1),
    k(0x25, "H", "H", 28, 3, 4, 1),
    k(0x26, "J", "J", 32, 3, 4, 1),
    k(0x27, "K", "K", 36, 3, 4, 1),
    k(0x28, "L", "L", 40, 3, 4, 1),
    k(0x29, ";", ";", 44, 3, 4, 1),
    k(0x2A, "'", "'", 48, 3, 4, 1),
    k(0x2B, "#", "#", 52, 3, 3, 1),
    k(0x2D, "4", "keypad 4", 76, 3, 4, 1),
    k(0x2E, "5", "keypad 5", 80, 3, 4, 1),
    k(0x2F, "6", "keypad 6", 84, 3, 4, 1),
    k(0x5E, "+", "keypad +", 88, 3, 4, 1),
    // Z row.
    k(0x60, "Shift", "left Shift", 0, 4, 5, 1),
    k(0x30, "<", "<", 5, 4, 4, 1),
    k(0x31, "Z", "Z", 9, 4, 4, 1),
    k(0x32, "X", "X", 13, 4, 4, 1),
    k(0x33, "C", "C", 17, 4, 4, 1),
    k(0x34, "V", "V", 21, 4, 4, 1),
    k(0x35, "B", "B", 25, 4, 4, 1),
    k(0x36, "N", "N", 29, 4, 4, 1),
    k(0x37, "M", "M", 33, 4, 4, 1),
    k(0x38, ",", ",", 37, 4, 4, 1),
    k(0x39, ".", ".", 41, 4, 4, 1),
    k(0x3A, "/", "/", 45, 4, 4, 1),
    k(0x61, "Shift", "right Shift", 49, 4, 11, 1),
    k(0x4C, "\u{2191}", "cursor up", 66, 4, 4, 1),
    k(0x1D, "1", "keypad 1", 76, 4, 4, 1),
    k(0x1E, "2", "keypad 2", 80, 4, 4, 1),
    k(0x1F, "3", "keypad 3", 84, 4, 4, 1),
    k(0x43, "Ent", "keypad Enter", 88, 4, 4, 2),
    // Bottom row.
    k(0x64, "Alt", "left Alt", 3, 5, 5, 1),
    k(0x66, "A", "left Amiga", 8, 5, 5, 1),
    k(0x40, "Space", "Space", 13, 5, 34, 1),
    k(0x67, "A", "right Amiga", 47, 5, 5, 1),
    k(0x65, "Alt", "right Alt", 52, 5, 5, 1),
    k(0x4F, "\u{2190}", "cursor left", 62, 5, 4, 1),
    k(0x4D, "\u{2193}", "cursor down", 66, 5, 4, 1),
    k(0x4E, "\u{2192}", "cursor right", 70, 5, 4, 1),
    k(0x0F, "0", "keypad 0", 76, 5, 8, 1),
    k(0x3C, ".", "keypad .", 84, 5, 4, 1),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_once_inside_the_keyboard_without_overlaps() {
        for (i, a) in KEYS.iter().enumerate() {
            assert!(a.x + a.w <= WIDTH && a.y + a.h <= ROWS, "{}", a.name);
            for b in &KEYS[i + 1..] {
                assert_ne!(a.code, b.code, "{} twice", a.name);
                let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                assert!(apart, "{} and {} overlap", a.name, b.name);
            }
        }
        // Every Amiga key a PC key types is on it.
        for sc in (0x01..=0x7Fu16).chain(0xE001..=0xE07F) {
            if let Some(code) = crate::keymap::amiga_key(sc) {
                assert!(KEYS.iter().any(|k| k.code == code), "Amiga key {code:02X} missing");
            }
        }
    }
}
