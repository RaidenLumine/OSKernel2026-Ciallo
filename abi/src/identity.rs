//! abi/src/identity.rs
//!
//! The wire values the identity calls carry: who a process is, and what a
//! user database entry looks like when it is handed across the boundary.
//!
//! ## What an identity is here
//!
//! A process runs as a **user id and a group id**, and those are the two
//! numbers `GetUid` and `GetGid` answer.  They are inherited: a fork's child
//! runs as whatever its parent ran as, because the ABI carries no call that
//! changes them.  That is a statement about this build rather than a design
//! preference; see `docs/status.md` for what login would need and does not
//! have.
//!
//! ## Why the record is a record and not a string
//!
//! `MqOpen` and `ShmGet` pass a name as bytes because the kernel reads it and
//! compares it.  A user entry is the opposite: the kernel **answers** it, and
//! a program parses it.  A fixed header with the name's and home's lengths
//! and offsets is what lets a caller walk a record it did not write, which is
//! the shape every other answered record in this ABI keeps.
//!
//! ## What is not here
//!
//! There is no `SetUid`, no `Login`, and no `Su`.  The ABI has none, so
//! nothing changes a running process's identity, and a password is stored to
//! be checked by a program that has a reason to ask rather than by the kernel
//! at a call.  A build that grew a login would add the call here and the
//! check beside it.

/// The most bytes one user name may hold.
///
/// Thirty-one, not thirty-two: a name is compared and printed, and the bound
/// is the one a caller sizes a buffer against.  A name past it is refused
/// rather than truncated, because a truncated name is a different account.
pub const USER_NAME_MAX: usize = 31;

/// The most bytes one home path may hold.
pub const USER_HOME_MAX: usize = 255;

/// The most bytes one password may hold.
///
/// The password itself never crosses the boundary back: the kernel hashes it
/// and stores the hash and a salt, and no call answers either.
pub const USER_PASSWORD_MAX: usize = 127;

/// How many bytes the record `ListUsers` answers with, before the name and
/// home bytes that follow it.
///
/// Four words: the uid, the gid, the name's length, and the home's length.
/// The name's bytes follow the header, then the home's, each packed with no
/// padding, so a caller walks `header + name + home`.
pub const USER_RECORD_HEADER: usize = 32;

/// Where the uid sits in a user record.
pub const USER_RECORD_UID_OFFSET: usize = 0;

/// Where the gid sits in a user record.
pub const USER_RECORD_GID_OFFSET: usize = 8;

/// Where the name's length sits in a user record.
pub const USER_RECORD_NAME_LENGTH_OFFSET: usize = 16;

/// Where the home path's length sits in a user record.
pub const USER_RECORD_HOME_LENGTH_OFFSET: usize = 24;

/// How many bytes one user record occupies at most, header and both strings.
pub const USER_RECORD_MAX: usize = USER_RECORD_HEADER + USER_NAME_MAX + USER_HOME_MAX;

#[cfg(test)]
mod tests {
    use super::*;

    /// The bounds are the ones a caller sizes a buffer against, and they are
    /// pinned for the reason every constant in `abi` is.
    #[test]
    fn the_bounds_are_pinned() {
        assert_eq!(USER_NAME_MAX, 31);
        assert_eq!(USER_HOME_MAX, 255);
        assert_eq!(USER_PASSWORD_MAX, 127);
        assert_eq!(USER_RECORD_HEADER, 32);
        assert_eq!(USER_RECORD_MAX, 32 + 31 + 255);
    }

    /// The record's offsets are the header's four words, in order, so a
    /// caller walking a record reads what the kernel wrote where it said.
    #[test]
    fn the_record_offsets_are_the_header_in_order() {
        assert_eq!(USER_RECORD_UID_OFFSET, 0);
        assert_eq!(USER_RECORD_GID_OFFSET, 8);
        assert_eq!(USER_RECORD_NAME_LENGTH_OFFSET, 16);
        assert_eq!(USER_RECORD_HOME_LENGTH_OFFSET, 24);
        // A const block, because the two are constants and the assertion is
        // about the layout rather than about a value a run produces.
        const { assert!(USER_RECORD_HOME_LENGTH_OFFSET + 8 <= USER_RECORD_HEADER) };
    }
}
