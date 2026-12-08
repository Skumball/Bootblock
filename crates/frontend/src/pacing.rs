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

#[cfg(test)]
mod tests {
    use super::*;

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
