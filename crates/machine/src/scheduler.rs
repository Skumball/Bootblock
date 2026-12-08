//! Event scheduler keyed on CPU clocks (8 per colour clock). Chipset devices schedule
//! their next state change here; the CPU runs freely until the earliest event.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    EndOfLine,
}

#[derive(Default)]
pub struct Scheduler {
    queue: BinaryHeap<Reverse<(u64, u64, Event)>>,
    seq: u64,
}

impl Scheduler {
    pub fn schedule(&mut self, at: u64, ev: Event) {
        self.seq += 1;
        self.queue.push(Reverse((at, self.seq, ev)));
    }

    /// When the next event of kind `ev` is due.
    pub fn time_of(&self, ev: Event) -> Option<u64> {
        self.queue.iter().filter(|Reverse((_, _, e))| *e == ev).map(|Reverse((t, _, _))| *t).min()
    }

    pub fn next_time(&self) -> Option<u64> {
        self.queue.peek().map(|Reverse((t, _, _))| *t)
    }

    pub fn pop_due(&mut self, now: u64) -> Option<(u64, Event)> {
        match self.queue.peek() {
            Some(Reverse((t, _, _))) if *t <= now => self.queue.pop().map(|Reverse((t, _, e))| (t, e)),
            _ => None,
        }
    }
}

impl snap::Snap for Scheduler {
    fn save(&self, w: &mut snap::Writer) {
        // Only one kind of event so far: (time, order) is all there is.
        let mut v: Vec<(u64, u64)> = self.queue.iter().map(|Reverse((t, s, Event::EndOfLine))| (*t, *s)).collect();
        v.sort_unstable();
        w.put(&v);
        w.put(&self.seq);
    }
    fn load(&mut self, r: &mut snap::Reader) -> snap::Result<()> {
        let mut v: Vec<(u64, u64)> = Vec::new();
        r.get(&mut v)?;
        r.get(&mut self.seq)?;
        self.queue = v.into_iter().map(|(t, s)| Reverse((t, s, Event::EndOfLine))).collect();
        Ok(())
    }
}
