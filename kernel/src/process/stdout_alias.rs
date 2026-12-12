//! kernel/src/process/stdout_alias.rs
//!
//! Which descriptor numbers a Linux task may write to stdout through.
//!
//! A Linux program starts with fd 1 as stdout.  The ABI layer answers
//! `write(1, ...)` itself, because the native `Write` has no device behind
//! that placeholder.  A program can also point another number at stdout with
//! `dup2(1, n)`; the contest's `dup2` point writes its result line to fd 100.
//! The descriptor table copies the handle to that number, but the ABI layer
//! still has to know the number names stdout, or the write would reach a
//! native handler with nothing to write to.
//!
//! The set is per process: a child inherits its parent's aliases at fork, and
//! an exiting process forgets its own.  The logic is pure and lives in a
//! host-buildable module so its tests run in the crate's gate, not only in a
//! boot.

/// How many stdout aliases one process may hold at once.
pub(crate) const ALIAS_SLOTS: usize = 8;

/// A small, fixed set of `(pid, fd)` pairs that name stdout.
#[derive(Clone, Copy)]
pub(crate) struct StdoutAliases {
    entries: [Option<(u32, usize)>; ALIAS_SLOTS],
}

impl StdoutAliases {
    pub(crate) const fn new() -> Self {
        Self {
            entries: [None; ALIAS_SLOTS],
        }
    }

    /// Whether `fd` names stdout for `pid`.  Number one always does.
    pub(crate) fn contains(&self, pid: u32, fd: usize) -> bool {
        fd == 1 || self.entries.contains(&Some((pid, fd)))
    }

    /// Point `fd` at stdout for `pid`.  Number one needs no entry.
    pub(crate) fn add(&mut self, pid: u32, fd: usize) {
        if fd == 1 || self.contains(pid, fd) {
            return;
        }
        if let Some(slot) = self.entries.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some((pid, fd));
        }
    }

    /// Forget `fd` as a stdout alias for `pid`.
    pub(crate) fn remove(&mut self, pid: u32, fd: usize) {
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|slot| **slot == Some((pid, fd)))
        {
            *slot = None;
        }
    }

    /// Forget every alias `pid` held, as its exit requires.
    pub(crate) fn clear(&mut self, pid: u32) {
        for slot in self.entries.iter_mut() {
            if slot.is_some_and(|(owner, _)| owner == pid) {
                *slot = None;
            }
        }
    }

    /// Give `child` the aliases its `parent` held.
    pub(crate) fn inherit(&mut self, parent: u32, child: u32) {
        let held: alloc::vec::Vec<usize> = self
            .entries
            .iter()
            .flatten()
            .filter(|(owner, _)| *owner == parent)
            .map(|(_, fd)| *fd)
            .collect();
        for fd in held {
            self.add(child, fd);
        }
    }
}

#[cfg(target_os = "none")]
static STDOUT_ALIASES: spin::Mutex<StdoutAliases> = spin::Mutex::new(StdoutAliases::new());

/// Whether the running task's `fd` names stdout.
#[cfg(target_os = "none")]
pub(crate) fn is_stdout(pid: u32, fd: usize) -> bool {
    STDOUT_ALIASES.lock().contains(pid, fd)
}

/// Record that the running task's `fd` now names stdout.
#[cfg(target_os = "none")]
pub(crate) fn add(pid: u32, fd: usize) {
    STDOUT_ALIASES.lock().add(pid, fd);
}

/// Forget an alias, for a close of that number.
#[cfg(target_os = "none")]
pub(crate) fn remove(pid: u32, fd: usize) {
    STDOUT_ALIASES.lock().remove(pid, fd);
}

/// Forget a task's aliases when it exits.
#[cfg(target_os = "none")]
pub(crate) fn clear(pid: u32) {
    STDOUT_ALIASES.lock().clear(pid);
}

/// Pass a parent's aliases to its forked child.
#[cfg(target_os = "none")]
pub(crate) fn inherit(parent: u32, child: u32) {
    STDOUT_ALIASES.lock().inherit(parent, child);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_one_is_stdout_for_every_task() {
        let aliases = StdoutAliases::new();
        assert!(aliases.contains(1, 1));
        assert!(aliases.contains(99, 1));
        assert!(!aliases.contains(1, 100));
    }

    #[test]
    fn a_dup2_target_becomes_stdout() {
        let mut aliases = StdoutAliases::new();
        aliases.add(7, 100);
        assert!(aliases.contains(7, 100));
        assert!(!aliases.contains(8, 100), "the alias is the task's own");
    }

    #[test]
    fn close_forgets_one_alias_only() {
        let mut aliases = StdoutAliases::new();
        aliases.add(7, 100);
        aliases.add(7, 101);
        aliases.remove(7, 100);
        assert!(!aliases.contains(7, 100));
        assert!(aliases.contains(7, 101));
    }

    #[test]
    fn exit_forgets_only_that_task() {
        let mut aliases = StdoutAliases::new();
        aliases.add(7, 100);
        aliases.add(8, 100);
        aliases.clear(7);
        assert!(!aliases.contains(7, 100));
        assert!(aliases.contains(8, 100));
    }

    #[test]
    fn a_child_inherits_its_parents_aliases() {
        let mut aliases = StdoutAliases::new();
        aliases.add(7, 100);
        aliases.inherit(7, 9);
        assert!(aliases.contains(9, 100));
        assert!(aliases.contains(7, 100), "the parent keeps its own");
    }

    #[test]
    fn a_full_table_keeps_the_first_aliases() {
        let mut aliases = StdoutAliases::new();
        for fd in 0..ALIAS_SLOTS + 4 {
            aliases.add(1, fd + 2);
        }
        assert!(aliases.contains(1, 2));
        assert!(aliases.contains(1, ALIAS_SLOTS + 1));
        assert!(!aliases.contains(1, ALIAS_SLOTS + 5));
    }
}
