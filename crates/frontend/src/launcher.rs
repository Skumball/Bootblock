//! The game list: games grouped into letter shelves laid out in columns (up to
//! `ROWS_PER_COL` games per column, `FULL_COLS` columns fully in view, the rest reached
//! by scrolling the shelf sideways), selection, scrolling and the search. While a search
//! is typed, the games that match are one shelf with no letter heading, in one column.
//! Favourites, if there are any, have a shelf of their own above the letters (not in a
//! search), and stay on their letters' shelves too.

use machine::whdload::Game;

/// Games per column in a shelf.
pub const ROWS_PER_COL: usize = 10;
/// Columns of a shelf fully in view; a fifth shows in part and the shelf scrolls.
pub const FULL_COLS: usize = 4;
/// The favourites' shelf, in place of a letter.
pub const FAVOURITES: char = '\u{2605}';
/// Longest title shown; longer ones end in "...".
pub const MAX_TITLE: usize = 40;

/// One line of the list: a shelf heading, a line of a shelf's columns, or a shelf's
/// horizontal scroll bar (shelves with more than `FULL_COLS` columns).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Shelf(char),
    Line { shelf: usize, line: usize },
    HBar(usize),
}

/// The games of one letter: `games[start..start + len]`, `per_col` to a column
/// (`ROWS_PER_COL`; all of them for a search's results), and the first column in view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shelf {
    pub letter: char,
    pub start: usize,
    pub len: usize,
    pub per_col: usize,
    pub offset: usize,
}

impl Shelf {
    pub fn cols(&self) -> usize {
        self.len.div_ceil(self.per_col.max(1))
    }
    pub fn scrolls(&self) -> bool {
        self.cols() > FULL_COLS
    }
    fn max_offset(&self) -> usize {
        self.cols().saturating_sub(FULL_COLS)
    }
    /// The game at column `col`, line `line`, if there is one.
    pub fn game_at(&self, col: usize, line: usize) -> Option<usize> {
        let k = col * self.per_col + line;
        (line < self.per_col && k < self.len).then_some(self.start + k)
    }
}

#[derive(Debug, Default)]
pub struct Launcher {
    /// Every game found, sorted.
    pub all: Vec<Game>,
    /// The search typed (empty: every game, on letter shelves).
    pub query: String,
    /// The favourites, by `favourite_key` (also those not found just now).
    pub favourites: Vec<String>,
    /// The games listed: the favourites and then every game, or those that match the search.
    pub games: Vec<Game>,
    pub groups: Vec<Shelf>,
    pub rows: Vec<Row>,
    /// Selected game (index into `games`).
    pub selected: usize,
    /// First visible row (index into `rows`).
    pub first: usize,
    /// One-line message shown under the list (write-back results, errors).
    pub status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

/// What a click on a list line hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Game(usize),
    Shelf(char),
    /// A shelf's horizontal scroll bar.
    HBar(usize),
    Nothing,
}

/// Shelf of a title: its first letter, or '#' for digits and symbols.
pub fn shelf_of(title: &str) -> char {
    match title.chars().find(|c| !c.is_whitespace()) {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

/// What a favourite is remembered by: its folder's name, so it's still one when the games
/// are moved. (A floppy game's is marked, apart from a WHDLoad game's of the same name.)
pub fn favourite_key(g: &Game) -> String {
    let name = g.dir.file_name().map(|n| n.to_string_lossy().trim().to_string()).unwrap_or_default();
    if g.floppies.is_empty() { name } else { name + "/floppy" }
}

/// Letters and digits only, in lower case: "Alien Breed 3D" and "AlienBreed3D" alike.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Does game `g` match the search's `words` (each squashed)? Every word must be in its
/// title or its folder's name, ignoring case, spaces and punctuation.
fn matches(g: &Game, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let title = squash(g.title());
    let folder = g.dir.file_name().map(|n| squash(&n.to_string_lossy())).unwrap_or_default();
    words.iter().all(|w| title.contains(w.as_str()) || folder.contains(w.as_str()))
}

/// A title as shown: at most `MAX_TITLE` characters, then "...".
pub fn short_title(title: &str) -> String {
    if title.chars().count() > MAX_TITLE {
        format!("{}...", title.chars().take(MAX_TITLE).collect::<String>().trim_end())
    } else {
        title.to_string()
    }
}

impl Launcher {
    #[cfg(test)]
    fn new(games: Vec<Game>) -> Launcher {
        Launcher::with_favourites(games, &[])
    }

    pub fn with_favourites(mut games: Vec<Game>, favourites: &[String]) -> Launcher {
        games.sort_by_key(|g| (shelf_of(g.title()) != '#', g.title().to_lowercase()));
        let mut l = Launcher { all: games, favourites: favourites.to_vec(), ..Default::default() };
        l.list();
        l
    }

    /// Searching: games are listed without letter shelves.
    pub fn searching(&self) -> bool {
        !self.query.is_empty()
    }

    /// List the games that match the search (all of them when there is none).
    fn list(&mut self) {
        let words: Vec<String> = self.query.split_whitespace().map(squash).filter(|w| !w.is_empty()).collect();
        self.games = self.all.iter().filter(|g| matches(g, &words)).cloned().collect();
        self.groups.clear();
        if self.searching() {
            if !self.games.is_empty() {
                // One column, as long as the results.
                let n = self.games.len();
                self.groups.push(Shelf { letter: ' ', start: 0, len: n, per_col: n, offset: 0 });
            }
        } else {
            let mut listed: Vec<Game> = self.games.iter().filter(|g| self.is_favourite(g)).cloned().collect();
            let n = listed.len();
            if n > 0 {
                self.groups.push(Shelf { letter: FAVOURITES, start: 0, len: n, per_col: ROWS_PER_COL, offset: 0 });
            }
            listed.append(&mut self.games);
            self.games = listed;
            for (i, g) in self.games.iter().enumerate().skip(n) {
                let c = shelf_of(g.title());
                match self.groups.last_mut() {
                    Some(s) if s.letter == c => s.len += 1,
                    _ => self.groups.push(Shelf { letter: c, start: i, len: 1, per_col: ROWS_PER_COL, offset: 0 }),
                }
            }
        }
        self.rebuild_rows();
    }

    pub fn is_favourite(&self, g: &Game) -> bool {
        let key = favourite_key(g);
        self.favourites.contains(&key)
    }

    /// Make listed game `i` a favourite, or no longer one. The game selected stays so, and
    /// a list scrolled down stays where it is as the favourites above it come and go.
    pub fn toggle_favourite(&mut self, i: usize, rows: usize) {
        let Some(key) = self.games.get(i).map(favourite_key) else { return };
        match self.favourites.iter().position(|f| *f == key) {
            Some(k) => {
                self.favourites.remove(k);
            }
            None => self.favourites.push(key),
        }
        let on_top = |l: &Launcher, i: usize| l.groups.first().is_some_and(|s| s.letter == FAVOURITES && i < s.len);
        // The rows the favourites take, above the first letter.
        let above = |l: &Launcher| l.rows.iter().position(|r| matches!(r, Row::Shelf(c) if *c != FAVOURITES)).unwrap_or(0);
        let (was_on_top, rows_before) = (on_top(self, self.selected), above(self));
        let selected = self.current().map(|g| g.dir.clone());
        let offsets: Vec<(char, usize)> = self.groups.iter().map(|s| (s.letter, s.offset)).collect();
        self.list();
        for s in &mut self.groups {
            let was = offsets.iter().find(|o| o.0 == s.letter).map_or(0, |o| o.1);
            s.offset = was.min(s.max_offset());
        }
        if let Some(d) = selected {
            let first = self.games.iter().position(|g| g.dir == d).unwrap_or(0);
            let last = self.games.iter().rposition(|g| g.dir == d).unwrap_or(0);
            self.selected = if was_on_top { first } else { last };
        }
        if self.first > 0 && self.first >= rows_before {
            self.first = self.first - rows_before + above(self);
        }
        self.scroll(0, rows);
    }

    /// Change the search: the list shows the games that match it as it's typed. The
    /// selected game stays selected while it matches (also when the search is cleared,
    /// so a game found stays picked in the whole list), else the first match is.
    pub fn set_query(&mut self, query: &str, rows: usize) {
        if query == self.query {
            return;
        }
        let keep = self.current().map(|g| g.dir.clone());
        self.query = query.to_string();
        self.list();
        self.selected = keep.and_then(|d| self.games.iter().rposition(|g| g.dir == d)).unwrap_or(0);
        self.first = 0;
        self.scroll_into_view(rows);
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let headings = !self.searching();
        for (i, s) in self.groups.iter().enumerate() {
            if headings {
                self.rows.push(Row::Shelf(s.letter));
            }
            for line in 0..s.len.min(s.per_col) {
                self.rows.push(Row::Line { shelf: i, line });
            }
            if s.scrolls() {
                self.rows.push(Row::HBar(i));
            }
        }
    }

    /// Shelves that have games, in order.
    pub fn shelves(&self) -> Vec<char> {
        self.groups.iter().map(|s| s.letter).collect()
    }

    /// (shelf, column, line) of game `i`.
    pub fn place(&self, i: usize) -> (usize, usize, usize) {
        let s = self.groups.iter().position(|s| i >= s.start && i < s.start + s.len).unwrap_or(0);
        let (start, per_col) = self.groups.get(s).map_or((0, ROWS_PER_COL), |s| (s.start, s.per_col.max(1)));
        let k = i.saturating_sub(start);
        (s, k / per_col, k % per_col)
    }

    fn row_of(&self, shelf: usize, line: usize) -> usize {
        self.rows.iter().position(|r| *r == Row::Line { shelf, line }).unwrap_or(0)
    }

    pub fn nav(&mut self, n: Nav, rows: usize) {
        if self.games.is_empty() {
            return;
        }
        let last = self.games.len() - 1;
        let (s, col, line) = self.place(self.selected);
        let g = self.groups[s];
        self.selected = match n {
            Nav::Up => self.selected.saturating_sub(1),
            Nav::Down => (self.selected + 1).min(last),
            Nav::Left => match col {
                0 => self.selected,
                _ => g.game_at(col - 1, line).unwrap_or(self.selected),
            },
            Nav::Right => match g.game_at(col + 1, line) {
                Some(i) => i,
                // The next column is shorter: its last game.
                None if col + 1 < g.cols() => g.start + g.len - 1,
                None => self.selected,
            },
            // A shelf at a time.
            Nav::PageUp => match s {
                _ if self.selected > g.start => g.start,
                0 => 0,
                _ => self.groups[s - 1].start,
            },
            Nav::PageDown => self.groups.get(s + 1).map_or(g.start + g.len - 1, |n| n.start),
            Nav::Home => 0,
            Nav::End => last,
        };
        self.scroll_into_view(rows);
    }

    /// Open a shelf: select its first game and show its heading at the top.
    pub fn open_shelf(&mut self, shelf: char, rows: usize) {
        let Some(s) = self.groups.iter().position(|g| g.letter == shelf) else { return };
        self.selected = self.groups[s].start;
        self.groups[s].offset = 0;
        let h = self.rows.iter().position(|r| *r == Row::Shelf(shelf)).unwrap_or(0);
        self.first = h.min(self.rows.len().saturating_sub(rows.max(1)));
    }

    /// The shelf heading kept at the top while its lines scroll past: shown over the
    /// first visible line when that line belongs to the shelf (but not when the next
    /// shelf's heading is right below, which would show two headings together).
    pub fn sticky(&self) -> Option<char> {
        if matches!(self.rows.get(self.first), None | Some(Row::Shelf(_))) || matches!(self.rows.get(self.first + 1), Some(Row::Shelf(_))) {
            return None;
        }
        self.rows[..self.first].iter().rev().find_map(|r| if let Row::Shelf(c) = r { Some(*c) } else { None })
    }

    /// What is on visible line `line` (0 = first visible), in visible column `vcol`
    /// (0 = the first column in view).
    pub fn hit(&self, line: usize, vcol: usize) -> Hit {
        if line == 0 {
            if let Some(c) = self.sticky() {
                return Hit::Shelf(c);
            }
        }
        match self.rows.get(self.first + line) {
            Some(Row::Shelf(c)) => Hit::Shelf(*c),
            Some(Row::Line { shelf, line }) => {
                let s = self.groups[*shelf];
                s.game_at(s.offset + vcol, *line).map_or(Hit::Nothing, Hit::Game)
            }
            Some(Row::HBar(s)) => Hit::HBar(*s),
            None => Hit::Nothing,
        }
    }

    /// The shelf a visible line belongs to (its heading, lines or scroll bar).
    pub fn shelf_at(&self, line: usize) -> Option<usize> {
        match self.rows.get(self.first + line)? {
            Row::Shelf(c) => self.groups.iter().position(|s| s.letter == *c),
            Row::Line { shelf, .. } | Row::HBar(shelf) => Some(*shelf),
        }
    }

    pub fn scroll_into_view(&mut self, rows: usize) {
        if self.games.is_empty() {
            return;
        }
        let rows = rows.max(1);
        let (s, col, line) = self.place(self.selected);
        // Sideways: the selected column fully in view.
        let g = &mut self.groups[s];
        if col < g.offset {
            g.offset = col;
        } else if col >= g.offset + FULL_COLS {
            g.offset = col + 1 - FULL_COLS;
        }
        // Up and down: the selected line (with the heading for a shelf's first line).
        let r = self.row_of(s, line);
        // (A shelf's first line has its heading above, but not in a search.)
        let top = if r > 0 && matches!(self.rows[r - 1], Row::Shelf(_)) { r - 1 } else { r };
        if top < self.first {
            self.first = top;
        } else if r >= self.first + rows {
            self.first = r + 1 - rows;
        }
        // Not hidden under the sticky heading.
        if r == self.first && self.sticky().is_some() {
            self.first -= 1;
        }
    }

    pub fn scroll(&mut self, lines: isize, rows: usize) {
        let max_first = self.rows.len().saturating_sub(rows.max(1));
        self.first = (self.first as isize + lines).clamp(0, max_first as isize) as usize;
    }

    /// Scroll shelf `s` sideways by `cols` columns.
    pub fn hscroll(&mut self, s: usize, cols: isize) {
        if let Some(g) = self.groups.get_mut(s) {
            g.offset = (g.offset as isize + cols).clamp(0, g.max_offset() as isize) as usize;
        }
    }

    /// Thumb of shelf `s`'s scroll bar on a track of `len` pixels: (offset, length).
    pub fn hthumb(&self, s: usize, len: i32) -> Option<(i32, i32)> {
        let g = self.groups.get(s)?;
        if !g.scrolls() || len <= 0 {
            return None;
        }
        let thumb = ((len as i64 * FULL_COLS as i64 / g.cols() as i64) as i32).clamp(len.min(24), len);
        let pos = ((len - thumb) as i64 * g.offset as i64 / g.max_offset().max(1) as i64) as i32;
        Some((pos, thumb))
    }

    /// Scroll shelf `s` so its thumb starts at `offset` pixels into a track of `len`.
    pub fn drag_hthumb(&mut self, s: usize, offset: i32, len: i32) {
        let Some((_, thumb)) = self.hthumb(s, len) else { return };
        let g = &mut self.groups[s];
        let room = (len - thumb).max(1) as i64;
        let off = offset.clamp(0, len - thumb) as i64;
        g.offset = ((off * g.max_offset() as i64 + room / 2) / room) as usize;
    }

    /// Scroll bar thumb for a track of `len` pixels: (offset, length), or None when the
    /// whole list fits.
    pub fn thumb(&self, rows: usize, len: i32) -> Option<(i32, i32)> {
        let total = self.rows.len();
        if total <= rows || len <= 0 {
            return None;
        }
        let thumb = ((len as i64 * rows as i64 / total as i64) as i32).clamp(len.min(24), len);
        let max_first = (total - rows) as i64;
        let pos = ((len - thumb) as i64 * self.first.min(total - rows) as i64 / max_first) as i32;
        Some((pos, thumb))
    }

    /// Scroll so the thumb starts at `offset` pixels into a track of `len` pixels.
    pub fn drag_thumb(&mut self, offset: i32, rows: usize, len: i32) {
        let Some((_, thumb)) = self.thumb(rows, len) else { return };
        let max_first = (self.rows.len() - rows) as i64;
        let room = (len - thumb).max(1) as i64;
        let off = offset.clamp(0, len - thumb) as i64;
        self.first = ((off * max_first + room / 2) / room) as usize;
    }

    pub fn current(&self) -> Option<&Game> {
        self.games.get(self.selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use machine::whdload::Slave;

    fn game(name: &str) -> Game {
        Game { dir: name.into(), slave_file: "x.slave".into(), slave: Slave { name: name.into(), ..Default::default() }, self_boot: false, programs: Vec::new(), floppies: Vec::new() }
    }

    fn launcher() -> Launcher {
        Launcher::new(["Zool", "Alien Breed", "Bill's Tomato Game", "Banshee", "Lotus", "1943", "4D Sports"].map(game).to_vec())
    }

    /// `n` games starting with `c`: "C00", "C01", ...
    fn many(c: char, n: usize) -> Vec<Game> {
        (0..n).map(|i| game(&format!("{c}{i:02}"))).collect()
    }

    #[test]
    fn shelves_group_by_letter() {
        let l = launcher();
        assert_eq!(l.shelves(), vec!['#', 'A', 'B', 'L', 'Z']);
        let rows: Vec<String> = l
            .rows
            .iter()
            .map(|r| match r {
                Row::Shelf(c) => format!("[{c}]"),
                Row::Line { shelf, line } => format!("{shelf}.{line}"),
                Row::HBar(s) => format!("bar{s}"),
            })
            .collect();
        assert_eq!(rows, ["[#]", "0.0", "0.1", "[A]", "1.0", "[B]", "2.0", "2.1", "[L]", "3.0", "[Z]", "4.0"]);
        assert_eq!(l.games[l.groups[2].start].title(), "Banshee");
    }

    #[test]
    fn columns_of_ten_with_a_scroll_bar_past_four() {
        // A: 35 games = 4 columns (no bar); B: 51 games = 6 columns (bar).
        let mut games = many('A', 35);
        games.extend(many('B', 51));
        let mut l = Launcher::new(games);
        let lines = |l: &Launcher, s: usize| l.rows.iter().filter(|r| matches!(r, Row::Line { shelf, .. } if *shelf == s)).count();
        assert_eq!((lines(&l, 0), lines(&l, 1)), (10, 10));
        assert!(!l.rows.contains(&Row::HBar(0)));
        assert!(l.rows.contains(&Row::HBar(1)));
        assert_eq!(l.groups[1].cols(), 6);
        // Column-major: B column 1, line 3 is B13.
        let b = l.groups[1];
        assert_eq!(l.games[b.game_at(1, 3).unwrap()].title(), "B13");
        assert_eq!(b.game_at(5, 1), None, "B50 is the last");
        // Clicks: the first line of B, second visible column.
        l.open_shelf('B', 5);
        assert_eq!(l.hit(1, 1), Hit::Game(b.start + 10));
        // Scrolled sideways by two columns, the same spot is column 3.
        l.hscroll(1, 2);
        assert_eq!(l.hit(1, 1), Hit::Game(b.start + 30));
        l.hscroll(1, 9);
        assert_eq!(l.groups[1].offset, 2, "at most so the last four are in view");
        assert_eq!(l.hit(11, 0), Hit::HBar(1));
    }

    #[test]
    fn keys_move_through_columns_and_keep_the_selection_in_view() {
        let mut l = Launcher::new(many('B', 55));
        let title = |l: &Launcher| l.current().unwrap().title().to_string();
        l.nav(Nav::Right, 20);
        assert_eq!(title(&l), "B10");
        for _ in 0..3 {
            l.nav(Nav::Right, 20);
        }
        assert_eq!(title(&l), "B40");
        assert_eq!(l.groups[0].offset, 1, "column 4 scrolled into view");
        l.nav(Nav::Down, 20);
        assert_eq!(title(&l), "B41");
        // Column 5 holds only B50..B54: Right from line 9 of column 4 goes to its last.
        for _ in 0..8 {
            l.nav(Nav::Down, 20);
        }
        assert_eq!(title(&l), "B49");
        l.nav(Nav::Right, 20);
        assert_eq!(title(&l), "B54");
        assert_eq!(l.groups[0].offset, 2);
        l.nav(Nav::Left, 20);
        assert_eq!(title(&l), "B44");
        l.nav(Nav::Home, 20);
        assert_eq!((title(&l), l.groups[0].offset), ("B00".to_string(), 0));
    }

    #[test]
    fn pages_go_a_shelf_at_a_time() {
        let mut l = launcher();
        let title = |l: &Launcher| l.current().unwrap().title().to_string();
        l.nav(Nav::PageDown, 4);
        assert_eq!(title(&l), "Alien Breed");
        l.nav(Nav::PageDown, 4);
        l.nav(Nav::Down, 4);
        assert_eq!(title(&l), "Bill's Tomato Game");
        l.nav(Nav::PageUp, 4);
        assert_eq!(title(&l), "Banshee", "first to the top of its own shelf");
        l.nav(Nav::PageUp, 4);
        assert_eq!(title(&l), "Alien Breed");
    }

    #[test]
    fn navigation_and_shelves() {
        let mut l = launcher();
        assert_eq!(l.current().unwrap().title(), "1943");
        l.nav(Nav::Down, 4);
        l.nav(Nav::Down, 4);
        assert_eq!(l.current().unwrap().title(), "Alien Breed");
        assert_eq!(l.first, 1);
        l.nav(Nav::End, 4);
        assert_eq!(l.current().unwrap().title(), "Zool");
        l.open_shelf('B', 4);
        assert_eq!(l.current().unwrap().title(), "Banshee");
        assert_eq!(l.hit(0, 0), Hit::Shelf('B'));
        assert_eq!(l.hit(1, 0), Hit::Game(l.selected));
        assert_eq!(l.hit(1, 1), Hit::Nothing, "no second column");
        l.nav(Nav::Home, 4);
        assert_eq!(l.first, 0);
        l.open_shelf('Z', 4);
        assert_eq!(l.first, l.rows.len() - 4, "no empty space at the end");
        assert_eq!(l.hit(10, 0), Hit::Nothing);
    }

    #[test]
    fn long_titles_are_shortened() {
        let t = "Archer Maclean's Pool - The Ultimate Snooker and Pool Simulation";
        assert_eq!(short_title(t), "Archer Maclean's Pool - The Ultimate Sno...");
        assert_eq!(short_title("Zool"), "Zool");
        assert_eq!(short_title(&"x".repeat(40)), "x".repeat(40));
    }

    #[test]
    fn scroll_bar_thumb() {
        let mut l = launcher(); // 12 rows
        assert_eq!(l.thumb(12, 300), None);
        l.first = 0;
        assert_eq!(l.thumb(4, 300), Some((0, 100)));
        l.first = 8;
        assert_eq!(l.thumb(4, 300), Some((200, 100)));
        l.drag_thumb(100, 4, 300);
        assert_eq!(l.first, 4);
        l.drag_thumb(999, 4, 300);
        assert_eq!(l.first, 8);
        // Sideways: 8 columns, 4 in view.
        let mut l = Launcher::new(many('C', 80));
        assert_eq!(l.hthumb(0, 300), Some((0, 150)));
        l.drag_hthumb(0, 150, 300);
        assert_eq!(l.groups[0].offset, 4);
        assert_eq!(l.hthumb(0, 300), Some((150, 150)));
    }

    #[test]
    fn heading_sticks_while_its_games_scroll_past() {
        let names = ["Alien", "Amnios", "Apidya", "Archer", "Banshee", "Body Blows"];
        let mut l = Launcher::new(names.map(game).to_vec());
        // Rows: [A] A0 A1 A2 A3 [B] B0 B1
        assert_eq!(l.sticky(), None, "the heading itself is at the top");
        l.first = 2;
        assert_eq!(l.sticky(), Some('A'));
        assert_eq!(l.hit(0, 0), Hit::Shelf('A'));
        assert_eq!(l.hit(1, 0), Hit::Game(2));
        l.first = 4;
        assert_eq!(l.sticky(), None, "next heading right below");
        l.first = 6;
        assert_eq!(l.sticky(), Some('B'));
        l.first = 3;
        l.selected = 2; // Apidya, on row 3
        l.scroll_into_view(4);
        assert_eq!(l.first, 2);
        assert_eq!(l.hit(1, 0), Hit::Game(2));
    }

    #[test]
    fn a_search_lists_matches_in_one_column_as_it_is_typed() {
        let mut l = Launcher::new(["Alien Breed 2 AGA", "Alien Breed 3D", "Superfrog", "Super Stardust AGA", "Zool"].map(game).to_vec());
        l.nav(Nav::End, 20);
        assert_eq!(l.current().unwrap().title(), "Zool");
        // Letter by letter: "s", "su", "sup"...; spaces and case don't matter.
        l.set_query("s", 20);
        assert_eq!(l.games.len(), 2, "Superfrog, Super Stardust");
        assert!(l.searching());
        assert!(!l.rows.iter().any(|r| matches!(r, Row::Shelf(_))), "no letter headings");
        assert_eq!(l.current().unwrap().title(), "Super Stardust AGA", "Zool doesn't match: the first match is");
        assert_eq!(l.hit(0, 0), Hit::Game(0));
        // One column: the second match is on the next line, nothing beside it.
        assert_eq!(l.hit(1, 0), Hit::Game(1));
        assert_eq!(l.hit(0, 1), Hit::Nothing);
        l.nav(Nav::Down, 20);
        assert_eq!(l.current().unwrap().title(), "Superfrog");
        l.set_query("superst", 20);
        assert_eq!(l.games.len(), 1);
        // Every word must match, in the title or the folder's name.
        l.set_query("breed 3d", 20);
        assert_eq!(l.current().unwrap().title(), "Alien Breed 3D");
        l.set_query("ALIENBREED", 20);
        assert_eq!(l.games.len(), 2);
        l.set_query("xyz", 20);
        assert!(l.games.is_empty() && l.rows.is_empty() && l.current().is_none());
        // Back to "alien breed 3d", then cleared: the whole list, shelves and all, with
        // the game found still selected.
        l.set_query("alien breed 3d", 20);
        l.set_query("", 20);
        assert_eq!(l.games.len(), 5);
        assert_eq!(l.shelves(), vec!['A', 'S', 'Z']);
        assert_eq!(l.current().unwrap().title(), "Alien Breed 3D");
    }

    #[test]
    fn favourites_have_a_shelf_above_the_letters() {
        let mut l = launcher(); // 1943, 4D Sports, Alien Breed, Banshee, Bill's..., Lotus, Zool
        let title = |l: &Launcher| l.current().unwrap().title().to_string();
        l.selected = 5; // Lotus
        // Zool, then Banshee: in order of name, and still on their letters' shelves.
        l.toggle_favourite(6, 20);
        assert_eq!(l.shelves(), vec![FAVOURITES, '#', 'A', 'B', 'L', 'Z']);
        assert_eq!(title(&l), "Lotus", "the selected game stays selected");
        l.toggle_favourite(4, 20);
        assert_eq!(l.favourites, ["Zool", "Banshee"]);
        assert_eq!((l.games[0].title(), l.games[1].title(), l.games.len(), l.all.len()), ("Banshee", "Zool", 9, 7));
        assert_eq!((l.hit(0, 0), l.hit(1, 0)), (Hit::Shelf(FAVOURITES), Hit::Game(0)));
        // A search lists each game once, found by its letter when it's cleared.
        l.set_query("zool", 20);
        assert_eq!(l.games.len(), 1);
        l.set_query("", 20);
        assert_eq!(l.selected, 8);
        // Taken out from its own shelf there: it's still selected, under its letter.
        l.selected = 1;
        l.toggle_favourite(1, 20);
        assert_eq!((title(&l), l.selected, l.games.len()), ("Zool".to_string(), 7, 8));
        l.toggle_favourite(0, 20);
        assert_eq!(l.shelves(), vec!['#', 'A', 'B', 'L', 'Z'], "no shelf without favourites");
        // One that isn't there just now is remembered.
        let l = Launcher::with_favourites(vec![game("Zool")], &["Gone".to_string()]);
        assert_eq!((l.shelves(), l.favourites.len()), (vec!['Z'], 1));
    }

    #[test]
    fn a_scrolled_list_stays_put_as_favourites_change() {
        let mut games = many('A', 9);
        games.extend(many('B', 9));
        let mut l = Launcher::new(games); // [A] and 9 rows, [B] and 9 rows
        l.scroll(10, 6);
        assert_eq!(l.rows[l.first], Row::Shelf('B'));
        let Hit::Game(i) = l.hit(3, 0) else { panic!() };
        l.toggle_favourite(i, 6);
        assert_eq!(l.rows[l.first], Row::Shelf('B'));
        let Hit::Game(i) = l.hit(3, 0) else { panic!() };
        assert_eq!(l.games[i].title(), "B02");
        l.toggle_favourite(i, 6);
        assert_eq!((l.rows[l.first], l.first), (Row::Shelf('B'), 10));
    }

    #[test]
    fn many_results_are_one_long_column() {
        let mut l = Launcher::new(many('B', 45));
        l.set_query("b", 12);
        assert_eq!(l.rows.len(), 45, "a line each, no sideways scroll bar");
        assert_eq!(l.groups[0].cols(), 1);
        l.nav(Nav::End, 12);
        assert_eq!(l.current().unwrap().title(), "B44");
        assert_eq!(l.first, 45 - 12, "scrolled down to it");
        l.nav(Nav::Right, 12);
        assert_eq!(l.current().unwrap().title(), "B44", "no column beside it");
    }
}
