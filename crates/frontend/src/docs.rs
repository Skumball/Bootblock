//! A game folder's ReadMe and Manual: found by name and turned into lines to show.

use std::path::{Path, PathBuf};

/// Which of a game's documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doc {
    ReadMe,
    Manual,
}

impl Doc {
    pub fn name(self) -> &'static str {
        match self {
            Doc::ReadMe => "ReadMe",
            Doc::Manual => "Manual",
        }
    }

    fn stem(self) -> &'static str {
        match self {
            Doc::ReadMe => "readme",
            Doc::Manual => "manual",
        }
    }
}

/// The game folder's file for `doc`, if it has one: named ReadMe or Manual in any case,
/// bare or ending .txt or .doc (not the .info icon beside it).
pub fn find(dir: &Path, doc: Doc) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else { return false };
            let name = name.to_ascii_lowercase();
            let stem = doc.stem();
            name == stem || [".txt", ".doc"].iter().any(|ext| name == format!("{stem}{ext}"))
        })
        .collect();
    // The bare name first, for a folder that has both.
    found.sort_by_key(|p| p.extension().is_some());
    found.into_iter().next()
}

/// Lines to show of a document's bytes: Amiga text is Latin-1, tabs stop every 8, and
/// the console's escape codes (bold, colours) are left out. A ReadMe's standard WHDLoad
/// warranty paragraph, and the blank lines around the text, are skipped.
pub fn lines(bytes: &[u8], doc: Doc) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    let mut line = String::new();
    let mut col = 0;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        match b {
            b'\n' => {
                out.push(std::mem::take(&mut line).trim_end().to_string());
                col = 0;
            }
            b'\r' => {
                // CR LF is one line end; a lone CR as well.
                if bytes.get(i) != Some(&b'\n') {
                    out.push(std::mem::take(&mut line).trim_end().to_string());
                    col = 0;
                }
            }
            b'\t' => {
                let n = 8 - col % 8;
                line.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            // ESC [ ... letter, or the one-byte CSI (0x9B) ... letter.
            0x1B | 0x9B => {
                if b == 0x1B && bytes.get(i) == Some(&b'[') {
                    i += 1;
                } else if b == 0x1B {
                    continue;
                }
                while i < bytes.len() && !bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                i += 1;
            }
            0x0C => {} // form feed: a page break on a printer
            _ if b < 0x20 || (0x7F..0xA0).contains(&b) => {}
            _ => {
                line.push(b as char); // Latin-1 is the first 256 code points
                col += 1;
            }
        }
    }
    if !line.is_empty() {
        out.push(line.trim_end().to_string());
    }
    if doc == Doc::ReadMe {
        skip_warranty(&mut out);
    }
    while out.first().is_some_and(|l| l.is_empty()) {
        out.remove(0);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

/// Remove the "THIS PACKAGE COMES WITH ABSOLUTELY NO WARRANTY..." paragraph that heads
/// most WHDLoad installs (up to the blank line after it), and the blank lines that follow.
fn skip_warranty(lines: &mut Vec<String>) {
    let Some(start) = lines.iter().take(40).position(|l| l.to_ascii_uppercase().contains("NO WARRANTY")) else { return };
    // The paragraph starts after the blank line before it.
    let first = lines[..start].iter().rposition(|l| l.is_empty()).map_or(0, |b| b + 1);
    let mut end = start;
    while end < lines.len() && !lines[end].is_empty() {
        end += 1;
    }
    while end < lines.len() && lines[end].is_empty() {
        end += 1;
    }
    lines.drain(first..end);
}

/// `lines` made to fit `cols` characters. Where a block of lines (between blank ones) has one
/// too long, its lines are put back together into the paragraphs they were broken from and
/// wrapped afresh: simply wrapping them would leave a few words over from each. Lists,
/// headings, tables and drawings keep their lines. A block that fits stays as it is.
pub fn wrap(lines: &[String], cols: usize) -> Vec<String> {
    let cols = cols.max(8);
    // What every line is indented by is no use.
    let margin = lines.iter().filter(|l| !l.is_empty()).map(|l| indent(l)).min().unwrap_or(0);
    let lines: Vec<&str> = lines.iter().map(|l| l.get(margin..).unwrap_or("")).collect();
    let mut out = Vec::new();
    for (i, block) in lines.split(|l| l.is_empty()).enumerate() {
        if i > 0 {
            out.push(String::new());
        }
        if block.iter().all(|l| l.chars().count() <= cols) {
            out.extend(block.iter().map(|l| l.to_string()));
        } else {
            for p in paragraphs(block) {
                p.wrap(cols, &mut out);
            }
        }
    }
    out
}

/// A paragraph: what its first line and the rest are indented by, and its text.
struct Paragraph {
    first: usize,
    rest: usize,
    text: String,
}

/// Spaces before the text. (One byte each, so a place to cut at too.)
fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

/// An item of a list: "- ", "* ", "1. ", "2) ".
fn is_item(l: &str) -> bool {
    let Some((mark, _)) = l.trim_start().split_once(' ') else { return false };
    let number = mark.strip_suffix(['.', ')']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    number || matches!(mark, "-" | "*" | "+" | "o" | "\u{B7}" | "\u{BB}")
}

/// Where the text after the first wide gap in a line starts, if it has one: a table's
/// second column.
fn column(l: &str) -> Option<usize> {
    let from = indent(l);
    let gap = from + l[from..].find("   ")?;
    Some(gap + indent(&l[gap..]))
}

/// A line of sentences, not of a table or a drawing.
fn is_prose(l: &str) -> bool {
    let (mut words, mut marks) = (0, 0);
    for c in l.trim_start().chars() {
        if c.is_alphanumeric() || c == ' ' {
            words += 1;
        } else {
            marks += 1;
        }
    }
    column(l).is_none() && marks * 5 <= words
}

/// The paragraphs a block of lines was broken from: a line goes on with the one before if
/// that one is long, as they are where the text only ran out of room.
fn paragraphs(block: &[&str]) -> Vec<Paragraph> {
    const LONG: usize = 55;
    const LONGISH: usize = 40;
    let mut out: Vec<Paragraph> = Vec::new();
    // How many lines the last paragraph has so far.
    let mut count = 0;
    for (i, l) in block.iter().enumerate() {
        let (ind, text) = (indent(l), l.trim_start());
        let before = if i > 0 { block[i - 1] } else { "" };
        let n = before.chars().count();
        let goes_on = n >= LONG || n >= LONGISH && text.starts_with(char::is_lowercase) && !before.ends_with(['.', ':']);
        // Someone else speaks: a new line, after a whole sentence.
        let speaks = text.starts_with('"') && before.ends_with(['.', '!', '?', '"']);
        match out.last_mut() {
            // (The second line may be indented differently from the first; the others as it.)
            Some(p) if goes_on && !speaks && is_prose(before) && is_prose(l) && !is_item(l) && (count == 1 || ind == p.rest) => {
                p.rest = ind;
                p.text.push(' ');
                p.text.push_str(text);
                count += 1;
            }
            _ => {
                let rest = column(l).unwrap_or(ind + if is_item(l) { 2 } else { 0 });
                out.push(Paragraph { first: ind, rest, text: text.to_string() });
                count = 1;
            }
        }
    }
    out
}

impl Paragraph {
    fn wrap(&self, cols: usize, out: &mut Vec<String>) {
        // (Far to the right there'd be no room.)
        let rest = if self.rest > cols / 2 { self.first.min(cols / 4) } else { self.rest };
        let first = if self.first > cols / 2 && self.first + self.text.chars().count() > cols { rest } else { self.first };
        let start = |n: usize| (" ".repeat(n), n);
        let (mut line, mut len) = start(first);
        let mut empty = true;
        // Each word with the spaces before it, which go if a line breaks there.
        let mut text = &self.text[..];
        while !text.is_empty() {
            let spaces = indent(text);
            let word = &text[spaces..];
            let word = &word[..word.find(' ').unwrap_or(word.len())];
            text = &text[spaces + word.len()..];
            let n = word.chars().count();
            if !empty && len + spaces + n > cols {
                out.push(std::mem::take(&mut line));
                (line, len) = start(rest);
                empty = true;
            }
            if !empty {
                line.push_str(&" ".repeat(spaces));
                len += spaces;
            }
            // One longer than a line is cut.
            for c in word.chars() {
                if len == cols {
                    out.push(std::mem::take(&mut line));
                    (line, len) = start(rest);
                }
                line.push(c);
                len += 1;
            }
            empty = false;
        }
        out.push(line);
    }
}

/// The document's lines read from disk, or a line saying why it couldn't be.
pub fn load(path: &Path, doc: Doc) -> Vec<String> {
    match std::fs::read(path) {
        Ok(b) => {
            let l = lines(&b, doc);
            if l.is_empty() {
                vec![format!("The {} is empty.", doc.name())]
            } else {
                l
            }
        }
        Err(e) => vec![format!("Couldn't read the {}: {e}", doc.name())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warranty_header_is_skipped() {
        let text = b"\n THIS PACKAGE COMES WITH ABSOLUTELY NO WARRANTY OF ANY KIND, EITHER\n IMPLIED, STATUTORY OR OTHERWISE.\n\n This install applies to \"LionHeart\" \xA9 1993 Thalion\n\n Requires WHDLoad 17+\n";
        let l = lines(text, Doc::ReadMe);
        assert_eq!(l[0], " This install applies to \"LionHeart\" \u{A9} 1993 Thalion");
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn a_readme_without_the_header_is_whole() {
        let text = b"Short: HD-Installer\r\nType: game/patch\r\n\r\nThat install applies to it\r\n";
        assert_eq!(lines(text, Doc::ReadMe), ["Short: HD-Installer", "Type: game/patch", "", "That install applies to it"]);
    }

    #[test]
    fn warranty_later_in_the_file_still_goes() {
        let text = b"Title: Cannon Fodder\n\nVersion 3.3\n\n THIS PACKAGE COMES WITH ABSOLUTELY NO WARRANTY\n OF ANY KIND.\n\n Thanks\n";
        assert_eq!(lines(text, Doc::ReadMe), ["Title: Cannon Fodder", "", "Version 3.3", "", " Thanks"]);
    }

    #[test]
    fn manual_keeps_everything_but_escape_codes() {
        let text = b"\x1b[1mLIONHEART\x1b[0m\n\tby \x9b3mThalion\x9b0m\nNO WARRANTY here\n";
        assert_eq!(lines(text, Doc::Manual), ["LIONHEART", "        by Thalion", "NO WARRANTY here"]);
    }

    #[test]
    fn tabs_line_up_after_text() {
        assert_eq!(lines(b"ab\tc\n", Doc::Manual), ["ab      c"]);
    }

    fn wrapped(text: &str, cols: usize) -> Vec<String> {
        wrap(&lines(text.as_bytes(), Doc::Manual), cols)
    }

    #[test]
    fn broken_lines_are_paragraphs_again() {
        let text = "  The aim of the game is to pick up figures which appear at the caves\n  and to take them to the cave shown.\n\n  Fly well!\n";
        assert_eq!(wrapped(text, 40), ["The aim of the game is to pick up", "figures which appear at the caves and to", "take them to the cave shown.", "", "Fly well!"]);
        let talk = "\"Who are you?\", he asked, trying to sound braver than he felt.\n\"I'm Squeak\", replied the blue creature nervously and quietly\n";
        assert_eq!(wrapped(talk, 64), ["\"Who are you?\", he asked, trying to sound braver than he felt.", "\"I'm Squeak\", replied the blue creature nervously and quietly"]);
        assert_eq!(wrapped(talk, 50).len(), 4);
        // It all fits: as it was.
        assert_eq!(wrapped(text, 80), ["The aim of the game is to pick up figures which appear at the caves", "and to take them to the cave shown.", "", "Fly well!"]);
    }

    #[test]
    fn lists_and_tables_keep_their_lines() {
        let text = "FEATURES\n- fixed a bug of the original game: a byte read from $ffffxxxx\n- added the manual\nLives:  how many helicopters you have left to play with in this game\n        You start with 3.\nF1      starts\n";
        assert_eq!(
            wrapped(text, 40),
            ["FEATURES", "- fixed a bug of the original game: a", "  byte read from $ffffxxxx", "- added the manual", "Lives:  how many helicopters you have", "        left to play with in this game", "        You start with 3.", "F1      starts"]
        );
        // A second column lines up under itself.
        assert_eq!(wrapped("Fire      throws the stone you carry at the animals", 30), ["Fire      throws the stone you", "          carry at the animals"]);
    }

    #[test]
    fn drawings_are_not_joined() {
        let art = format!("{}\n{}\nx{}\n", "/\\".repeat(30), "\\/".repeat(30), " ".repeat(20));
        assert_eq!(wrapped(&art, 59), [&"/\\".repeat(30)[..59], "\\", &"\\/".repeat(30)[..59], "/", "x"]);
    }

    /// Nothing is lost or too wide, in any width, whatever the text (and every document
    /// under AMIGA_DOCS, if that's set).
    #[test]
    fn wrapping_loses_nothing() {
        fn files(dir: &Path, out: &mut Vec<Vec<u8>>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    files(&e.path(), out);
                }
            }
            out.extend([Doc::ReadMe, Doc::Manual].iter().filter_map(|&d| std::fs::read(find(dir, d)?).ok()));
        }
        let mut texts = vec![b"\n a  b\n\n\n  \xE9t\xE9 \xA9 1992 a_very_long_word_that_will_not_fit_in_the_line\n                                        far right, with more words after it than fit\n".to_vec()];
        if let Ok(dir) = std::env::var("AMIGA_DOCS") {
            files(dir.as_ref(), &mut texts);
        }
        eprintln!("{} documents", texts.len());
        for t in &texts {
            let whole = lines(t, Doc::Manual);
            let letters = |l: &[String]| l.iter().flat_map(|l| l.chars()).filter(|c| *c != ' ').collect::<String>();
            for cols in [8, 20, 48, 76, 120] {
                let w = wrap(&whole, cols);
                assert_eq!(letters(&w), letters(&whole));
                assert!(w.iter().all(|l| l.chars().count() <= cols), "{cols}");
            }
        }
    }

    #[test]
    fn files_are_found_in_any_case_but_not_icons() {
        let dir = std::env::temp_dir().join(format!("bootblock_docs_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("README"), b"x").unwrap();
        std::fs::write(dir.join("ReadMe.info"), b"x").unwrap();
        std::fs::write(dir.join("Manual.txt"), b"x").unwrap();
        assert_eq!(find(&dir, Doc::ReadMe), Some(dir.join("README")));
        assert_eq!(find(&dir, Doc::Manual), Some(dir.join("Manual.txt")));
        std::fs::remove_file(dir.join("Manual.txt")).unwrap();
        assert_eq!(find(&dir, Doc::Manual), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
