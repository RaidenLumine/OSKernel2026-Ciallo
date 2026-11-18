//! abi/src/epoll.rs
//!
//! The wire values an `epoll` call carries: which events an interest asks
//! about, which operation `epoll_ctl` names, and the shape of the record a
//! wait answers with.
//!
//! ## Why the values are the common ones
//!
//! The event bits and the operation numbers are the ones a program compiled
//! against the common epoll ABI already sends, so a program written for that
//! ABI means the same thing here without being rebuilt.  They are pinned by
//! a test for the reason every constant in `abi` is pinned: two builds of
//! the same program with different numbers is a silent wrong answer.
//!
//! ## What is not here
//!
//! `EPOLLET` is defined and refused.  Edge-triggered delivery is a state per
//! registration, what fired and what was reported and who resets it, and
//! nothing has asked for it yet; a call that sets the bit is refused by the
//! same rule the futex's absent operations follow, rather than accepted and
//! served level-triggered, which would be a program's request silently
//! meaning something else.
//!
//! `EPOLLRDHUP`, `EPOLLWAKEUP` and the rest of the common set are absent
//! for the same reason: each is a meaning this build has not taken up, and
//! an unknown bit in an events word is refused rather than ignored.

/// There is data to read, or the peer's end is the readable fact.
pub const EPOLL_IN: u32 = 0x001;

/// Writing will not block.
pub const EPOLL_OUT: u32 = 0x004;

/// The descriptor answered the readiness question with an error it cannot
/// take back.
pub const EPOLL_ERR: u32 = 0x008;

/// The peer closed, and a read will answer end-of-file.
pub const EPOLL_HUP: u32 = 0x010;

/// Edge-triggered delivery: defined, and refused at `epoll_ctl`.
pub const EPOLLET: u32 = 0x8000_0000;

/// The bits an interest may ask for.
///
/// The error and hang-up bits are the kernel's to report and a caller's to
/// receive, not to request: a caller that asked for `EPOLL_ERR` would be
/// asking to be told about a state the readiness question already reports
/// every time, and the answer would be the same whether it asked or not.
pub const EPOLL_KNOWN_EVENTS: u32 = EPOLL_IN | EPOLL_OUT;

/// Add a descriptor to an instance's interest list.
pub const EPOLL_CTL_ADD: usize = 1;

/// Take a descriptor out of an instance's interest list.
pub const EPOLL_CTL_DEL: usize = 2;

/// Change what an instance asks about one descriptor.
pub const EPOLL_CTL_MOD: usize = 3;

/// How many bytes the record an interest is set with occupies.
///
/// Two words: the events at the front, the caller's own data word behind
/// them.  A record a program built for the common ABI already has this
/// shape.
pub const EPOLL_EVENT_BYTES: usize = 16;

/// Where the events word sits in the record.
pub const EPOLL_EVENT_EVENTS_OFFSET: usize = 0;

/// Where the caller's data word sits in the record.
pub const EPOLL_EVENT_DATA_OFFSET: usize = 8;

/// The most descriptors one `epoll_wait` answers.
///
/// A bound, not a queue: one call's answer is one scan's worth, and a scan
/// that could answer unboundedly would need an unbounded place to put the
/// answer.  Thirty-two is far past anything the boot's programs hold
/// interest in; a caller that names more is refused rather than clamped,
/// because a silently smaller answer is a caller told the wrong thing.
pub const EPOLL_MAX_EVENTS: usize = 32;

/// Whether `operation` is one this ABI serves.
///
/// A range test over the three named operations, for the reason the futex's
/// is: the values are indices, not flags, and a bit test would admit a word
/// that names nothing.
pub const fn epoll_operation_known(operation: usize) -> bool {
    operation == EPOLL_CTL_ADD || operation == EPOLL_CTL_DEL || operation == EPOLL_CTL_MOD
}

/// Whether an events word asks only for meanings this build serves.
///
/// The error and hang-up bits are reportable and not askable, and
/// `EPOLLET` is refused outright, so the test is against the known set and
/// not against the whole word: a caller that set a bit outside it is one
/// whose request would be silently ignored, and this ABI refuses that.
pub const fn epoll_events_known(events: u32) -> bool {
    events & !EPOLL_KNOWN_EVENTS == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The event bits are the common ones, pinned.
    #[test]
    fn the_event_bits_are_pinned() {
        assert_eq!(EPOLL_IN, 0x001);
        assert_eq!(EPOLL_OUT, 0x004);
        assert_eq!(EPOLL_ERR, 0x008);
        assert_eq!(EPOLL_HUP, 0x010);
        assert_eq!(EPOLLET, 0x8000_0000);
    }

    /// The operations are the common ones, pinned, and a range test.
    #[test]
    fn the_operations_are_pinned_and_ranged() {
        assert_eq!(EPOLL_CTL_ADD, 1);
        assert_eq!(EPOLL_CTL_DEL, 2);
        assert_eq!(EPOLL_CTL_MOD, 3);
        assert!(epoll_operation_known(EPOLL_CTL_ADD));
        assert!(epoll_operation_known(EPOLL_CTL_DEL));
        assert!(epoll_operation_known(EPOLL_CTL_MOD));
        assert!(!epoll_operation_known(0), "zero names no operation");
        assert!(!epoll_operation_known(4), "past the three");
    }

    /// An events word may ask for what is served and nothing else: the
    /// reportable bits are not askable, and `EPOLLET` is refused.
    #[test]
    fn the_known_events_are_the_requestable_ones() {
        assert!(epoll_events_known(EPOLL_IN));
        assert!(epoll_events_known(EPOLL_IN | EPOLL_OUT));
        assert!(!epoll_events_known(EPOLL_ERR), "reported, not requested");
        assert!(!epoll_events_known(EPOLL_HUP), "reported, not requested");
        assert!(!epoll_events_known(EPOLLET), "defined, and refused");
        assert!(!epoll_events_known(0x0020), "a bit nothing defines");
    }

    /// The record's shape is two words, and the offsets name where.
    #[test]
    fn the_record_is_two_words() {
        assert_eq!(EPOLL_EVENT_BYTES, 16);
        assert_eq!(EPOLL_EVENT_EVENTS_OFFSET, 0);
        assert_eq!(EPOLL_EVENT_DATA_OFFSET, 8);
    }
}
