//! The controls: which keyboard keys and controller buttons work the joystick's six
//! actions (port 2), which buttons of a second controller work the second player's
//! (port 1), and which type each Amiga key. Chosen in the Controls menu, kept in
//! the settings file.

use crate::keymap;
use crate::session::Pad;


/// The joystick's actions, in the order the menu lists them.
pub const ACTIONS: [&str; 6] = ["Up", "Down", "Left", "Right", "Fire", "Fire 2"];

/// Keyboard keys (set-1 scancodes, 0xE0xx for extended keys) and controller buttons
/// (XInput button bits) for each action. The controller's left stick always moves the
/// joystick too.
/// Something that can type an Amiga key: a PC key (set-1 scan code) or a controller
/// button (XInput bit), the first controller's or the second's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Key(u16),
    Button(u16),
    Button2(u16),
}

impl Input {
    /// Button `bit` of player `player`'s controller (0 or 1).
    pub fn pad(player: usize, bit: u16) -> Input {
        if player == 0 { Input::Button(bit) } else { Input::Button2(bit) }
    }

    /// The button, if this is one of player `player`'s controller.
    fn button_of(self, player: usize) -> Option<u16> {
        match (self, player) {
            (Input::Button(b), 0) | (Input::Button2(b), 1) => Some(b),
            _ => None,
        }
    }
}

/// An Amiga key holds at most this many inputs.
pub const MAX_INPUTS: usize = 2;

/// A key or button of 0 works nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controls {
    pub keys: [u16; 6],
    pub buttons: [u16; 6],
    /// The second player's controller buttons (it has no keys).
    pub buttons2: [u16; 6],
    /// Amiga keys set in the menu (Amiga key code, its inputs, up to `MAX_INPUTS`, the
    /// oldest first). Every other Amiga key is typed by its own PC key, unless that key
    /// works the joystick or has been given to another Amiga key.
    pub amiga: Vec<(u8, Vec<Input>)>,
}

/// What types an Amiga key, as the Controls menu colours it (see `Controls::typed_by`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypedBy {
    /// Its own PC key.
    pub own_key: bool,
    /// Another PC key given to it.
    pub new_key: bool,
    /// A button of the controller shown.
    pub button: bool,
}

/// A controller's buttons to start with: the D-pad, A and B.
const PAD: [u16; 6] = [0x0001, 0x0002, 0x0004, 0x0008, 0x1000, 0x2000];

impl Default for Controls {
    /// The keypad (8 up, 5 down, 4 and 6, 0 and .) and the controller's D-pad, A and B
    /// work the joystick; every other key types its own Amiga key.
    fn default() -> Self {
        Controls { keys: [0x48, 0x4C, 0x4B, 0x4D, 0x52, 0x53], buttons: PAD, buttons2: PAD, amiga: Vec::new() }
    }
}

impl Controls {
    /// The WASD profile's: W, A, S and D move the joystick (up, left, down, right),
    /// keypad 4 and 8 are its buttons (fire 1 and 2), the controller as the defaults.
    pub fn wasd() -> Self {
        Controls { keys: [0x11, 0x1F, 0x1E, 0x20, 0x4B, 0x48], ..Controls::default() }
    }
}

/// XInput's buttons and their names, as the menu shows them.
const BUTTONS: [(u16, &str); 14] = [
    (0x0001, "D-pad up"),
    (0x0002, "D-pad down"),
    (0x0004, "D-pad left"),
    (0x0008, "D-pad right"),
    (0x0010, "Start"),
    (0x0020, "Back"),
    (0x0040, "Left stick press"),
    (0x0080, "Right stick press"),
    (0x0100, "LB"),
    (0x0200, "RB"),
    (0x1000, "A"),
    (0x2000, "B"),
    (0x4000, "X"),
    (0x8000, "Y"),
];

pub fn button_name(bit: u16) -> &'static str {
    BUTTONS.iter().find(|b| b.0 == bit).map_or("None", |b| b.1)
}

/// The button newly pressed between two controller reports (the first, if several).
pub fn new_button(before: u16, now: u16) -> Option<u16> {
    let pressed = now & !before;
    BUTTONS.iter().map(|b| b.0).find(|&b| pressed & b != 0)
}

impl Controls {
    /// The action a key works, if any.
    pub fn key_action(&self, scancode: u16) -> Option<usize> {
        self.keys.iter().position(|&k| k == scancode && k != 0)
    }

    /// Player `player`'s controller buttons (0 or 1).
    pub fn buttons_of(&self, player: usize) -> &[u16; 6] {
        if player == 0 { &self.buttons } else { &self.buttons2 }
    }

    fn buttons_mut(&mut self, player: usize) -> &mut [u16; 6] {
        if player == 0 { &mut self.buttons } else { &mut self.buttons2 }
    }

    /// Player `player`'s controls as they were to start with; the other's stay.
    pub fn reset(&mut self, player: usize) {
        let other = 1 - player;
        let kept: Vec<(u8, Input)> = self.amiga.iter().flat_map(|(a, v)| v.iter().filter(|i| i.button_of(other).is_some()).map(|i| (*a, *i))).collect();
        if player == 0 {
            *self = Controls { buttons2: self.buttons2, ..Controls::default() };
            for (a, i) in kept {
                self.bind(a, i);
            }
        } else {
            self.buttons2 = PAD;
            for (a, v) in std::mem::take(&mut self.amiga) {
                let left: Vec<Input> = v.iter().copied().filter(|i| i.button_of(1).is_none()).collect();
                // (One that only had those goes back to its own key.)
                if !left.is_empty() || v.is_empty() {
                    self.set_list(a, left);
                }
            }
        }
    }

    fn set_in_menu(&self, a: u8) -> Option<&Vec<Input>> {
        self.amiga.iter().find(|m| m.0 == a).map(|m| &m.1)
    }

    /// Amiga key `a`'s inputs, the oldest first.
    pub fn inputs(&self, a: u8) -> Vec<Input> {
        if let Some(v) = self.set_in_menu(a) {
            return v.clone();
        }
        // Its own key, if nothing else has it.
        keymap::primary_scancode(a)
            .filter(|&sc| self.key_action(sc).is_none() && !self.amiga.iter().any(|m| m.1.contains(&Input::Key(sc))))
            .map(Input::Key)
            .into_iter()
            .collect()
    }

    /// Which kinds of input type Amiga key `a`, as player `player`'s controls show it.
    pub fn typed_by(&self, a: u8, player: usize) -> TypedBy {
        let own = keymap::primary_scancode(a).map(Input::Key);
        let inputs = self.inputs(a);
        TypedBy {
            own_key: inputs.iter().any(|&i| Some(i) == own),
            new_key: inputs.iter().any(|&i| matches!(i, Input::Key(_)) && Some(i) != own),
            button: inputs.iter().any(|i| i.button_of(player).is_some()),
        }
    }

    /// The Amiga key a PC key types, if any (the joystick's keys type none).
    pub fn amiga_for(&self, scancode: u16) -> Option<u8> {
        if self.key_action(scancode).is_some() {
            return None;
        }
        if let Some(m) = self.amiga.iter().find(|m| m.1.contains(&Input::Key(scancode))) {
            return Some(m.0);
        }
        // Its own Amiga key, unless that's been set in the menu without it.
        keymap::amiga_key(scancode).filter(|&a| self.set_in_menu(a).is_none())
    }

    /// The Amiga key a controller button types, if any.
    #[cfg(test)]
    pub fn amiga_for_button(&self, bit: u16) -> Option<u8> {
        self.amiga.iter().find(|m| m.1.contains(&Input::Button(bit))).map(|m| m.0)
    }

    /// Player `player`'s controller buttons that type Amiga keys.
    pub fn amiga_buttons(&self, player: usize) -> Vec<(u16, u8)> {
        self.amiga.iter().flat_map(|(a, v)| v.iter().filter_map(move |i| i.button_of(player).map(|b| (b, *a)))).collect()
    }

    /// Give Amiga key `a` input `i` too (dropping its oldest if it has two already); an
    /// input it has already is taken off instead. The input leaves whatever it worked
    /// before (another Amiga key, or a joystick action).
    pub fn bind(&mut self, a: u8, i: Input) {
        let mut list = self.inputs(a);
        if list.contains(&i) {
            list.retain(|x| *x != i);
            self.set_list(a, list);
            return;
        }
        // Off everything else first. An Amiga key typed by default by a key moving on
        // keeps what else it had (nothing).
        match i {
            Input::Key(sc) => self.keys.iter_mut().filter(|k| **k == sc).for_each(|k| *k = 0),
            Input::Button(b) => self.buttons.iter_mut().filter(|x| **x == b).for_each(|x| *x = 0),
            Input::Button2(b) => self.buttons2.iter_mut().filter(|x| **x == b).for_each(|x| *x = 0),
        }
        for m in self.amiga.iter_mut() {
            m.1.retain(|x| *x != i);
        }
        if list.len() >= MAX_INPUTS {
            list.remove(0);
        }
        list.push(i);
        self.set_list(a, list);
    }

    /// Set Amiga key `a`'s inputs; back to "its own key" when that's all they are.
    fn set_list(&mut self, a: u8, list: Vec<Input>) {
        self.amiga.retain(|m| m.0 != a);
        let own = keymap::primary_scancode(a).map(Input::Key);
        if own.is_some() && list == own.into_iter().collect::<Vec<_>>() {
            return;
        }
        self.amiga.push((a, list));
    }
    /// The joystick as player `player`'s controller holds it: its buttons, and the left stick.
    pub fn pad(&self, player: usize, buttons: u16, lx: i16, ly: i16) -> Pad {
        const DEAD: i16 = 12000;
        let on = |i: usize| buttons & self.buttons_of(player)[i] != 0;
        Pad {
            connected: true,
            up: on(0) || ly > DEAD,
            down: on(1) || ly < -DEAD,
            left: on(2) || lx < -DEAD,
            right: on(3) || lx > DEAD,
            fire: on(4),
            fire2: on(5),
        }
    }

    /// Give action `i` key `scancode`; an action that had it takes `i`'s old key
    /// instead, so no key works two actions.
    pub fn set_key(&mut self, i: usize, scancode: u16) {
        // (A key of 0, let go for an Amiga key, swaps with nothing.)
        if let Some(j) = self.key_action(scancode) {
            self.keys[j] = self.keys[i];
        }
        self.keys[i] = scancode;
        for m in self.amiga.iter_mut() {
            m.1.retain(|x| *x != Input::Key(scancode));
        }
    }

    /// As `set_key`, for a button of player `player`'s controller (taken off any Amiga key).
    pub fn set_button(&mut self, player: usize, i: usize, bit: u16) {
        let buttons = self.buttons_mut(player);
        if let Some(j) = buttons.iter().position(|&b| b == bit && b != 0) {
            buttons[j] = buttons[i];
        }
        buttons[i] = bit;
        for m in self.amiga.iter_mut() {
            m.1.retain(|x| *x != Input::pad(player, bit));
        }
    }

    /// For the settings file: "40=K39+B8000,5F=K1E" (Amiga key = its inputs, K for a
    /// key, B for a button, C for the second controller's, hexadecimal; an Amiga key with none: "41=").
    pub fn amiga_text(&self) -> String {
        self.amiga
            .iter()
            .map(|(a, v)| {
                let inputs: Vec<String> = v
                    .iter()
                    .map(|i| match i {
                        Input::Key(k) => format!("K{k:X}"),
                        Input::Button(b) => format!("B{b:X}"),
                        Input::Button2(b) => format!("C{b:X}"),
                    })
                    .collect();
                format!("{a:X}={}", inputs.join("+"))
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    /// From the settings file (entries that don't read are skipped).
    pub fn parse_amiga(v: &str) -> Vec<(u8, Vec<Input>)> {
        v.split(',')
            .filter_map(|e| {
                let (a, rest) = e.split_once('=')?;
                let a = u8::from_str_radix(a.trim(), 16).ok()?;
                let inputs: Vec<Input> = rest
                    .split('+')
                    .filter(|x| !x.trim().is_empty())
                    .filter_map(|x| {
                        let x = x.trim();
                        let n = u16::from_str_radix(&x[1..], 16).ok()?;
                        match &x[..1] {
                            "K" => Some(Input::Key(n)),
                            "B" => Some(Input::Button(n)),
                            "C" => Some(Input::Button2(n)),
                            _ => None,
                        }
                    })
                    .take(MAX_INPUTS)
                    .collect();
                Some((a, inputs))
            })
            .collect()
    }

    /// For the settings file: "48,50,4B,4D,52,53" (hexadecimal).
    pub fn keys_text(&self) -> String {
        hex_list(&self.keys)
    }

    pub fn buttons_text(&self, player: usize) -> String {
        hex_list(self.buttons_of(player))
    }

    /// From the settings file; None if it isn't six hexadecimal numbers.
    pub fn parse_list(v: &str) -> Option<[u16; 6]> {
        let n: Vec<u16> = v.split(',').map(|x| u16::from_str_radix(x.trim(), 16)).collect::<Result<_, _>>().ok()?;
        n.try_into().ok()
    }
}

fn hex_list(v: &[u16; 6]) -> String {
    v.iter().map(|x| format!("{x:X}")).collect::<Vec<_>>().join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_mapping() {
        let c = Controls::default();
        let p = c.pad(0, 0x1000, 0, 30000);
        assert!(p.up && p.fire && !p.down && !p.left && !p.right && !p.fire2);
        let p = c.pad(0, 0x0004 | 0x2000, 0, 0);
        assert!(p.left && p.fire2);
        // Fire on X instead: A does nothing now.
        let mut c = c;
        c.set_button(0, 4, 0x4000);
        assert!(c.pad(0, 0x4000, 0, 0).fire && !c.pad(0, 0x1000, 0, 0).fire);
    }

    #[test]
    fn keys_swap_and_round_trip() {
        let mut c = Controls::default();
        // Up on keypad 5 (Down's key): Down takes keypad 8.
        c.set_key(0, 0x4C);
        assert_eq!((c.keys[0], c.keys[1]), (0x4C, 0x48));
        c.set_key(4, 0x39); // Fire on Space
        assert_eq!(c.key_action(0x39), Some(4));
        assert_eq!(Controls::parse_list(&c.keys_text()), Some(c.keys));
        assert_eq!(Controls::parse_list("1,2,3"), None);
        assert_eq!(new_button(0x1000, 0x1000 | 0x4000), Some(0x4000));
        assert_eq!(new_button(0x1000, 0), None);
    }

    #[test]
    fn amiga_keys_hold_up_to_two_inputs() {
        // The WASD profile: W, A, S and D work the joystick, so the Amiga's W has no key.
        let d = Controls::wasd();
        assert_eq!(d.keys, [0x11, 0x1F, 0x1E, 0x20, 0x4B, 0x48], "buttons on keypad 4 and 8");
        assert_eq!(d.inputs(0x11), [], "W: its key works the joystick");
        let mut c = Controls::default();
        assert_eq!(c.inputs(0x40), [Input::Key(0x39)], "Space: its own key");
        assert_eq!(c.inputs(0x3E), [], "keypad 8: its key works the joystick");
        assert_eq!(c.amiga_for(0x48), None);
        // Space on controller Y too: two inputs.
        c.bind(0x40, Input::Button(0x8000));
        assert_eq!(c.inputs(0x40), [Input::Key(0x39), Input::Button(0x8000)]);
        assert_eq!(c.amiga_for_button(0x8000), Some(0x40));
        // A third: the oldest (the Space key) goes, and types nothing now.
        c.bind(0x40, Input::Key(0x57));
        assert_eq!(c.inputs(0x40), [Input::Button(0x8000), Input::Key(0x57)]);
        assert_eq!((c.amiga_for(0x57), c.amiga_for(0x39)), (Some(0x40), None));
        // One it has again: off.
        c.bind(0x40, Input::Button(0x8000));
        assert_eq!(c.inputs(0x40), [Input::Key(0x57)]);
        // A key moving to another Amiga key leaves its own: the A key on Help.
        c.bind(0x5F, Input::Key(0x1E));
        assert_eq!(c.inputs(0x5F), [Input::Key(0xE052), Input::Key(0x1E)]);
        assert_eq!((c.inputs(0x20), c.amiga_for(0x1E)), (vec![], Some(0x5F)));
        // And back: A holds its own key again (and needs no entry).
        c.bind(0x20, Input::Key(0x1E));
        assert_eq!(c.inputs(0x20), [Input::Key(0x1E)]);
        assert!(!c.amiga.iter().any(|m| m.0 == 0x20));
        // A joystick key given to an Amiga key stops working the joystick.
        c.bind(0x3E, Input::Key(0x48));
        assert_eq!((c.key_action(0x48), c.amiga_for(0x48)), (None, Some(0x3E)));
        // Settings round trip, an Amiga key with none included.
        let t = c.amiga_text();
        assert_eq!(Controls::parse_amiga(&t), c.amiga);
        assert!(t.contains("20=") || !c.amiga.iter().any(|m| m.0 == 0x20));
    }

    #[test]
    fn controller_buttons_type_amiga_keys() {
        let mut c = Controls::default();
        c.bind(0x44, Input::Button(0x1000)); // A: Return, taken from the joystick's fire
        assert_eq!((c.amiga_for_button(0x1000), c.buttons[4]), (Some(0x44), 0));
        assert!(!c.pad(0, 0x1000, 0, 0).fire);
        assert_eq!(c.amiga_buttons(0), [(0x1000, 0x44)]);
        // Given back to the joystick: off the Amiga key.
        c.set_button(0, 4, 0x1000);
        assert_eq!(c.amiga_for_button(0x1000), None);
        assert_eq!(c.inputs(0x44), [Input::Key(0x1C)]);
        assert_eq!(Controls::parse_amiga("44=B1000+K1C,zz,41="), [(0x44, vec![Input::Button(0x1000), Input::Key(0x1C)]), (0x41, vec![])]);
    }

    #[test]
    fn each_kind_of_input_shows_on_its_own() {
        let by = |c: &Controls, a| {
            let t = c.typed_by(a, 0);
            (t.own_key, t.new_key, t.button)
        };
        let mut c = Controls::default();
        // Space (Amiga 0x40, PC 0x39): its own key; keypad 8 works the joystick: nothing.
        assert_eq!(by(&c, 0x40), (true, false, false));
        assert_eq!(by(&c, 0x3E), (false, false, false));
        // A controller button as well, then its own key taken off.
        c.bind(0x40, Input::Button(0x8000));
        assert_eq!(by(&c, 0x40), (true, false, true));
        c.bind(0x40, Input::Key(0x39));
        assert_eq!(by(&c, 0x40), (false, false, true));
        // Another PC key, whichever was given first.
        c.bind(0x40, Input::Key(0x10));
        assert_eq!(by(&c, 0x40), (false, true, true));
        c.bind(0x20, Input::Key(0x11));
        assert_eq!(by(&c, 0x20), (true, true, false));
    }

    #[test]
    fn the_second_player_has_a_controller_of_their_own() {
        let mut c = Controls::default();
        c.set_button(1, 4, 0x4000); // player 2 fires with X
        assert!(c.pad(1, 0x4000, 0, 0).fire && !c.pad(1, 0x1000, 0, 0).fire);
        assert!(c.pad(0, 0x1000, 0, 0).fire && !c.pad(0, 0x4000, 0, 0).fire);
        // The same button types a different Amiga key on each controller.
        c.bind(0x40, Input::pad(0, 0x8000));
        c.bind(0x44, Input::pad(1, 0x8000));
        assert_eq!((c.amiga_buttons(0), c.amiga_buttons(1)), (vec![(0x8000, 0x40)], vec![(0x8000, 0x44)]));
        assert!(c.typed_by(0x40, 0).button && !c.typed_by(0x40, 1).button);
        assert_eq!(Controls::parse_amiga(&c.amiga_text()), c.amiga);
        // Defaults put back one player's and leave the other's.
        let mut d = c.clone();
        d.reset(1);
        assert_eq!((d.buttons2, d.amiga_buttons(0).len(), d.inputs(0x44)), (d.buttons, 1, vec![Input::Key(0x1C)]));
        let mut d = c.clone();
        d.keys[0] = 0x39;
        d.reset(0);
        assert_eq!((d.keys, d.buttons2[4], d.amiga_buttons(0).len()), (Controls::default().keys, 0x4000, 0));
        assert_eq!(d.inputs(0x44), [Input::Key(0x1C), Input::Button2(0x8000)]);
    }
}
