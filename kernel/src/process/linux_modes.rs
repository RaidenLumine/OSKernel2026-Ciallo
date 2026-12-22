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
//! Every program here starts as root, and root's access rule is short: reading
//! and writing are always allowed, and executing needs an execute bit on a
//! file that is not a directory.  That rule is [`root_may`].  The Linux
//! compatibility layer can now move a task's real, effective and saved ids,
//! so `faccessat` asks [`may`] instead of assuming root.  The native ABI's
//! identity stays inherited and unchanged: these credentials belong to the
//! Linux translation layer, keyed by the pid whose Linux calls use them.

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

/// The three ids a Linux task carries for each of user and group.
///
/// `seteuid` is the case that needs the saved slot: a test that drops to
/// `nobody`, checks what that identity may read, then calls `seteuid(0)` has
/// to get its privilege back, and a task that forgot the saved root would
/// stay `nobody` for the rest of its run.  These ids are per pid, not on the
/// task's native identity, because this is the Linux translation layer's
/// credential model rather than the native ABI's inherited identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Credentials {
    pub(super) real_uid: u32,
    pub(super) effective_uid: u32,
    pub(super) saved_uid: u32,
    pub(super) real_gid: u32,
    pub(super) effective_gid: u32,
    pub(super) saved_gid: u32,
}

/// What every process starts with: Linux's root, all three slots.
const DEFAULT_CREDENTIALS: Credentials = Credentials {
    real_uid: 0,
    effective_uid: 0,
    saved_uid: 0,
    real_gid: 0,
    effective_gid: 0,
    saved_gid: 0,
};

/// The credentials a pid currently has, only for pids that changed them.
static CREDENTIALS: spin::Mutex<BTreeMap<u32, Credentials>> = spin::Mutex::new(BTreeMap::new());

/// Read `pid`'s Linux credentials, answering root for a pid that never set
/// any: that is the state every process starts in.
pub(super) fn credentials(pid: u32) -> Credentials {
    CREDENTIALS
        .lock()
        .get(&pid)
        .copied()
        .unwrap_or(DEFAULT_CREDENTIALS)
}

/// Store `pid`'s credentials, dropping the default entry so the table holds
/// only the processes whose identity differs from the one they booted with.
fn store_credentials(pid: u32, credentials: Credentials) {
    let mut table = CREDENTIALS.lock();
    if credentials == DEFAULT_CREDENTIALS {
        table.remove(&pid);
    } else {
        table.insert(pid, credentials);
    }
}

/// Whether an effective user id is the privileged one.
fn is_root(uid: u32) -> bool {
    uid == 0
}

/// Whether an unprivileged id is one the task already held, and may take as
/// its effective id without gaining a privilege it did not start with.
fn among(uid: u32, real: u32, effective: u32, saved: u32) -> bool {
    uid == real || uid == effective || uid == saved
}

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
/// requested ones less the creator's umask, and its owner is the creator's
/// Linux effective identity.
pub(super) fn created(inode: u64, mode: u32, pid: u32) {
    let bits = (mode & 0o7777) & !umask_of(pid);
    let ids = credentials(pid);
    TABLE.lock().insert(
        inode,
        Attributes {
            bits,
            uid: ids.effective_uid,
            gid: ids.effective_gid,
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

/// `setuid(uid)`: a privileged task moves all three user ids; an
/// unprivileged task may only move its effective id to one it already held.
pub(super) fn set_uid(pid: u32, uid: u32) -> bool {
    let mut ids = credentials(pid);
    if uid == u32::MAX {
        return true;
    }
    if is_root(ids.effective_uid) {
        ids.real_uid = uid;
        ids.effective_uid = uid;
        ids.saved_uid = uid;
    } else if among(uid, ids.real_uid, ids.effective_uid, ids.saved_uid) {
        ids.effective_uid = uid;
    } else {
        return false;
    }
    store_credentials(pid, ids);
    true
}

/// `setresuid(r, e, s)`: set all three user ids, with an unprivileged task
/// limited to ids it already held.
pub(super) fn set_res_uid(pid: u32, real: u32, effective: u32, saved: u32) -> bool {
    let before = credentials(pid);
    // `setresuid(-1, e, -1)` is how libc asks for `seteuid(e)`: `u32::MAX`
    // names "leave this slot alone", not an id anybody could hold.
    let real = if real == u32::MAX {
        before.real_uid
    } else {
        real
    };
    let effective = if effective == u32::MAX {
        before.effective_uid
    } else {
        effective
    };
    let saved = if saved == u32::MAX {
        before.saved_uid
    } else {
        saved
    };
    if !is_root(before.effective_uid) {
        for id in [real, effective, saved] {
            if !among(id, before.real_uid, before.effective_uid, before.saved_uid) {
                return false;
            }
        }
    }
    store_credentials(
        pid,
        Credentials {
            real_uid: real,
            effective_uid: effective,
            saved_uid: saved,
            ..before
        },
    );
    true
}

/// `setgid(gid)`: the group-side counterpart of [`set_uid`].
pub(super) fn set_gid(pid: u32, gid: u32) -> bool {
    let mut ids = credentials(pid);
    if gid == u32::MAX {
        return true;
    }
    if is_root(ids.effective_gid) {
        ids.real_gid = gid;
        ids.effective_gid = gid;
        ids.saved_gid = gid;
    } else if among(gid, ids.real_gid, ids.effective_gid, ids.saved_gid) {
        ids.effective_gid = gid;
    } else {
        return false;
    }
    store_credentials(pid, ids);
    true
}

/// `setresgid(r, e, s)`: the group-side counterpart of [`set_res_uid`].
pub(super) fn set_res_gid(pid: u32, real: u32, effective: u32, saved: u32) -> bool {
    let before = credentials(pid);
    let real = if real == u32::MAX {
        before.real_gid
    } else {
        real
    };
    let effective = if effective == u32::MAX {
        before.effective_gid
    } else {
        effective
    };
    let saved = if saved == u32::MAX {
        before.saved_gid
    } else {
        saved
    };
    if !is_root(before.effective_gid) {
        for id in [real, effective, saved] {
            if !among(id, before.real_gid, before.effective_gid, before.saved_gid) {
                return false;
            }
        }
    }
    store_credentials(
        pid,
        Credentials {
            real_gid: real,
            effective_gid: effective,
            saved_gid: saved,
            ..before
        },
    );
    true
}

/// `getuid(pid)` and `geteuid(pid)` from the same record `set*` writes.
pub(super) fn user_ids(pid: u32) -> (u32, u32) {
    let ids = credentials(pid);
    (ids.real_uid, ids.effective_uid)
}

/// `getgid(pid)` and `getegid(pid)` from the same record `set*` writes.
pub(super) fn group_ids(pid: u32) -> (u32, u32) {
    let ids = credentials(pid);
    (ids.real_gid, ids.effective_gid)
}

/// The three user ids, for `getresuid`'s three output words.
pub(super) fn res_user_ids(pid: u32) -> [u32; 3] {
    let ids = credentials(pid);
    [ids.real_uid, ids.effective_uid, ids.saved_uid]
}

/// The three group ids, for `getresgid`'s three output words.
pub(super) fn res_group_ids(pid: u32) -> [u32; 3] {
    let ids = credentials(pid);
    [ids.real_gid, ids.effective_gid, ids.saved_gid]
}

/// Whether `pid`'s effective identity may ask for `want` on this node.
///
/// Root keeps its old rule.  Other identities pick the owner, group or other
/// triad and need every requested bit in that triad, which is the ordinary
/// Unix reading of `R_OK`, `W_OK` and `X_OK` without supplementary groups.
pub(super) fn may(pid: u32, attributes: Attributes, directory: bool, want: u32) -> bool {
    let ids = credentials(pid);
    if is_root(ids.effective_uid) {
        return root_may(attributes, directory, want);
    }
    let bits = if ids.effective_uid == attributes.uid {
        attributes.bits >> 6
    } else if ids.effective_gid == attributes.gid {
        attributes.bits >> 3
    } else {
        attributes.bits
    };
    want & !0o7 == 0 && want & !bits == 0
}

/// A fork: the child starts with its parent's umask and Linux credentials.
/// Only values that differ from the default are recorded, so the tables hold
/// the processes that changed something and their descendants, not every
/// process ever run.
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
    drop(umasks);
    let identity = credentials(parent);
    store_credentials(child, identity);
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

    #[test]
    fn seteuid_drops_to_nobody_and_the_saved_id_brings_root_back() {
        let pid = 0x5200;
        assert_eq!(credentials(pid), DEFAULT_CREDENTIALS);
        assert!(set_res_uid(pid, u32::MAX, 65_534, u32::MAX));
        assert_eq!(user_ids(pid), (0, 65_534));
        assert_eq!(res_user_ids(pid), [0, 65_534, 0]);
        assert!(set_res_uid(pid, u32::MAX, 0, u32::MAX));
        assert_eq!(user_ids(pid), (0, 0));
        store_credentials(pid, DEFAULT_CREDENTIALS);
    }

    #[test]
    fn setuid_as_root_moves_all_three_ids_and_an_unprivileged_task_cannot_gain_one() {
        let pid = 0x5201;
        assert!(set_uid(pid, 1000));
        assert_eq!(res_user_ids(pid), [1000, 1000, 1000]);
        assert!(!set_uid(pid, 0));
        assert!(!set_res_uid(pid, u32::MAX, 0, u32::MAX));
        assert!(!set_res_uid(pid, 1000, 2000, 0));
        assert_eq!(res_user_ids(pid), [1000, 1000, 1000]);
        store_credentials(pid, DEFAULT_CREDENTIALS);
    }

    #[test]
    fn group_ids_follow_the_same_saved_id_rule() {
        let pid = 0x5202;
        assert!(set_res_gid(pid, u32::MAX, 65_534, u32::MAX));
        assert_eq!(group_ids(pid), (0, 65_534));
        assert_eq!(res_group_ids(pid), [0, 65_534, 0]);
        assert!(set_res_gid(pid, u32::MAX, 0, u32::MAX));
        assert!(set_gid(pid, 20));
        assert_eq!(res_group_ids(pid), [20, 20, 20]);
        assert!(!set_res_gid(pid, u32::MAX, 0, u32::MAX));
        assert!(set_res_gid(pid, 20, u32::MAX, 20));
        assert_eq!(res_group_ids(pid), [20, 20, 20]);
        store_credentials(pid, DEFAULT_CREDENTIALS);
    }

    #[test]
    fn a_fork_carries_the_parent_s_credentials() {
        let (parent, child) = (0x5203, 0x5204);
        assert!(set_res_uid(parent, 1000, 65_534, 0));
        inherit(parent, child);
        assert_eq!(res_user_ids(child), [1000, 65_534, 0]);
        store_credentials(parent, DEFAULT_CREDENTIALS);
        store_credentials(child, DEFAULT_CREDENTIALS);
    }

    #[test]
    fn setresuid_minus_one_means_seteuid_for_libc() {
        let pid = 0x5206;
        assert!(set_res_uid(pid, u32::MAX, 65_534, u32::MAX));
        assert_eq!(res_user_ids(pid), [0, 65_534, 0]);
        assert!(set_res_uid(pid, u32::MAX, 0, u32::MAX));
        assert_eq!(user_ids(pid), (0, 0));
        store_credentials(pid, DEFAULT_CREDENTIALS);
    }

    #[test]
    fn nobody_reads_only_what_the_mode_gives_that_identity() {
        let pid = 0x5205;
        let read_only = Attributes {
            bits: 0o444,
            ..DEFAULT
        };
        assert!(set_res_uid(pid, u32::MAX, 65_534, u32::MAX));
        assert!(may(pid, read_only, false, 4));
        assert!(!may(pid, read_only, false, 2));
        assert!(!may(pid, read_only, false, 4 | 2));
        assert!(set_res_uid(pid, u32::MAX, 0, u32::MAX));
        assert!(may(pid, read_only, false, 4 | 2));
        store_credentials(pid, DEFAULT_CREDENTIALS);
    }
}
