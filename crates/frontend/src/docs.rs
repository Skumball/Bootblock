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
