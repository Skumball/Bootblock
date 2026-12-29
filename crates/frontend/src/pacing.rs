//! Smooth 50 Hz: pacing frames by a display whose refresh rate 50 frames a second divide
//! evenly, and the rest of the frame timing.

/// Refreshes per emulated frame at `hz`, if the emulator can lock to it.
pub fn refreshes_per_frame(hz: u32) -> Option<u32> {
    (hz % 50 == 0 && hz > 0).then_some(hz / 50)
}

/// Locked to the display at `n` refreshes per frame: keep waiting for refreshes at time
/// `t` (seconds), given when the previous frame's refresh came? The frame goes out on the
/// refresh nearest 1/50 s after the previous one, however long making it took.
pub fn keep_waiting(t: f64, last_vsync: f64, n: u32) -> bool {
    let period = 1.0 / (50.0 * n as f64);
    t < last_vsync + 1.0 / 50.0 - period / 2.0
}

/// Blank, silent frames in a row before a game runs flat out (so a short black flash
/// between screens plays at normal speed).
pub const QUIET_TO_WARP: u32 = 5;

/// A frame of sound with nothing audible in it (the samples barely move).
pub fn is_silent(samples: &[i16]) -> bool {
    let (lo, hi) = samples.iter().fold((i16::MAX, i16::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    samples.is_empty() || (hi as i32 - lo as i32) < 64
}

/// Audio drift correction: stereo frames to drop (negative: to repeat) from the next
/// buffer, given how many buffers are queued and the target.
pub fn audio_trim(queued: usize, target: usize) -> i32 {
    if queued > target + 1 {
        2
    } else if queued + 1 < target {
        -2
    } else {
        0
    }
}

/// How many frames fast-forward runs in the time of one.
pub const FAST: usize = 2;

/// Fast-forward's sound: one frame's worth (`frame` samples, stereo pairs) of `sound`, the
/// frames run in its time, at the right pitch: the start of it, faded in from what came
/// after the piece played last (`tail`, kept for next time) so the jumps don't click.
pub fn fast_sound(sound: &[i16], frame: usize, tail: &mut Vec<i16>) -> Vec<i16> {
    let frame = frame.min(sound.len()) & !1;
    let mut out = sound[..frame].to_vec();
    let fade = tail.len().min(frame) & !1;
    for i in 0..fade {
        let (k, n) = ((i / 2) as i32, (fade / 2) as i32);
        out[i] = ((tail[i] as i32 * (n - k) + out[i] as i32 * k) / n) as i16;
    }
    tail.clear();
    tail.extend_from_slice(&sound[frame..(frame + FADE).min(sound.len())]);
    out
}

/// How much of the sound left out is faded over: 5 ms, stereo.
const FADE: usize = 480;

/// Which controller is whose, from the ones plugged in: the first found is player 1's, the
/// next player 2's, and each stays so. Player 1's gone for good (`AWAY` looks): player 2
/// is alone, and becomes player 1.
#[derive(Debug, Default)]
pub struct Players {
    pub pads: [Option<u32>; 2],
    away: u32,
}

const AWAY: u32 = 500;

impl Players {
    /// `plugged`: a bit for each of the controllers plugged in.
    pub fn update(&mut self, plugged: u8) {
        for p in self.pads.iter_mut() {
            *p = p.filter(|&i| plugged & 1 << i != 0);
        }
        for i in 0..4 {
            if plugged & 1 << i != 0 && !self.pads.contains(&Some(i)) {
                if let Some(p) = self.pads.iter_mut().find(|p| p.is_none()) {
                    *p = Some(i);
                }
            }
        }
        self.away = if self.pads[0].is_none() && self.pads[1].is_some() { self.away + 1 } else { 0 };
        if self.away > AWAY {
            self.settle();
        }
    }

    /// A lone controller is player 1's (at once: a game is starting).
    pub fn settle(&mut self) {
        if self.pads[0].is_none() {
            self.pads.swap(0, 1);
        }
        self.away = 0;
    }
}

/// Who has port 1: the mouse, or the second player's controller. Plugging a second
/// controller in gives it the port, and so does using it; the mouse gets it back by being
/// moved or clicked once the controller has been still for half a second (a knock on the
/// desk in a two-player game doesn't count).
#[derive(Debug, Default)]
pub struct Port1 {
    /// The second controller has it.
    pub pad: bool,
    plugged: bool,
    /// Frames since the controller was last used, and how far the mouse has moved lately.
    still: u32,
    moved: i32,
}

const STILL: u32 = 25;
const MOVED: i32 = 40;

impl Port1 {
    /// Each frame: is the second controller plugged in, and in use?
    pub fn frame(&mut self, plugged: bool, used: bool) {
        if !plugged {
            *self = Port1::default();
            return;
        }
        if used || !self.plugged {
            self.pad = true;
            self.still = 0;
            self.moved = 0;
        } else {
            self.still = self.still.saturating_add(1);
            self.moved = (self.moved - 2).max(0);
        }
        self.plugged = true;
    }

    /// The mouse moved this far, or was clicked: does the Amiga see it?
    pub fn mouse(&mut self, by: i32, click: bool) -> bool {
        if self.pad && self.still >= STILL {
            self.moved = self.moved.saturating_add(by);
            if click || self.moved > MOVED {
                self.pad = false;
            }
        }
        !self.pad
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_sound_joins_without_a_click() {
        // A steady rise: each piece is a frame long and starts where the last one led.
        let ramp = |from: i16| (0..3840).map(|i| from + (i / 2) as i16).collect::<Vec<i16>>();
        let mut tail = Vec::new();
        let a = fast_sound(&ramp(0), 960, &mut tail);
        assert_eq!((a.len(), a[0], a[959], tail.len()), (960, 0, 479, 480));
        let b = fast_sound(&ramp(1920), 960, &mut tail);
        assert_eq!(b[0], 480, "carries on from the last piece");
        assert_eq!(b[480], 1920 + 240, "and is the new one after the fade");
        // One frame only (a slow PC): all of it, nothing left over.
        let c = fast_sound(&ramp(0)[..960], 960, &mut tail);
        assert_eq!((c.len(), tail.len()), (960, 0));
        assert!(fast_sound(&[], 960, &mut tail).is_empty());
    }

    #[test]
    fn controllers_keep_their_players() {
        let mut p = Players::default();
        p.update(0b0100);
        assert_eq!(p.pads, [Some(2), None]);
        p.update(0b0101);
        assert_eq!(p.pads, [Some(2), Some(0)], "the second one found is player 2's");
        // Player 1's drops out and comes back.
        p.update(0b0001);
        assert_eq!(p.pads, [None, Some(0)]);
        p.update(0b0101);
        assert_eq!(p.pads, [Some(2), Some(0)]);
        // Gone for good, or a new game: the one left is player 1's.
        for _ in 0..=AWAY {
            p.update(0b0001);
        }
        assert_eq!(p.pads, [Some(0), None]);
        p.pads = [None, Some(3)];
        p.settle();
        assert_eq!(p.pads, [Some(3), None]);
    }

    #[test]
    fn port_1_goes_to_whoever_uses_it() {
        let mut p = Port1::default();
        p.frame(false, false);
        assert!(p.mouse(1, false), "one controller: always the mouse's");
        p.frame(true, false);
        assert!(p.pad, "plugged in");
        assert!(!p.mouse(500, true), "too soon");
        for _ in 0..30 {
            p.frame(true, false);
        }
        assert!(!p.mouse(3, false), "a knock");
        assert!(p.mouse(60, false) && p.mouse(1, false));
        p.frame(true, true);
        assert!(!p.mouse(60, true), "the controller again");
        for _ in 0..30 {
            p.frame(true, false);
        }
        assert!(p.mouse(0, true), "a click");
        p.frame(true, true);
        p.frame(false, false);
        assert!(p.mouse(1, false), "unplugged");
    }

    #[test]
    fn refresh_choice() {
        assert_eq!(refreshes_per_frame(100), Some(2));
        assert_eq!(refreshes_per_frame(60), None);
        assert_eq!(audio_trim(6, 3), 2);
        assert_eq!(audio_trim(1, 3), -2);
        assert_eq!(audio_trim(3, 3), 0);
        assert!(is_silent(&[0; 960]));
        assert!(is_silent(&[-20, 10, 30, -5]), "a filter settling near zero is silent");
        assert!(!is_silent(&[0, 900, -900, 0]));
        // 100 Hz, previous frame on the refresh at 0 s: refreshes come every 10 ms.
        // Work done quickly (3 ms): wait through the 10 ms refresh to the 20 ms one.
        assert!(keep_waiting(0.003, 0.0, 2));
        assert!(keep_waiting(0.010, 0.0, 2));
        // Work that took 12 ms (past the first refresh) still goes out at 20 ms, not 30.
        assert!(!keep_waiting(0.0201, 0.0, 2));
        assert!(keep_waiting(0.012, 0.0, 2));
    }
}
