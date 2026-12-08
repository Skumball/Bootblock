// Bootblock's program icon: a bold white "B" on a rounded square in the program's blue.
// Shared by the build script (which puts it in the .exe at every icon size) and the
// frontend (for its preview test), so it is plain Rust with no dependencies.

/// The icon at `size` pixels square: 0xAARRGGBB, top row first (transparent outside the
/// rounded square).
pub fn b_icon(size: u32) -> Vec<u32> {
    // Within the unit square: the B's strokes (true for ink).
    fn ink(x: f64, y: f64) -> bool {
        // Where a bowl is: a box joined to a half disc on its right.
        let bowl = |x: f64, y: f64, top: f64, bottom: f64, right: f64| -> bool {
            let r = (bottom - top) / 2.0;
            let cy = (top + bottom) / 2.0;
            (y >= top && y <= bottom && x <= right) || ((x - right).powi(2) + (y - cy).powi(2) <= r * r && x > right)
        };
        let (left, stem, top, mid, bottom) = (0.27, 0.43, 0.17, 0.485, 0.83);
        let t = 0.13; // stroke thickness of the bowls
        if !(x >= left) {
            return false;
        }
        let upper = bowl(x, y, top, mid + t / 2.0, 0.55) && !(x > stem && bowl(x, y, top + t, mid - t / 2.0, 0.55));
        let lower = bowl(x, y, mid - t / 2.0, bottom, 0.58) && !(x > stem && bowl(x, y, mid + t / 2.0, bottom - t, 0.58));
        upper || lower || (x <= stem && y >= top && y <= bottom)
    }
    // The rounded square behind it.
    fn back(x: f64, y: f64) -> bool {
        let (m, r) = (0.03, 0.2);
        let cx = x.clamp(m + r, 1.0 - m - r);
        let cy = y.clamp(m + r, 1.0 - m - r);
        (x - cx).powi(2) + (y - cy).powi(2) <= r * r && x >= m && x <= 1.0 - m && y >= m && y <= 1.0 - m
    }
    let n = 4;
    let s = size as f64;
    let (blue, white) = ([0x30u32, 0x60, 0xB0], [0xFFu32, 0xFF, 0xFF]);
    let mut out = Vec::with_capacity((size * size) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut cover, mut white_n) = (0u32, 0u32);
            for sy in 0..n {
                for sx in 0..n {
                    let x = (px as f64 + (sx as f64 + 0.5) / n as f64) / s;
                    let y = (py as f64 + (sy as f64 + 0.5) / n as f64) / s;
                    if back(x, y) {
                        cover += 1;
                        if ink(x, y) {
                            white_n += 1;
                        }
                    }
                }
            }
            if cover == 0 {
                out.push(0);
                continue;
            }
            let a = cover * 255 / (n * n) as u32;
            let mix = |k: usize| (white[k] * white_n + blue[k] * (cover - white_n)) / cover;
            out.push(a << 24 | mix(0) << 16 | mix(1) << 8 | mix(2));
        }
    }
    out
}
