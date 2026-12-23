//! Background network reads of the TUI (ADR-0019). Workers own the I/O and hand back a value that the main loop applies.
//! In each `Slot` only the newest request counts; a few may run at once, so a stalled one does not hold up the next, and
//! past that only the latest waits.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

const WORKERS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Slot {
    Connect,
    List,
    Detail,
    Picker,
    Download,
}

type Work<A> = Box<dyn FnOnce() -> A + Send>;

struct State<A> {
    generation: u64,
    running: usize,
    queued: Option<Work<A>>,
    waiting: bool,
}

pub struct Jobs<A> {
    tx: Sender<(Slot, u64, Option<A>)>,
    rx: Receiver<(Slot, u64, Option<A>)>,
    slots: HashMap<Slot, State<A>>,
}

impl<A: Send + 'static> Default for Jobs<A> {
    fn default() -> Self {
        let (tx, rx) = channel();
        Jobs {
            tx,
            rx,
            slots: HashMap::new(),
        }
    }
}

fn start<A: Send + 'static>(
    tx: Sender<(Slot, u64, Option<A>)>,
    slot: Slot,
    generation: u64,
    work: Work<A>,
) {
    std::thread::spawn(move || {
        // a worker that panics still frees its place; its answer is just missing
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok();
        let _ = tx.send((slot, generation, r));
    });
}

impl<A: Send + 'static> Jobs<A> {
    fn slot(&mut self, slot: Slot) -> &mut State<A> {
        self.slots.entry(slot).or_insert_with(|| State {
            generation: 0,
            running: 0,
            queued: None,
            waiting: false,
        })
    }

    pub fn spawn(&mut self, slot: Slot, work: impl FnOnce() -> A + Send + 'static) {
        let tx = self.tx.clone();
        let s = self.slot(slot);
        s.generation += 1;
        s.waiting = true;
        if s.running < WORKERS {
            s.running += 1;
            start(tx, slot, s.generation, Box::new(work));
        } else {
            s.queued = Some(Box::new(work));
        }
    }

    /// Whatever the slot is still doing is no longer wanted.
    pub fn cancel(&mut self, slot: Slot) {
        let s = self.slot(slot);
        s.generation += 1;
        s.queued = None;
        s.waiting = false;
    }

    /// The newest request of the slot has not answered yet.
    pub fn active(&self, slot: Slot) -> bool {
        self.slots.get(&slot).is_some_and(|s| s.waiting)
    }

    /// Answers that are still wanted, in the order they arrived.
    pub fn poll(&mut self) -> Vec<A> {
        let mut out = vec![];
        while let Ok((slot, generation, r)) = self.rx.try_recv() {
            let tx = self.tx.clone();
            let s = self.slot(slot);
            s.running -= 1;
            if let Some(work) = s.queued.take() {
                s.running += 1;
                start(tx, slot, s.generation, work);
            }
            if generation == s.generation {
                s.waiting = false;
                out.extend(r);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Sender, channel};
    use std::time::{Duration, Instant};

    /// A job that answers `v` once the returned gate is opened.
    fn gated(jobs: &mut Jobs<u32>, slot: Slot, v: u32) -> Sender<()> {
        let (open, gate) = channel();
        jobs.spawn(slot, move || {
            let _ = gate.recv();
            v
        });
        open
    }

    fn wait(jobs: &mut Jobs<u32>, running: usize) -> Vec<u32> {
        let (mut got, t) = (vec![], Instant::now());
        while jobs.slots.values().map(|s| s.running).sum::<usize>() > running {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "workers did not finish"
            );
            got.extend(jobs.poll());
            std::thread::sleep(Duration::from_millis(1));
        }
        got
    }

    #[test]
    fn an_answer_that_arrives_late_is_discarded() {
        let mut j = Jobs::default();
        let a = gated(&mut j, Slot::Detail, 1);
        let b = gated(&mut j, Slot::Detail, 2);
        let l = gated(&mut j, Slot::List, 3);
        b.send(()).unwrap();
        assert_eq!(wait(&mut j, 2), [2]);
        assert!(!j.active(Slot::Detail) && j.active(Slot::List));
        a.send(()).unwrap(); // the older request answers after the newer one
        l.send(()).unwrap();
        assert_eq!(wait(&mut j, 0), [3]);
    }

    #[test]
    fn workers_are_bounded_and_only_the_latest_request_waits() {
        let mut j = Jobs::default();
        let gates: Vec<_> = (0..8).map(|v| gated(&mut j, Slot::Detail, v)).collect();
        assert_eq!(j.slots[&Slot::Detail].running, WORKERS);
        for g in &gates {
            let _ = g.send(()); // the gates of the dropped requests are already closed
        }
        assert_eq!(wait(&mut j, 0), [7]);
    }

    #[test]
    fn a_cancelled_slot_and_a_panicking_worker_answer_nothing() {
        let mut j: Jobs<u32> = Jobs::default();
        let a = gated(&mut j, Slot::Picker, 1);
        j.cancel(Slot::Picker);
        a.send(()).unwrap();
        j.spawn(Slot::List, || panic!("worker"));
        assert_eq!(wait(&mut j, 0), Vec::<u32>::new());
    }
}
