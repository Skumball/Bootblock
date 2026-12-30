//! Bootblock's own drop-down lists, over the list or a game: the letters to jump to, the
//! controls' profiles, the players. Where everything goes, and choosing with the mouse, the
//! arrow keys or a letter.

use crate::launcher::FAVOURITES;
use crate::win32::RECT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A shelf of the list to jump to.
    Shelf,
    /// The controls' profile to use.
    Profile,
    /// Whose controller the Controls menu shows.
    Player,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    /// Can be picked (a letter with games).
    pub enabled: bool,
    pub rect: RECT,
}

/// A list that's open.
#[derive(Clone, Debug)]
pub struct Pick {
    pub kind: Kind,
    pub items: Vec<Item>,
    /// The one in use.
    pub now: Option<usize>,
    /// The one under the mouse, or chosen with the arrow keys.
    pub sel: Option<usize>,
    pub panel: RECT,
    /// The window's size it was laid out for.
    pub window: (i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Rows of letters in a column.
const LETTER_ROWS: i32 = 9;

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// A panel `w` x `h` with its top left at (x, y), or as near as fits in the window.
fn place(x: i32, y: i32, w: i32, h: i32, window: (i32, i32), margin: i32) -> RECT {
    let left = x.min(window.0 - margin - w).max(0);
    let top = y.min(window.1 - margin - h).max(0);
    RECT { left, top, right: left + w, bottom: top + h }
}

impl Pick {
    /// The letters in three columns of the same width, each always in the same place, those
    /// with no games dimmed; the favourites, if any, in a row across the top. `shelves`: the
    /// list's, `now` the one it was opened from.
    pub fn letters(shelves: &[char], now: char, x: i32, y: i32, row_h: i32, window: (i32, i32)) -> Pick {
        let (pad, cell) = (row_h / 5, row_h * 5 / 2);
        let gap = row_h / 4;
        let fav = shelves.contains(&FAVOURITES);
        let head = if fav { row_h + gap } else { 0 };
        let panel = place(x, y, 3 * cell + 2 * pad, head + LETTER_ROWS * row_h + 2 * pad, window, row_h / 4);
        let (l, t) = (panel.left + pad, panel.top + pad);
        let mut items = Vec::new();
        if fav {
            items.push(Item { label: "Favourites".into(), enabled: true, rect: RECT { left: l, top: t, right: panel.right - pad, bottom: t + row_h } });
        }
        for (i, c) in std::iter::once('#').chain('A'..='Z').enumerate() {
            let (left, top) = (l + i as i32 / LETTER_ROWS * cell, t + head + i as i32 % LETTER_ROWS * row_h);
            items.push(Item { label: c.into(), enabled: shelves.contains(&c), rect: RECT { left, top, right: left + cell, bottom: top + row_h } });
        }
        let now = if now == FAVOURITES { fav.then_some(0) } else { items.iter().position(|i| i.label.starts_with(now) && i.label.len() == 1) };
        Pick { kind: Kind::Shelf, items, now, sel: now, panel, window }
    }

    /// `names` one below another in rows `width` wide (in more columns if they're too many
    /// for the window), number `now` in use. The panel's top left at (x, y), or with
    /// `from_right` its top right.
    #[allow(clippy::too_many_arguments)]
    pub fn list(kind: Kind, names: &[String], now: usize, x: i32, y: i32, from_right: bool, width: i32, row_h: i32, window: (i32, i32)) -> Pick {
        let pad = row_h / 5;
        let per_col = ((window.1 - row_h / 4 - y - 2 * pad) / row_h).max(1).min(names.len().max(1) as i32);
        let cols = (names.len() as i32 + per_col - 1) / per_col;
        let w = cols * width + 2 * pad;
        let panel = place(if from_right { x - w } else { x }, y, w, per_col * row_h + 2 * pad, window, 0);
        let items = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let (left, top) = (panel.left + pad + i as i32 / per_col * width, panel.top + pad + i as i32 % per_col * row_h);
                Item { label: n.clone(), enabled: true, rect: RECT { left, top, right: left + width, bottom: top + row_h } }
            })
            .collect();
        Pick { kind, items, now: Some(now), sel: Some(now), panel, window }
    }

    pub fn over_panel(&self, x: i32, y: i32) -> bool {
        inside(&self.panel, x, y)
    }

    /// The item at (x, y), if it can be picked.
    pub fn at(&self, x: i32, y: i32) -> Option<usize> {
        self.items.iter().position(|i| i.enabled && inside(&i.rect, x, y))
    }

    /// The item for a letter typed (a digit: '#').
    pub fn typed(&self, c: char) -> Option<usize> {
        let c = if c.is_ascii_digit() { '#' } else { c.to_ascii_uppercase() };
        self.items.iter().position(|i| i.enabled && i.label.chars().eq([c]))
    }

    /// An arrow key: the nearest item that way, past those that can't be picked.
    pub fn go(&mut self, dir: Dir) {
        let Some(from) = self.sel.and_then(|i| self.items.get(i)).map(|i| i.rect) else {
            self.sel = self.items.iter().position(|i| i.enabled);
            return;
        };
        let mid = |r: &RECT| ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let (fx, fy) = mid(&from);
        let way = |r: &RECT| {
            let (x, y) = mid(r);
            // In the same column going up or down, the same row going sideways.
            let across = r.left < from.right && r.right > from.left;
            let along = r.top < from.bottom && r.bottom > from.top;
            match dir {
                Dir::Up => (across && r.bottom <= from.top).then(|| (fy - y, (fx - x).abs())),
                Dir::Down => (across && r.top >= from.bottom).then(|| (y - fy, (fx - x).abs())),
                Dir::Left => (along && r.right <= from.left).then(|| (fx - x, 0)),
                Dir::Right => (along && r.left >= from.right).then(|| (x - fx, 0)),
            }
        };
        let next = self.items.iter().enumerate().filter(|(_, i)| i.enabled).filter_map(|(k, i)| Some((way(&i.rect)?, k))).min();
        if let Some((_, k)) = next {
            self.sel = Some(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: (i32, i32) = (1920, 1080);

    fn letters(shelves: &str, now: char) -> Pick {
        Pick::letters(&shelves.chars().collect::<Vec<_>>(), now, 160, 414, 41, WINDOW)
    }

    #[test]
    fn letter_columns_are_as_wide_as_each_other_below_the_favourites() {
        let p = letters("\u{2605}#ABCZ", 'B');
        assert_eq!((p.items.len(), p.now, p.sel), (28, Some(3), Some(3)));
        let widths: Vec<i32> = p.items[1..].iter().map(|i| i.rect.right - i.rect.left).collect();
        assert!(widths.iter().all(|&w| w == widths[0]));
        // Favourites: across all three.
        assert_eq!(p.items[0].rect.right - p.items[0].rect.left, 3 * widths[0]);
        assert!(p.items[1..].iter().all(|i| i.rect.top >= p.items[0].rect.bottom));
        // None: no row for them, and the letters still where they were in their columns.
        let q = letters("#ABCZ", 'B');
        assert_eq!((q.items.len(), q.now), (27, Some(2)));
        assert!(q.panel.bottom - q.panel.top < p.panel.bottom - p.panel.top);
        assert_eq!(letters("\u{2605}A", FAVOURITES).now, Some(0));
        // Opened at the bottom of the window: moved up to fit.
        let low = Pick::letters(&['A'], 'A', 1900, 1000, 41, WINDOW);
        assert!(low.panel.bottom <= 1080 && low.panel.right <= 1920);
    }

    #[test]
    fn letters_with_no_games_cannot_be_picked() {
        let mut p = letters("\u{2605}#ACIZ", 'A');
        let label = |p: &Pick| p.items[p.sel.unwrap()].label.clone();
        let b = p.items[3].rect;
        assert_eq!((p.at(b.left + 1, b.top + 1), p.typed('b')), (None, None));
        assert_eq!((p.typed('c'), p.typed('7')), (Some(4), Some(1)));
        p.go(Dir::Down);
        assert_eq!(label(&p), "C", "past B");
        p.go(Dir::Down);
        assert_eq!(label(&p), "C", "nothing below");
        p.go(Dir::Up);
        p.go(Dir::Up);
        assert_eq!(label(&p), "#");
        p.go(Dir::Right);
        assert_eq!(label(&p), "I");
        p.go(Dir::Up);
        assert_eq!(label(&p), "Favourites");
        p.go(Dir::Down);
        assert_eq!(label(&p), "I", "the nearest below its middle");
    }

    #[test]
    fn a_list_fits_the_window() {
        let names = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        let p = Pick::list(Kind::Profile, &names(3), 1, 1636, 96, true, 214, 41, WINDOW);
        assert_eq!((p.panel.right, p.panel.top, p.sel), (1636, 96, Some(1)));
        assert_eq!(p.at(p.items[2].rect.left, p.items[2].rect.top), Some(2));
        let p = Pick::list(Kind::Profile, &names(40), 0, 1636, 96, true, 214, 41, WINDOW);
        assert!(p.panel.bottom <= 1080 && p.panel.right == 1636);
        assert!(p.items.iter().all(|i| i.rect.bottom <= p.panel.bottom && i.rect.right <= p.panel.right));
    }
}
