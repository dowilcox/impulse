//! Which read of the repository a review takes its diffs from. Reads run in
//! the background and can take seconds, while the repository keeps changing
//! and the scope and options with it, so each has a number: only the latest
//! one's result is shown, whatever order they finish in, and one that's no
//! longer the latest stops early. One quiet read (after a change on disk)
//! runs at a time; a change it may have missed asks for one more after it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// A read under way. Its worker holds it, to stop once it's superseded.
#[derive(Clone)]
pub(super) struct Ticket {
    number: u64,
    latest: Arc<AtomicU64>,
}

impl Ticket {
    /// A later read started, or the review closed: nobody wants this one.
    pub(super) fn superseded(&self) -> bool {
        self.latest.load(Ordering::Relaxed) != self.number
    }
}

#[derive(Default)]
pub(super) struct Reads {
    latest: Arc<AtomicU64>,
    running: bool,
    /// The repository changed while a read was running.
    again: bool,
}

impl Reads {
    fn next(&mut self) -> Ticket {
        self.running = true;
        self.again = false;
        let number = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        Ticket {
            number,
            latest: self.latest.clone(),
        }
    }

    /// A read that replaces any other: the scope or an option changed, or
    /// the user asked.
    pub(super) fn start(&mut self) -> Ticket {
        self.next()
    }

    /// A read after a change on disk, or none while another is running:
    /// `finish` then asks for one more.
    pub(super) fn start_quiet(&mut self) -> Option<Ticket> {
        if self.running {
            self.again = true;
            return None;
        }
        Some(self.next())
    }

    /// A quiet read that waited its turn starts now: it sees the changes
    /// made while it waited.
    pub(super) fn begin(&mut self, ticket: &Ticket) {
        if !ticket.superseded() {
            self.again = false;
        }
    }

    /// `ticket`'s read is over. `None` when it was superseded: its result is
    /// dropped. Else whether the repository changed meanwhile, so it has to
    /// be read once more.
    pub(super) fn finish(&mut self, ticket: &Ticket) -> Option<bool> {
        if ticket.superseded() {
            return None;
        }
        self.running = false;
        Some(std::mem::take(&mut self.again))
    }
}

impl Drop for Reads {
    fn drop(&mut self) {
        self.latest.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_quiet_read_runs_at_a_time_and_one_more_follows() {
        let mut reads = Reads::default();
        let first = reads.start_quiet().expect("nothing is running");
        // Three changes while it runs ask for one more read, not three.
        for _ in 0..3 {
            assert!(reads.start_quiet().is_none());
        }
        assert!(!first.superseded(), "a change doesn't cut it short");
        assert_eq!(reads.finish(&first), Some(true));
        let second = reads.start_quiet().expect("the first one is over");
        assert_eq!(reads.finish(&second), Some(false));
    }

    #[test]
    fn an_older_read_finishing_last_is_dropped() {
        let mut reads = Reads::default();
        let old = reads.start_quiet().unwrap();
        let new = reads.start();
        assert!(old.superseded());
        assert!(!new.superseded());
        assert_eq!(reads.finish(&new), Some(false));
        assert_eq!(reads.finish(&old), None);

        // Nor does one finishing first end the wait for the one after it.
        let old = reads.start();
        let new = reads.start();
        assert_eq!(reads.finish(&old), None);
        assert!(reads.start_quiet().is_none(), "the new one still runs");
        assert_eq!(reads.finish(&new), Some(true));
    }

    #[test]
    fn a_read_that_waited_covers_the_changes_meanwhile() {
        let mut reads = Reads::default();
        let ticket = reads.start_quiet().unwrap();
        assert!(reads.start_quiet().is_none());
        reads.begin(&ticket);
        assert_eq!(reads.finish(&ticket), Some(false));
    }

    #[test]
    fn a_new_read_covers_the_changes_before_it() {
        let mut reads = Reads::default();
        let _quiet = reads.start_quiet().unwrap();
        assert!(reads.start_quiet().is_none());
        let full = reads.start();
        assert_eq!(reads.finish(&full), Some(false));
    }

    #[test]
    fn closing_the_review_stops_its_read() {
        let mut reads = Reads::default();
        let ticket = reads.start();
        drop(reads);
        assert!(ticket.superseded());
    }
}
