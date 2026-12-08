//! Which part of the framebuffer a game shows: the crop the window displays (and the
//! test tool's screenshots use). It follows the game straight away: it widens in the same
//! frame the game shows more (nothing is ever cut off) and tightens as soon as a smaller
//! area has held for a few frames (so areas that flicker frame to frame don't make it
//! pump). At a screen change through a blank frame it starts afresh, so the new screen
//! gets its view in one step. It never goes below 320 x 200, so a small logo isn't blown
//! up.

use std::collections::VecDeque;

/// Starting view, in framebuffer pixels (hires columns, one row per line): the standard
/// PAL display area with a little overscan, lores $70-$1D0 across and lines $24-$134.
pub const VIEW: [u32; 4] = [(0x70 - 0x50) * 2, 0x24 - 0x1A, (0x1D0 - 0x50) * 2, 0x134 - 0x1A];

/// Smallest crop: 320 lores pixels by 200 lines.
const MIN_W: u32 = 640;
const MIN_H: u32 = 200;
/// Frames of history the crop is measured over (about a fifth of a second).
const HISTORY: usize = 10;
/// Frames a smaller crop must hold before the view tightens to it (none: as soon as the
/// last HISTORY frames all fit inside it).
const SETTLE: u32 = 1;

/// Chooses the part of the framebuffer to show.
pub struct AutoView {
    fb: (u32, u32),
    history: VecDeque<[u32; 4]>,
    pending: Option<([u32; 4], u32)>,
    pub current: [u32; 4],
    /// A blank frame (one colour all over) has been shown since the last picture: the
    /// screen is changing, so the next picture starts the view afresh.
    cut: bool,
}

fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

impl AutoView {
    pub fn new(fb_w: u32, fb_h: u32) -> AutoView {
        AutoView { fb: (fb_w, fb_h), history: VecDeque::new(), pending: None, current: VIEW, cut: false }
    }

    /// Grow `r` to the minimum size around its centre, inside the framebuffer.
    fn at_least_min(&self, r: [u32; 4]) -> [u32; 4] {
        let grow = |lo: u32, hi: u32, min: u32, limit: u32| -> (u32, u32) {
            if hi - lo >= min {
                return (lo, hi);
            }
            let min = min.min(limit);
            let centre = (lo + hi) / 2;
            let lo = centre.saturating_sub(min / 2).min(limit - min);
            (lo, lo + min)
        };
        let (x0, x1) = grow(r[0], r[2], MIN_W, self.fb.0);
        let (y0, y1) = grow(r[1], r[3], MIN_H, self.fb.1);
        // Whole lores pixels.
        [x0 & !1, y0, (x1 + 1).min(self.fb.0) & !1, y1]
    }

    /// Feed the playfield area of the frame just finished (None: border only), and
    /// whether any frame since the last call was blank. Returns true if the view changed.
    ///
    /// Games change screens through a blank frame (a fade or cut to black). The old
    /// screen's areas are forgotten there and the new screen's first picture sets the
    /// view in one step, while it's still dark, so the view doesn't first widen to cover
    /// both screens and then snap to the new one a moment later.
    pub fn update(&mut self, area: Option<[u32; 4]>, blank: bool) -> bool {
        if blank {
            self.cut = true;
            return false;
        }
        if self.cut {
            if let Some(a) = area.filter(|a| a[2] > a[0] && a[3] > a[1]) {
                self.cut = false;
                self.history.clear();
                self.history.push_back(a);
                self.pending = None;
                let target = self.at_least_min(a);
                let changed = target != self.current;
                self.current = target;
                return changed;
            }
        }
        if let Some(a) = area {
            if a[2] > a[0] && a[3] > a[1] {
                self.history.push_back(a);
            }
        }
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
        let Some(seen) = self.history.iter().copied().reduce(union) else { return false };
        let target = self.at_least_min(seen);
        let cur = self.current;
        if target == cur {
            self.pending = None;
            return false;
        }
        if target[0] < cur[0] || target[1] < cur[1] || target[2] > cur[2] || target[3] > cur[3] {
            // The game shows more than the view: widen now (keeping what's shown).
            self.current = union(cur, target);
            self.pending = None;
            return true;
        }
        // Smaller: tighten only once it has held steady.
        let n = match self.pending {
            Some((t, n)) if t == target => n + 1,
            _ => 1,
        };
        if n >= SETTLE {
            self.current = target;
            self.pending = None;
            return true;
        }
        self.pending = Some((target, n));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_follows_the_game_promptly() {
        let mut v = AutoView::new(768, 286);
        let game = [80, 20, 720, 244]; // 320 x 224, inside the starting view
        // Smaller than the starting view: tightens on the first frame.
        assert!(v.update(Some(game), false));
        assert_eq!(v.current, game);
        // A taller screen widens the view in the same frame: nothing is cut off.
        assert!(v.update(Some([80, 0, 720, 256]), false));
        assert_eq!(v.current, [80, 0, 720, 256]);
        // Back to the game: tightens once the taller frame has left the short history.
        let mut frames = 0;
        while !v.update(Some(game), false) {
            frames += 1;
        }
        assert!(frames < HISTORY, "took {frames} frames");
        assert_eq!(v.current, game);
        // Fades (no picture) leave the view alone.
        assert!(!v.update(None, false));
        // A tiny area on its own is shown at no less than 320 x 200, centred.
        let mut w = AutoView::new(768, 286);
        for _ in 0..HISTORY {
            w.update(Some([300, 100, 400, 140]), false);
        }
        assert_eq!(w.current[2] - w.current[0], MIN_W);
        assert_eq!(w.current[3] - w.current[1], MIN_H);
    }

    #[test]
    fn a_screen_change_through_black_sets_the_view_in_one_step() {
        let mut v = AutoView::new(768, 286);
        let menu = [100, 20, 740, 230];
        let briefing = [94, 0, 746, 210];
        for _ in 0..HISTORY {
            v.update(Some(menu), false);
        }
        // Fade to black, then the new screen: straight to its view, not first to one
        // covering both screens.
        assert!(!v.update(Some(menu), true));
        assert!(v.update(Some(briefing), false));
        assert_eq!(v.current, briefing);
        for _ in 0..HISTORY {
            assert!(!v.update(Some(briefing), false), "no second change");
        }
        // Without the black frame in between it still never cuts anything off.
        let mut w = AutoView::new(768, 286);
        w.update(Some(menu), false);
        w.update(Some(briefing), false);
        assert_eq!(w.current, [94, 0, 746, 230]);
    }
}
