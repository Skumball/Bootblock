//! Amiga raw key codes (positional, as sent by the keyboard).

pub mod key {
    pub const GRAVE: u8 = 0x00;
    pub const MINUS: u8 = 0x0B;
    pub const EQUALS: u8 = 0x0C;
    pub const BACKSLASH: u8 = 0x0D;
    pub const KP0: u8 = 0x0F;
    pub const LBRACKET: u8 = 0x1A;
    pub const RBRACKET: u8 = 0x1B;
    pub const KP1: u8 = 0x1D;
    pub const KP2: u8 = 0x1E;
    pub const KP3: u8 = 0x1F;
    pub const SEMICOLON: u8 = 0x29;
    pub const QUOTE: u8 = 0x2A;
    pub const KP4: u8 = 0x2D;
    pub const KP5: u8 = 0x2E;
    pub const KP6: u8 = 0x2F;
    pub const INTL_LT: u8 = 0x30;
    pub const COMMA: u8 = 0x38;
    pub const PERIOD: u8 = 0x39;
    pub const SLASH: u8 = 0x3A;
    pub const KP_DOT: u8 = 0x3C;
    pub const KP7: u8 = 0x3D;
    pub const KP8: u8 = 0x3E;
    pub const KP9: u8 = 0x3F;
    pub const SPACE: u8 = 0x40;
    pub const BACKSPACE: u8 = 0x41;
    pub const TAB: u8 = 0x42;
    pub const KP_ENTER: u8 = 0x43;
    pub const RETURN: u8 = 0x44;
    pub const ESCAPE: u8 = 0x45;
    pub const DELETE: u8 = 0x46;
    pub const KP_MINUS: u8 = 0x4A;
    pub const UP: u8 = 0x4C;
    pub const DOWN: u8 = 0x4D;
    pub const RIGHT: u8 = 0x4E;
    pub const LEFT: u8 = 0x4F;
    pub const F1: u8 = 0x50;
    pub const KP_LPAREN: u8 = 0x5A;
    pub const KP_RPAREN: u8 = 0x5B;
    pub const KP_DIVIDE: u8 = 0x5C;
    pub const KP_MULTIPLY: u8 = 0x5D;
    pub const KP_PLUS: u8 = 0x5E;
    pub const HELP: u8 = 0x5F;
    pub const LSHIFT: u8 = 0x60;
    pub const RSHIFT: u8 = 0x61;
    pub const CAPSLOCK: u8 = 0x62;
    pub const CTRL: u8 = 0x63;
    pub const LALT: u8 = 0x64;
    pub const RALT: u8 = 0x65;
    pub const LAMIGA: u8 = 0x66;
    pub const RAMIGA: u8 = 0x67;
}

/// Key code and whether Shift is needed, for typing ASCII text (US layout).
pub fn ascii(c: char) -> Option<(u8, bool)> {
    const ROW1: &str = "1234567890";
    const ROWQ: &str = "qwertyuiop";
    const ROWA: &str = "asdfghjkl";
    const ROWZ: &str = "zxcvbnm";
    let lower = c.to_ascii_lowercase();
    let shift = c.is_ascii_uppercase();
    if let Some(i) = ROW1.find(c) {
        return Some((0x01 + i as u8, false));
    }
    if let Some(i) = ROWQ.find(lower) {
        return Some((0x10 + i as u8, shift));
    }
    if let Some(i) = ROWA.find(lower) {
        return Some((0x20 + i as u8, shift));
    }
    if let Some(i) = ROWZ.find(lower) {
        return Some((0x31 + i as u8, shift));
    }
    if let Some(i) = "!@#$%^&*()".find(c) {
        return Some((0x01 + i as u8, true));
    }
    use key::*;
    Some(match c {
        ' ' => (SPACE, false),
        '\n' => (RETURN, false),
        '\t' => (TAB, false),
        '-' => (MINUS, false),
        '_' => (MINUS, true),
        '=' => (EQUALS, false),
        '+' => (EQUALS, true),
        '[' => (LBRACKET, false),
        ']' => (RBRACKET, false),
        ';' => (SEMICOLON, false),
        ':' => (SEMICOLON, true),
        '\'' => (QUOTE, false),
        '"' => (QUOTE, true),
        ',' => (COMMA, false),
        '<' => (COMMA, true),
        '.' => (PERIOD, false),
        '>' => (PERIOD, true),
        '/' => (SLASH, false),
        '?' => (SLASH, true),
        '\\' => (BACKSLASH, false),
        '`' => (GRAVE, false),
        _ => return None,
    })
}

impl crate::Machine {
    /// Type text through the keyboard (press and release each key, with Shift as needed).
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            if let Some((code, shift)) = ascii(c) {
                if shift {
                    self.key(key::LSHIFT, true);
                }
                self.key(code, true);
                self.key(code, false);
                if shift {
                    self.key(key::LSHIFT, false);
                }
            }
        }
    }
}
