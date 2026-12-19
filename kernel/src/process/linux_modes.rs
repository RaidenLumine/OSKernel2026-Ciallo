//! kernel/src/process/linux_modes.rs
//!
//! The permission bits and owners Linux programs give their files.
//!
//! ## Why the translation layer keeps them
//!
//! The filesystems here answer a node's kind and size; none of them lets a
//! caller change a mode or an owner, and a program that ran `chmod 0444` then
//! `stat` read `0755` back.  LTP's `chmod`, `chown`, `fchmod` and `creat` tests
//! check exactly that round trip, and so does `install -m`.  So this layer
//! keeps what programs set, by the inode number its `stat` already answers,
//! which is the path's: a file nobody set reads as before, `0755` and root's.
//!
//! The table follows the names: an unlink forgets the entry, so a new file at
//! the old path does not inherit a mode it was never given, and a rename
//! carries the entry to the new name.
//!
//! ## What a mode is used for
//!
//! Every program here runs as root, and root's access rule is short: reading
//! and writing are always allowed, and executing needs an execute bit on a
//! file that is not a directory.  That rule is [`root_may`]; a caller that is
//! not root is a credential model this kernel does not have.

use alloc::collections::BTreeMap;

/// One file's permission bits (`0o7777`: the set-id and sticky bits too) and
/// its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Attributes {
    pub(super) bits: u32,
    pub(super) uid: u32,
    pub(super) gid: u32,
}

/// What a file nobody set reads as: what this layer answered before it kept
/// anything, with the execute bits a shell's `test -x` asks for.
const DEFAULT: Attributes = Attributes {
    bits: 0o755,
    uid: 0,
    gid: 0,
};

/// The umask a process starts with when no ancestor set one.
const DEFAULT_UMASK: u32 = 0o022;

/// `S_ISUID` and `S_ISGID`, which a change of owner clears.
const SET_ID_BITS: u32 = 0o6000;

/// `S_IXGRP`: without it, `S_ISGID` on a file is mandatory locking, which a
/// change of owner leaves alone.
const GROUP_EXECUTE: u32 = 0o010;

/// The attributes programs set, by inode number.
static TABLE: spin::Mutex<BTreeMap<u64, Attributes>> = spin::Mutex::new(BTreeMap::new());

/// The umask of each process that set one or inherited one, by pid.
static UMASKS: spin::Mutex<BTreeMap<u32, u32>> = spin::Mutex::new(BTreeMap::new());

/// What `inode` reads as.
pub(super) fn attributes(inode: u64) -> Attributes {
    TABLE.lock().get(&inode).copied().unwrap_or(DEFAULT)
}

/// `chmod`: the permission bits become `mode`'s.
pub(super) fn change_mode(inode: u64, mode: u32) {
    TABLE.lock().entry(inode).or_insert(DEFAULT).bits = mode & 0o7777;
}

/// `chown`: `u32::MAX`, Linux's `-1`, leaves that id as it is.
///
/// A change of either id on a file that is not a directory clears the set-id
/// bits, root's change included, as Linux has since 2.2.13: a program that
/// handed a set-user-id file to someone else would otherwise have handed them
/// the old owner's privilege.
pub(super) fn change_owner(inode: u64, uid: u32, gid: u32, directory: bool) {
    let mut table = TABLE.lock();
    let entry = table.entry(inode).or_insert(DEFAULT);
    if uid != u32::MAX {
        entry.uid = uid;
    }
    if gid != u32::MAX {
        entry.gid = gid;
    }
    if !directory && (uid != u32::MAX || gid != u32::MAX) {
        let cleared = if entry.bits & GROUP_EXECUTE != 0 {
            SET_ID_BITS
        } else {
            SET_ID_BITS & !0o2000
        };
        entry.bits &= !cleared;
    }
}

/// A file or directory `pid` just created with `mode`: its bits are the
/// requested ones less the creator's umask, and its owner is the creator,
/// which is root.
pub(super) fn created(inode: u64, mode: u32, pid: u32) {
    let bits = (mode & 0o7777) & !umask_of(pid);
    TABLE.lock().insert(
        inode,
        Attributes {
            bits,
            uid: 0,
            gid: 0,
        },
    );
}

/// The name `inode` stood for is gone.
pub(super) fn forget(inode: u64) {
    TABLE.lock().remove(&inode);
}

/// A rename: what `from` was set to is now `to`'s, and whatever `to` had is
/// replaced, as the file it named was.
pub(super) fn moved(from: u64, to: u64) {
    let mut table = TABLE.lock();
    match table.remove(&from) {
        Some(attributes) => {
            table.insert(to, attributes);
        }
        None => {
            table.remove(&to);
        }
    }
}

/// `pid`'s umask.
pub(super) fn umask_of(pid: u32) -> u32 {
    UMASKS.lock().get(&pid).copied().unwrap_or(DEFAULT_UMASK)
}

/// `umask(mask)`: set `pid`'s, answering the one it replaces.
pub(super) fn set_umask(pid: u32, mask: u32) -> u32 {
    let mut umasks = UMASKS.lock();
    let old = umasks.get(&pid).copied().unwrap_or(DEFAULT_UMASK);
    umasks.insert(pid, mask & 0o777);
    old
}

/// A fork: the child starts with its parent's umask.  Only a umask that
/// differs from the default is recorded, so the table holds the processes
/// that changed theirs and their descendants, not every process ever run.
pub(super) fn inherit(parent: u32, child: u32) {
    let mut umasks = UMASKS.lock();
    match umasks.get(&parent).copied() {
        Some(mask) if mask != DEFAULT_UMASK => {
            umasks.insert(child, mask);
        }
        _ => {
            umasks.remove(&child);
        }
    }
}

/// Whether root may access a file with `attributes` as `want` asks: `R_OK`
/// (4) and `W_OK` (2) always, `X_OK` (1) on a directory always and on any
/// other file only when some execute bit is set.
pub(super) fn root_may(attributes: Attributes, directory: bool, want: u32) -> bool {
    want & 1 == 0 || directory || attributes.bits & 0o111 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_nobody_set_reads_as_root_and_0755() {
        assert_eq!(attributes(0x5100_0001), DEFAULT);
    }

    #[test]
    fn chmod_keeps_the_set_id_and_sticky_bits_and_nothing_above() {
        change_mode(0x5100_0002, 0o104_755 | 0o7000);
        assert_eq!(attributes(0x5100_0002).bits, 0o7755);
    }

    #[test]
    fn chown_minus_one_keeps_an_id_and_a_change_clears_set_id() {
        let inode = 0x5100_0003;
        change_mode(inode, 0o6755);
        change_owner(inode, 1000, u32::MAX, false);
        let now = attributes(inode);
        assert_eq!((now.uid, now.gid, now.bits), (1000, 0, 0o755));
        // A directory keeps its set-group-id bit.
        change_mode(inode, 0o2755);
        change_owner(inode, u32::MAX, 7, true);
        assert_eq!(attributes(inode).bits, 0o2755);
        // Without group execute, set-group-id is locking and stays.
        change_mode(inode, 0o2644);
        change_owner(inode, 5, u32::MAX, false);
        assert_eq!(attributes(inode).bits, 0o2644);
    }

    #[test]
    fn a_created_file_loses_its_creators_umask_and_children_inherit_it() {
        let (parent, child) = (0x5100, 0x5101);
        assert_eq!(set_umask(parent, 0o077), DEFAULT_UMASK);
        inherit(parent, child);
        assert_eq!(umask_of(child), 0o077);
        created(0x5100_0004, 0o666, child);
        assert_eq!(attributes(0x5100_0004).bits, 0o600);
    }

    #[test]
    fn a_rename_carries_the_entry_and_an_unlink_forgets_it() {
        change_mode(0x5100_0005, 0o600);
        change_mode(0x5100_0006, 0o644);
        moved(0x5100_0005, 0x5100_0006);
        assert_eq!(attributes(0x5100_0006).bits, 0o600);
        assert_eq!(attributes(0x5100_0005), DEFAULT);
        forget(0x5100_0006);
        assert_eq!(attributes(0x5100_0006), DEFAULT);
    }

    #[test]
    fn root_needs_an_execute_bit_only_to_execute_a_file() {
        let read_only = Attributes {
            bits: 0o444,
            ..DEFAULT
        };
        assert!(root_may(read_only, false, 4 | 2));
        assert!(!root_may(read_only, false, 1));
        assert!(root_may(read_only, true, 1));
        let group_exec = Attributes {
            bits: 0o010,
            ..DEFAULT
        };
        assert!(root_may(group_exec, false, 1));
    }
}
