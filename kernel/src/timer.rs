//! kernel/src/timer.rs
//!
//! A one-shot timer a program waits on.
//!
//! ## What it is for
//!
//! `Sleep` parks the caller and the caller is the only one who can observe the
//! wake.  A timer is the counter's answer to the same question for a task that
//! is not the one who armed it: a deadline is set once, and whichever task
//! reads the descriptor parks until the deadline has passed.
//!
//! ## Why the wake is the clock and not a watcher
//!
//! Nothing watches this object.  The reader parks as `Waiting { key, deadline
//! }` with the timer's expiry in the deadline, and `wake_expired`, the pass
//! that already walks every sleeper once per tick, releases it exactly as it
//! releases a `Sleep`.  A second mechanism, a wheel or a watcher task, would
//! be the same comparison written twice, and the first version of nothing
//! would still be the second one's defect to miss.
//!
//! The key is not idle for that: re-arming changes the deadline under a
//! reader that may be parked on the old one, so the re-arm wakes the key and
//! the reader looks again, re-parking with the new deadline or answering.
//! That is [`crate::scheduler::block_on_object`]'s contract, and it is why
//! the timer carries a key at all.
//!
//! ## What is not here
//!
//! One shot, no interval: a timer that re-arms itself is a policy about who
//! re-arms it, and no caller has asked for one.  There are no overruns for the
//! same reason: a one-shot timer expires once, so the count a read answers is
//! always one, and a field that can only hold one value is not a field.

use core::sync::atomic::AtomicU64;
use core::sync::atomic::Ordering;

use crate::scheduler::task::WaitKey;

/// A one-shot timer.
pub struct Timer {
    /// The clock value at which the timer fires, or zero when disarmed.
    ///
    /// The unit is the counter the scheduler compares deadlines against, the
    /// same one `Sleep` is converted into, so a reader's park needs no
    /// conversion of its own.
    deadline: AtomicU64,
    /// What a wait on this timer is filed under.
    ///
    /// In the object for the reason the event's is: `fork` clones the
    /// descriptor, so two processes hold one timer, and a key issued per
    /// process would give them two.
    key: WaitKey,
}

impl Timer {
    /// A timer that is not armed.
    pub fn new() -> Timer {
        Timer {
            deadline: AtomicU64::new(0),
            key: WaitKey::issue(),
        }
    }

    /// What a wait on this timer is filed under.
    pub fn key(&self) -> WaitKey {
        self.key
    }

    /// The deadline as it stands, or zero when the timer is disarmed.
    pub fn deadline(&self) -> u64 {
        self.deadline.load(Ordering::Acquire)
    }

    /// Arm the timer to fire at `deadline`, replacing whatever it held.
    ///
    /// A store rather than a compare-and-swap: the deadline is the caller's
    /// decision, and a reader parked on the old one is woken by the re-arm's
    /// key wake rather than by racing the store.
    pub fn arm(&self, deadline: u64) {
        self.deadline.store(deadline, Ordering::Release);
    }

    /// Disarm the timer, leaving nothing to fire.
    pub fn disarm(&self) {
        self.deadline.store(0, Ordering::Release);
    }

    /// Take one expiry, if the clock has passed the deadline.
    ///
    /// Answers `None` while the timer is disarmed or the clock is short of
    /// the deadline, which is the state a reader waits out.  At the deadline
    /// it answers one expiry and disarms, under the same lock-free rule the
    /// event counter keeps: two readers race, one takes, the other waits
    /// again, and neither can take an expiry that was already taken.
    pub fn take_expired(&self, now: u64) -> Option<u64> {
        let deadline = self.deadline.load(Ordering::Acquire);
        if deadline == 0 || now < deadline {
            return None;
        }
        match self
            .deadline
            .compare_exchange(deadline, 0, Ordering::AcqRel, Ordering::Acquire)
        {
            // One shot, so one expiry: a count of one is the whole of what
            // this object can answer, and a disarmed timer is what a taken
            // expiry leaves behind.
            Ok(_) => Some(1),
            Err(_) => None,
        }
    }
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new timer is disarmed: it answers no expiry to any clock.
    #[test]
    fn a_new_timer_is_disarmed() {
        let timer = Timer::new();
        assert_eq!(timer.deadline(), 0);
        assert_eq!(timer.take_expired(u64::MAX), None, "disarmed fires never");
    }

    /// Before the deadline there is nothing to take; at it there is exactly
    /// one expiry, and the timer is disarmed behind it.
    #[test]
    fn an_armed_timer_fires_once_at_its_deadline() {
        let timer = Timer::new();
        timer.arm(500);
        assert_eq!(timer.deadline(), 500);
        assert_eq!(timer.take_expired(499), None, "the clock is short");
        assert_eq!(timer.take_expired(500), Some(1), "one shot, one expiry");
        assert_eq!(timer.deadline(), 0, "the taken expiry disarmed it");
        assert_eq!(timer.take_expired(501), None, "and there is no second");
    }

    /// Two readers race at the deadline: one takes the expiry, the other
    /// finds the timer spent and waits again.
    #[test]
    fn two_readers_take_one_expiry_between_them() {
        let timer = Timer::new();
        timer.arm(500);
        assert_eq!(timer.take_expired(500), Some(1), "the first reader took it");
        assert_eq!(timer.take_expired(500), None, "the second found it taken");
    }

    /// Two timers have two keys, and one timer answers the same key twice.
    #[test]
    fn a_timer_key_is_its_own_and_is_never_reissued() {
        let first = Timer::new();
        let second = Timer::new();
        assert_ne!(first.key(), second.key());
        assert_eq!(first.key(), first.key());
        assert_ne!(first.key().value(), 0, "zero is not a key");
    }
}
