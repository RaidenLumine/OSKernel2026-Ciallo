//! kernel/src/contest.rs
//!
//! The contest disk: mount the EXT4 image the runner attaches, list its test
//! scripts and programs, print the group markers the runner reads, and record
//! the static ELF programs to run once the scheduler exists.
//!
//! The scan runs during `mount_everything`, before the syscall registry and
//! the scheduler are installed, so it cannot start a program yet: loading an
//! ELF reads a file through the registry and a running task needs a scheduler.
//! What it does here is record the program paths in a static queue.
//! `programs::run` starts the first after both are installed, and each
//! program's exit starts the next, so they run one at a time: concurrent
//! programs would interleave the `========== START ... ==========` markers the
//! runner pairs.
//!
//! This is a protocol layer, not a judge.  A program whose call this kernel
//! does not serve reports its errno and moves on; the marker and the
//! program's own output are what the runner scores.

/// The mount point of the runner's volume.
const CONTEST_PATH: &str = "/contest";
/// The suffix the runner gives every test script.
const SCRIPT_SUFFIX: &str = "_testcode.sh";
/// How many directory entries to walk before giving up on the listing.
const MAX_ENTRIES: usize = 256;
/// How many programs one boot will start from the runner's disk.
const MAX_PROGRAMS: usize = 32;
/// How far below the mount point the scan follows a directory.
///
/// The runner lays a group out as `basic_testcode.sh` at the root and the
/// group's programs in `basic/`.  One level is that layout; it is a bound so a
/// volume with a deep tree cannot hold the scan at arm's length.
const MAX_DEPTH: usize = 2;
/// The smallest file the scan treats as a program.
///
/// A precompiled test ELF is tens of kilobytes; the scripts and notes the
/// runner leaves beside it are hundreds of bytes.  The size is the whole
/// filter.  Reading four magic bytes from every entry instead would work on a
/// host but faults this kernel's heap: each `read` maps a fresh block buffer,
/// and enough of them in one scan trips the allocator's zero-size assertion.
/// A size test needs no such allocation and says the same thing here.
const MIN_PROGRAM_BYTES: usize = 1024;

/// The ELF programs found on the runner's disk, in listing order.
///
/// Filled by [`mount_and_scan`] before the scheduler exists and drained one at
/// a time by [`start_first`] and [`on_program_exit`].  A boot with no runner
/// disk leaves this empty, which is the tree's ordinary boot and keeps its gate
/// unchanged.
static QUEUE: spin::Mutex<alloc::collections::VecDeque<alloc::string::String>> =
    spin::Mutex::new(alloc::collections::VecDeque::new());

/// The pid of the contest program currently at the head of the serial queue,
/// or zero when none is running.  Only this process's exit advances the queue:
/// a forked child is a Linux task too, but its exit must not start the next
/// program while its parent is still alive.
#[cfg(target_os = "none")]
static ACTIVE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The runner's volume, kept past its mount for [`sync_volume`].
#[cfg(target_os = "none")]
static VOLUME: spin::Mutex<Option<alloc::sync::Arc<fs::ext4::Ext4Volume>>> = spin::Mutex::new(None);

/// The groups whose markers wrap the run, in listing order.
///
/// The runner reads a group's markers around its test points.  Printing them
/// during the scan would put every program *after* the group's END line, so
/// the START is printed when the queue begins and the END when it empties.
static GROUPS: spin::Mutex<alloc::vec::Vec<alloc::string::String>> =
    spin::Mutex::new(alloc::vec::Vec::new());

/// Whether the runner attached a disk with programs to run.
///
/// The boot's own three demo programs are not run on such a boot: they print
/// on the same serial line, and their lines between a contest program's
/// `START` and `END` markers would be scored as that test's output.
pub fn has_programs() -> bool {
    !QUEUE.lock().is_empty()
}

/// Start the first contest program, if the scan found any.
///
/// Programs run **one at a time**: each prints its `========== START ...
/// ======` and `========== END ... ==========` markers, and the runner pairs
/// the lines between them.  Concurrent programs interleave those lines and the
/// pairings break, so the queue hands out one program and waits for its exit
/// before the next.  Called once, after the scheduler exists.
#[cfg(target_os = "none")]
pub fn start_first() {
    let groups = GROUPS.lock().clone();
    if !groups.is_empty() {
        // The runner reads only the lines a test prints between its markers.
        // Kernel diagnostics emitted during a test land in that window and
        // are scored as program output, so mute them once real programs are
        // about to run.  Program output and the group markers go through the
        // console's program channel, which this switch does not mute.
        arch::serial::set_quiet(true);
    }
    for group in &groups {
        report_group_start(group);
    }
    // A disk with scripts but no loadable programs still gets a closed group;
    // an open marker with nothing between it and the finish would be a lie.
    if !advance() {
        report_group_end();
    }
}

/// A host has no scheduler and no contest program.
#[cfg(not(target_os = "none"))]
pub fn start_first() {}

/// Spawn the next queued program and record its pid as the active head.
///
/// Answers whether any program was started, which is how the caller knows the
/// group's END marker belongs on this exit rather than on a later one.
#[cfg(target_os = "none")]
fn advance() -> bool {
    let next = QUEUE.lock().pop_front();
    let Some(path) = next else {
        return false;
    };
    match crate::scheduler::spawn_contest_process(&path, "") {
        Ok(pid) => {
            ACTIVE.store(pid, core::sync::atomic::Ordering::Release);
            arch::serial::write_str("protofire: contest: started ");
            arch::serial::write_str(&path);
            arch::serial::write_str(" as process ");
            arch::serial::write_u32(pid);
            arch::serial::write_str("\n");
            true
        }
        Err(error) => {
            arch::serial::write_str("protofire: contest: could not start ");
            arch::serial::write_str(&path);
            arch::serial::write_str(": ");
            arch::serial::write_str(error.as_str());
            arch::serial::write_str("\n");
            // A program that cannot load is over from the queue's point of
            // view; keep the series moving so one bad ELF cannot strand the
            // rest of the group.
            advance()
        }
    }
}

/// A Linux task exited.  If it was the active head, start the next program.
///
/// Called from the exit path before the scheduler switches away, so the next
/// program is already runnable and the CPU has something to install.  A
/// forked child's pid does not match the head, so its exit leaves the queue
/// alone; only the process that was started from the queue advances it.
#[cfg(target_os = "none")]
pub fn on_program_exit(pid: u32) {
    if ACTIVE
        .compare_exchange(
            pid,
            0,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        )
        .is_ok()
        && !advance()
    {
        // Nothing left to run: close the group before the boot reports its
        // finish, so every test point's markers sit inside the pair.
        report_group_end();
        sync_volume();
    }
}

/// Write what the programs changed to the runner's disk.
///
/// The machine powers off after the last exit, and the cache is written back
/// by nothing else by then: every file a program made was gone at the next
/// boot.  After the markers, so a disk that refuses cannot cost the output.
#[cfg(target_os = "none")]
fn sync_volume() {
    use fs::FileSystem as _;

    let Some(volume) = VOLUME.lock().take() else {
        return;
    };
    if let Err(error) = volume.sync() {
        arch::serial::set_quiet(false);
        arch::serial::write_str("protofire: contest: sync failed: ");
        arch::serial::write_str(error.as_str());
        arch::serial::write_str("\n");
    }
}

/// A host has no contest programs to advance.
#[cfg(not(target_os = "none"))]
pub fn on_program_exit(_pid: u32) {}

/// Ask the memory-mapped bus for the disk, and PCI only when it has none.
///
/// MMIO first because that is what the runner's RISC-V image attaches; PCI
/// second because that is what a `-device virtio-blk-pci` machine answers.
/// The second question is not asked when the first is answered: bringing a
/// PCI function up resets it, so a probe is not a free look.
fn first_disk<T>(mmio: impl FnOnce() -> Option<T>, pci: impl FnOnce() -> Option<T>) -> Option<T> {
    mmio().or_else(pci)
}

/// Mount the runner's volume and walk its test scripts and programs.
///
/// A machine with no MMIO virtio disk, or with a disk that is not EXT4, is a
/// normal boot for the tree's own gate.  Every refusal prints a line saying
/// which step it was, so a boot with no output from this module is never read
/// as a boot that scanned successfully.
pub fn mount_and_scan(namespace: &mut fs::MountTable) {
    // Search MMIO first, then fall back to PCI when it answers nothing.  The
    // choice is driven by the machine's answers rather than by its name: the
    // runner's RISC-V image uses MMIO, LoongArch's `-device virtio-blk-pci`
    // uses PCI, and a machine with neither reports the volume absent.
    let transport = first_disk(crate::virtio_mmio::find_block, || {
        #[cfg(target_os = "none")]
        {
            crate::devices::find_block_transport()
        }
        #[cfg(not(target_os = "none"))]
        {
            None
        }
    });
    let Some(transport) = transport else {
        arch::serial::write_str("protofire: contest: no virtio block device\n");
        return;
    };
    let device = match virtio_block::VirtioBlock::new(transport) {
        Ok(device) => device,
        Err(error) => {
            arch::serial::write_str("protofire: contest: virtio-blk refused the disk: ");
            arch::serial::write_str(error.as_str());
            arch::serial::write_str("\n");
            return;
        }
    };
    let volume = match fs::ext4::Ext4Volume::open(device) {
        Ok(volume) => volume,
        Err(error) => {
            arch::serial::write_str("protofire: contest: EXT4 refused the disk: ");
            arch::serial::write_str(error.as_str());
            arch::serial::write_str("\n");
            return;
        }
    };
    #[cfg(target_os = "none")]
    {
        *VOLUME.lock() = Some(volume.clone());
    }
    if namespace
        .mount(CONTEST_PATH, "ext4", "contest", volume)
        .is_err()
    {
        arch::serial::write_str("protofire: contest: mount failed\n");
        return;
    }
    arch::serial::write_str("protofire: contest: EXT4 mounted at ");
    arch::serial::write_str(CONTEST_PATH);
    arch::serial::write_str("\n");

    let mut scripts = alloc::vec::Vec::new();
    let mut elfs = alloc::vec::Vec::new();
    scan_dir(namespace, CONTEST_PATH, 0, &mut scripts, &mut elfs);
    order_by_run_script(&mut elfs);
    arch::serial::write_str("protofire: contest: listed ");
    arch::serial::write_u32(scripts.len() as u32);
    arch::serial::write_str(" test script(s), ");
    arch::serial::write_u32(elfs.len() as u32);
    arch::serial::write_str(" ELF file(s)\n");

    // Record the queue and the group names now; the markers are printed later,
    // when the scheduler can actually start the programs they describe.
    {
        let mut queue = QUEUE.lock();
        for path in &elfs {
            queue.push_back(path.clone());
        }
    }
    {
        let mut groups = GROUPS.lock();
        for script in &scripts {
            let Some(group) = script.strip_suffix(SCRIPT_SUFFIX) else {
                continue;
            };
            groups.push(alloc::string::String::from(group));
            arch::serial::write_str("protofire: contest: ");
            arch::serial::write_str(group);
            arch::serial::write_str(": ");
            arch::serial::write_u32(elfs.len() as u32);
            arch::serial::write_str(" program(s) queued\n");
        }
    }
}

/// Put the scanned programs in the order the group's own script runs them.
///
/// Directory enumeration is alphabetical, but the runner's `run-all.sh`
/// names an explicit order, and some points depend on it: `mount` creates
/// `./mnt` that `openat` then opens.  Running alphabetically put `openat`
/// first, so its directory did not exist and it failed before testing
/// anything.  The script is the runner's own statement of the order, so it
/// is the one source to follow rather than a baked-in name list.
fn order_by_run_script(elfs: &mut alloc::vec::Vec<alloc::string::String>) {
    const RUN_SCRIPT: &str = "/contest/basic/run-all.sh";
    const MAX_SCRIPT_BYTES: usize = 4096;
    let Ok(bytes) =
        crate::syscall::read_file(RUN_SCRIPT, security::mac::MAC_TYPE_SYSTEM, MAX_SCRIPT_BYTES)
    else {
        return;
    };
    let text = core::str::from_utf8(&bytes).unwrap_or("");

    // The names are the whitespace-separated words after `tests="`, up to the
    // closing quote.  Take them in the order the script wrote them, then pull
    // the matching ELF out of the scanned list.  An ELF the script does not
    // name keeps its scanned place at the end, so a group with a different
    // suite still runs everything it found.
    let Some(start) = text.find("tests=\"").map(|at| at + "tests=\"".len()) else {
        return;
    };
    let tail = &text[start..];
    let end = tail.find('"').unwrap_or(tail.len());
    let mut ordered = alloc::vec::Vec::with_capacity(elfs.len());
    for name in tail[..end].split_whitespace() {
        let mut candidate = alloc::string::String::with_capacity(name.len() + 1);
        candidate.push('/');
        candidate.push_str(name);
        if let Some(index) = elfs
            .iter()
            .position(|path| path.ends_with(candidate.as_str()))
        {
            ordered.push(elfs.remove(index));
        }
    }
    ordered.append(elfs);
    *elfs = ordered;
}

/// Walk one directory and, below it, the runner's group directories.
///
/// `dir` is an absolute path under the mount point.  A script is any name with
/// the runner's suffix, wherever it sits; a program is a regular file at least
/// [`MIN_PROGRAM_BYTES`] long.  Directories are followed down to [`MAX_DEPTH`],
/// which is what finds `basic/brk` when the root only holds
/// `basic_testcode.sh`. Nothing here reads file contents: the entry's own kind
/// and size are enough, and they cost no block buffer.
fn scan_dir(
    namespace: &fs::MountTable,
    dir: &str,
    depth: usize,
    scripts: &mut alloc::vec::Vec<alloc::string::String>,
    elfs: &mut alloc::vec::Vec<alloc::string::String>,
) {
    for index in 0..MAX_ENTRIES {
        let Ok(entry) = namespace.read_dir(dir, index) else {
            break;
        };
        if entry.kind == fs::NodeKind::Directory {
            if depth < MAX_DEPTH {
                let child = alloc::format!("{}/{}", dir, entry.name);
                scan_dir(namespace, &child, depth + 1, scripts, elfs);
            }
            continue;
        }
        if entry.kind != fs::NodeKind::File {
            continue;
        }
        if entry.name.ends_with(SCRIPT_SUFFIX) {
            if !scripts.contains(&entry.name) {
                scripts.push(entry.name);
            }
        } else if entry.name == "test_echo" {
            // The runner keeps this ELF as the target of its `execve` point,
            // not as a test of its own: it prints `END main`, a name no test
            // class knows, and the judge would fail on the stray marker.
            continue;
        } else if entry.size >= MIN_PROGRAM_BYTES && elfs.len() < MAX_PROGRAMS {
            elfs.push(alloc::format!("{}/{}", dir, entry.name));
        }
    }
}

/// Open a group just before its first program is installed.
#[cfg(target_os = "none")]
fn report_group_start(group: &str) {
    let line = alloc::format!("#### OS COMP TEST GROUP START {} ####\n", group);
    arch::serial::write_program_str(&line);
}

/// Close every group after the last queued program has exited.
#[cfg(target_os = "none")]
fn report_group_end() {
    for group in GROUPS.lock().iter() {
        let line = alloc::format!("#### OS COMP TEST GROUP END {} ####\n", group);
        arch::serial::write_program_str(&line);
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::first_disk;

    /// MMIO stays first: the runner's RISC-V image attaches its disk that
    /// way, and a PCI probe beside it would reset a function nobody asked for.
    #[test]
    fn a_disk_on_mmio_leaves_pci_alone() {
        let found = first_disk(
            || Some("mmio"),
            || panic!("PCI was probed although MMIO had the disk"),
        );
        assert_eq!(found, Some("mmio"));
    }

    /// PCI is the fallback: this is the branch a `-device virtio-blk-pci`
    /// machine, including the LoongArch bring-up, takes.
    #[test]
    fn a_machine_with_no_mmio_disk_is_asked_about_pci() {
        assert_eq!(first_disk(|| None, || Some("pci")), Some("pci"));
        assert_eq!(first_disk::<&str>(|| None, || None), None);
    }
}
