//! Show the game picture as large as the screen allows.
//!
//! The picture is cropped to the area the game displays (see `machine::view`) and scaled
//! up until it touches the top and bottom of the screen (or the sides, on a narrow
//! screen), keeping lores pixels square. Scaling is "sharp bilinear": every Amiga pixel
//! becomes a solid block and only the one-pixel seams between blocks are blended, so any
//! scale looks even.

pub use machine::view::AutoView;

/// Size of the picture that fills the window with a crop of `w` x `h` framebuffer
/// pixels (square lores pixels: two framebuffer columns per line).
pub fn fill(win_w: u32, win_h: u32, w: u32, h: u32) -> (u32, u32) {
    let (lores_w, lines) = ((w / 2).max(1), h.max(1));
    if win_w * lines > win_h * lores_w {
        ((win_h * lores_w / lines).max(1), win_h.max(1))
    } else {
        (win_w.max(1), (win_w * lines / lores_w).max(1))
    }
}

/// Per output position: first source index and the weight (0..=256) of the next one.
fn axis(src: u32, dst: u32) -> Vec<(u32, u32)> {
    let k = dst as f64 / src as f64;
    (0..dst)
        .map(|i| {
            let u = ((i as f64 + 0.5) / k - 0.5).max(0.0);
            let i0 = (u.floor() as u32).min(src - 1);
            let f = u - i0 as f64;
            let sharp = ((f - 0.5) * k + 0.5).clamp(0.0, 1.0);
            let w = if i0 + 1 >= src { 0 } else { (sharp * 256.0).round() as u32 };
            (i0, w)
        })
        .collect()
}

#[inline]
fn blend(a: u32, b: u32, w: u32) -> u32 {
    if w == 0 {
        return a;
    }
    if w == 256 {
        return b;
    }
    let iw = 256 - w;
    let rb = ((a & 0xFF00FF) * iw + (b & 0xFF00FF) * w) >> 8 & 0xFF00FF;
    let g = ((a & 0x00FF00) * iw + (b & 0x00FF00) * w) >> 8 & 0x00FF00;
    rb | g
}

/// Helper threads the scaler shares its rows with, so a frame's scaling takes a
/// fraction of the time on the thread that runs the game (the picture is identical).
struct Pool {
    jobs: Vec<std::sync::mpsc::Sender<Job>>,
    done: std::sync::mpsc::Receiver<()>,
}

/// A band of rows for a helper: run on raw pointers into buffers the scaler owns,
/// which stay put (and aren't touched elsewhere) until the helper reports it done.
type Job = Box<dyn FnOnce() + Send>;

/// A pointer that may be handed to a helper (see Job).
#[derive(Clone, Copy)]
struct Ptr<T>(*mut T);
unsafe impl<T> Send for Ptr<T> {}
unsafe impl<T> Sync for Ptr<T> {}

impl Pool {
    fn new() -> Option<Pool> {
        // Up to three helpers, leaving a core for the game where there are few.
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let n = cores.saturating_sub(2).clamp(if cores >= 2 { 1 } else { 0 }, 3);
        if n == 0 {
            return None;
        }
        let (done_tx, done) = std::sync::mpsc::channel();
        let jobs = (0..n)
            .map(|i| {
                let (tx, rx) = std::sync::mpsc::channel::<Job>();
                let done_tx = done_tx.clone();
                std::thread::Builder::new()
                    .name(format!("scaler {i}"))
                    .spawn(move || {
                        while let Ok(job) = rx.recv() {
                            job();
                            if done_tx.send(()).is_err() {
                                break;
                            }
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Pool { jobs, done })
    }

    /// Split `0..n` into bands, one per helper plus one for this thread; run `work` on
    /// each, and return once all are done.
    fn split(&self, n: usize, work: impl Fn(usize, usize) + Sync) {
        let parts = self.jobs.len() + 1;
        let band = n.div_ceil(parts);
        // The helpers get a reference to `work` that outlives nothing: this waits below
        // for every one of them before `work` goes out of scope.
        let w: &(dyn Fn(usize, usize) + Sync) = &work;
        let w: &'static (dyn Fn(usize, usize) + Sync) = unsafe { std::mem::transmute(w) };
        let mut sent = 0;
        for (k, tx) in self.jobs.iter().enumerate() {
            let (a, b) = ((k + 1) * band, ((k + 2) * band).min(n));
            if a >= b {
                continue;
            }
            if tx.send(Box::new(move || w(a, b))).is_ok() {
                sent += 1;
            } else {
                w(a, b);
            }
        }
        work(0, band.min(n));
        for _ in 0..sent {
            self.done.recv().ok();
        }
    }
}

/// Reusable scaler (keeps its tables and scratch buffer between frames).
#[derive(Default)]
pub struct Scaler {
    key: (u32, u32, [u32; 4]),
    xs: Vec<(u32, u32)>,
    ys: Vec<(u32, u32)>,
    rows: Vec<u32>,
    pub out: Vec<u32>,
    /// Helper threads, started with the first frame (none on a single core).
    pool: Option<Option<Pool>>,
}

impl Scaler {
    /// Scale `crop` of `src` (rows of `stride` pixels) to `dw` x `dh` into `self.out`.
    pub fn run(&mut self, src: &[u32], stride: u32, crop: [u32; 4], dw: u32, dh: u32) {
        let (cw, ch) = (crop[2] - crop[0], crop[3] - crop[1]);
        if self.key != (dw, dh, crop) {
            self.key = (dw, dh, crop);
            self.xs = axis(cw, dw);
            self.ys = axis(ch, dh);
        }
        self.rows.resize((ch * dw) as usize, 0);
        self.out.resize((dw * dh) as usize, 0);
        let dw = dw as usize;
        let (xs, ys) = (&self.xs, &self.ys);
        let rows = Ptr(self.rows.as_mut_ptr());
        let out = Ptr(self.out.as_mut_ptr());
        // Horizontal pass over the source rows `a..b`.
        let horizontal = |a: usize, b: usize| {
            let rows = rows;
            for y in a..b {
                let line = &src[((crop[1] as usize + y) * stride as usize + crop[0] as usize)..][..cw as usize];
                // Each band writes only its own rows.
                let row = unsafe { std::slice::from_raw_parts_mut(rows.0.add(y * dw), dw) };
                for (o, &(i0, w)) in row.iter_mut().zip(xs) {
                    let a = line[i0 as usize];
                    *o = if w == 0 { a } else { blend(a, line[i0 as usize + 1], w) };
                }
            }
        };
        // Vertical pass, output rows `a..b` (reading the finished horizontal rows).
        let vertical = |a: usize, b: usize| {
            let (rows, out) = (rows, out);
            let row = |i: usize| unsafe { std::slice::from_raw_parts(rows.0.add(i * dw) as *const u32, dw) };
            for (y, &(i0, w)) in ys.iter().enumerate().take(b).skip(a) {
                let dst = unsafe { std::slice::from_raw_parts_mut(out.0.add(y * dw), dw) };
                let first = row(i0 as usize);
                if w == 0 {
                    dst.copy_from_slice(first);
                } else {
                    let next = row(i0 as usize + 1);
                    if w == 256 {
                        dst.copy_from_slice(next);
                    } else {
                        for ((d, &p), &q) in dst.iter_mut().zip(first).zip(next) {
                            *d = blend(p, q, w);
                        }
                    }
                }
            }
        };
        match self.pool.get_or_insert_with(Pool::new) {
            Some(pool) => {
                pool.split(ch as usize, horizontal);
                pool.split(dh as usize, vertical);
            }
            None => {
                horizontal(0, ch as usize);
                vertical(0, dh as usize);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use machine::view::VIEW;

    #[test]
    fn integer_scale_is_exact_blocks() {
        let src = [0x000000, 0xFFFFFF, 0x102030, 0x405060];
        let mut s = Scaler::default();
        s.run(&src, 2, [0, 0, 2, 2], 4, 4);
        assert_eq!(&s.out[0..4], &[0, 0, 0xFFFFFF, 0xFFFFFF]);
        assert_eq!(&s.out[4..8], &[0, 0, 0xFFFFFF, 0xFFFFFF]);
        assert_eq!(&s.out[8..12], &[0x102030, 0x102030, 0x405060, 0x405060]);
        s.run(&src, 2, [0, 0, 2, 2], 2, 2);
        assert_eq!(s.out, src);
    }

    #[test]
    fn non_integer_scale_blends_only_seams() {
        let src: Vec<u32> = (0..10).map(|i| if i % 2 == 0 { 0 } else { 0xFFFFFF }).collect();
        let mut s = Scaler::default();
        s.run(&src, 10, [0, 0, 10, 1], 25, 1);
        let blended = s.out.iter().filter(|&&p| p != 0 && p != 0xFFFFFF).count();
        assert!(blended <= 9, "at most one blended column per seam, got {blended}");
    }

    #[test]
    fn fills_the_screen() {
        let v = (VIEW[2] - VIEW[0], VIEW[3] - VIEW[1]);
        assert_eq!(fill(1920, 1080, v.0, v.1), (1397, 1080));
        // A 320 x 224 game area fills a 1080p screen's height.
        assert_eq!(fill(1920, 1080, 640, 224), (1542, 1080));
        assert!(VIEW[2] <= machine::SCREEN_W as u32 && VIEW[3] <= machine::SCREEN_H as u32);
    }
}

#[cfg(test)]
mod bench {
    #[test]
    #[ignore]
    fn speed() {
        let src: Vec<u32> = (0..768 * 286).map(|i| (i as u32).wrapping_mul(2654435761)).collect();
        let mut s = super::Scaler::default();
        for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
            let (dw, dh) = super::fill(w, h, 704, 272);
            let t = std::time::Instant::now();
            for _ in 0..100 {
                s.run(&src, 768, [64, 20, 704, 276], dw, dh);
            }
            println!("{dw}x{dh}: {:.2} ms per frame", t.elapsed().as_secs_f64() * 10.0);
        }
    }
}
