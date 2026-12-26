//! kernel/src/contest.rs
//!
//! The contest disk: mount the EXT4 image the runner attaches, find the test
//! groups this kernel can run without a shell, and record their programs and
//! group markers to replay once the scheduler exists.
//!
//! The runner's disk holds one directory per C library, `musl/` and
//! `glibc/`, and each holds a `<group>_testcode.sh` per group.  The runner
//! scores each group by the lines between that script's own `GROUP START`
//! and `GROUP END` markers, so a group is named the way its script names it
//! (`basic-musl`, `basic-glibc`), never by the file name.  Only `basic` is run:
//! its script is `cd ./basic; ./run-all.sh`, a list of programs this module
//! can start one by one; every other group's script needs a shell.  An older
//! layout with `basic_testcode.sh` at the root is read the same way.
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

/// Where the scan mounts the runner's volume; the run also mounts it at `/`.
const CONTEST_PATH: &str = "/contest";
/// The suffix the runner gives every test script.
const SCRIPT_SUFFIX: &str = "_testcode.sh";
/// How many directory entries to walk before giving up on the listing.
const MAX_ENTRIES: usize = 256;
/// How many programs one group directory may queue.
///
/// `basic/` holds 32 points.  The bound is twice that, so a suite that grows
/// by a point is not cut short, while a directory of thousands still is.
const MAX_PROGRAMS: usize = 64;
/// The one group this kernel runs, and the directory holding its programs.
const RUNNABLE_GROUP: &str = "basic";
/// The groups whose script runs under the disk's own busybox shell, in the
/// order they run.  Each script prints its own markers.
///
/// A group joins the list when the shell and the calls its programs make
/// work well enough to score; one left off costs nothing but its columns.
///
/// The network pair runs before the long timing groups, so a slow one cannot
/// cost them their place, and LTP runs last: its thousands of tests take
/// whatever of its step the judge leaves, and nothing waits behind them, in
/// either directory ([`LAST_GROUPS`]).
const SHELL_GROUPS: &[&str] = &[
    "busybox",
    "lua",
    "libctest",
    "libcbench",
    "iozone",
    "iperf",
    "netperf",
    "cyclictest",
    "lmbench",
    "ltp",
];
/// The shell groups that run after every directory's other groups, in
/// [`SHELL_GROUPS`] order: [`shell_order`] says why.
const LAST_GROUPS: &[&str] = &["ltp"];
/// The shell every script runs under, next to the scripts on the disk.
const SHELL: &str = "busybox";
/// The script inside the group directory that names its programs in order.
const RUN_SCRIPT: &str = "run-all.sh";
/// How much of a script the scan reads; the runner's are a few hundred bytes.
const MAX_SCRIPT_BYTES: usize = 4096;
/// The smallest file the scan treats as a program.
///
/// A precompiled test ELF is tens of kilobytes; the scripts and notes the
/// runner leaves beside it are hundreds of bytes.  The size is the whole
/// filter.  Reading four magic bytes from every entry instead would work on a
/// host but faults this kernel's heap: each `read` maps a fresh block buffer,
/// and enough of them in one scan trips the allocator's zero-size assertion.
/// A size test needs no such allocation and says the same thing here.
const MIN_PROGRAM_BYTES: usize = 1024;

/// One thing the contest run does, in the order it does them.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// A group marker line, printed when the queue reaches it.
    Marker(alloc::string::String),
    /// A program to start, by absolute path.
    Program(alloc::string::String),
    /// A group script to run as `busybox sh <script>`, by the absolute path of
    /// the shell and the script's name beside it.  The shell's directory is
    /// its working directory, which is where every script expects to be.
    /// The third word is the group the script's START line names, whose END
    /// the runner prints itself if the script has to be stopped.
    Script(
        alloc::string::String,
        alloc::string::String,
        Option<alloc::string::String>,
    ),
}

/// The run: each group's START marker, its programs, and its END marker.
///
/// Filled by [`mount_and_scan`] before the scheduler exists and drained by
/// [`start_first`] and [`on_program_exit`]: markers are printed as they come
/// up, and a program is started and waited for.  A marker therefore always
/// sits between the last line of the group before and the first of its own.
/// A boot with no runner disk leaves this empty, which is the tree's ordinary
/// boot and keeps its gate unchanged.
static QUEUE: spin::Mutex<alloc::collections::VecDeque<Step>> =
    spin::Mutex::new(alloc::collections::VecDeque::new());

/// The pid of the contest program currently at the head of the serial queue,
/// or zero when none is running.  Only this process's exit advances the queue:
/// a forked child is a Linux task too, but its exit must not start the next
/// program while its parent is still alive.
#[cfg(target_os = "none")]
static ACTIVE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The group the active script step runs, by its START line.
#[cfg(target_os = "none")]
static ACTIVE_GROUP: spin::Mutex<Option<alloc::string::String>> = spin::Mutex::new(None);

/// The active script step, kept so an early end can start it again
/// ([`retry_early_end`]), with the time it started.
#[cfg(target_os = "none")]
static ACTIVE_SCRIPT: spin::Mutex<Option<(ScriptStep, u64)>> = spin::Mutex::new(None);

/// The shell and script of every step already started a second time.
#[cfg(target_os = "none")]
static RETRIED: spin::Mutex<alloc::vec::Vec<alloc::string::String>> =
    spin::Mutex::new(alloc::vec::Vec::new());

/// A script step's shell, script and group, as [`Step::Script`] holds them.
#[cfg(target_os = "none")]
type ScriptStep = (
    alloc::string::String,
    alloc::string::String,
    Option<alloc::string::String>,
);

/// Whether [`on_tick`] stopped the active step, so its exit prints the END
/// marker the script never reached.
#[cfg(target_os = "none")]
static TIMED_OUT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The monotonic microsecond at which the active step must be over, or zero
/// for none.  [`on_tick`] ends a step that runs past it.
#[cfg(target_os = "none")]
static DEADLINE_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How long one program the active script starts may run, in microseconds,
/// or zero for no bound.  See [`program_limit_seconds`].
#[cfg(target_os = "none")]
static PROGRAM_LIMIT_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The script's child [`on_tick`] is timing, and since when.
#[cfg(target_os = "none")]
static WATCHED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
#[cfg(target_os = "none")]
static WATCHED_SINCE_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The next microsecond at which [`on_tick`] looks at the script's child.
#[cfg(target_os = "none")]
static NEXT_LOOK_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How long one program of a group's script may run, in seconds; zero for
/// no bound of its own.
///
/// Only LTP's script starts each test as its own child, one after another,
/// so a test that hangs would hold the other thousands until the step's own
/// limit ended them all.  Every other script's children are long-lived
/// runners of their own (`run-static.sh`, a benchmark), bounded by the step.
///
/// Five seconds, not a minute: a test that finishes here finishes in a few,
/// and the ones that run longer are helpers a parent test was to start and
/// kill (`cgroup_regression_3_1.sh` loops `mkdir` until a signal), which the
/// script starts bare and which never end on Linux either.  The bound ends
/// those never-ending helpers so the rest of the group can run; it is a
/// watchdog for a helper that cannot finish, not a limit on a test's work.
/// The judge's `-icount shift=1` clock advances 2 ns per instruction, so five
/// guest seconds are the same instruction budget twenty guest seconds were
/// under the earlier `shift=3` clock.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
fn program_limit_seconds(script: Option<&str>) -> u64 {
    match script {
        Some(name) if name.starts_with("ltp") => 5,
        _ => 0,
    }
}

/// How long one queued step may run, in seconds, by the script it runs.
///
/// A group whose program hangs would otherwise hold every group after it.
/// LTP's step is capped per group so one LTP group cannot spend the whole
/// judge window and leave the other at zero.  The judge changed the
/// machine's `-icount` from `shift=3` to `shift=1` on 2026-12-24: the guest
/// clock advances 2 ns per instruction instead of 8 ns, so a guest second
/// costs four times the executed instructions.  The 3600 s cap was an hour
/// of guest time under the old setting and outlasted the two-hour window
/// under the new one: the 2026-12-23 run ended inside `ltp-glibc` and never
/// started `ltp-musl`.  2400 s per group lets one group end and hand the
/// second a turn, while every other group runs before LTP anyway
/// ([`LAST_GROUPS`]).
/// The libc tests' runner bounds each test itself, so their limit only
/// catches a runner that hangs; the others are a few minutes of work.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
fn step_limit_seconds(script: Option<&str>) -> u64 {
    match script {
        Some(name) if name.starts_with("libctest") => 900,
        Some(name) if name.starts_with("ltp") => 2400,
        Some(name)
            if name.starts_with("lmbench")
                || name.starts_with("iozone")
                || name.starts_with("cyclictest") =>
        {
            900
        }
        Some(_) => 600,
        None => 120,
    }
}

/// The monotonic clock in microseconds, or `None` before it runs.
#[cfg(target_os = "none")]
fn now_us() -> Option<u64> {
    let now = crate::time::now(abi::time::CLOCK_MONOTONIC).ok()?;
    Some(now.seconds as u64 * 1_000_000 + now.nanoseconds as u64 / 1000)
}

/// End the active step if it ran past its limit: every process it started
/// is killed, and the step's own exit starts the next one.
///
/// Called from the boot CPU's timer tick, so a step whose every process is
/// parked for ever still ends.
#[cfg(target_os = "none")]
pub fn on_tick() -> usize {
    on_tick_program() + on_tick_step()
}

/// End the script's child that ran past [`PROGRAM_LIMIT_US`], so the script
/// goes on to its next program.
#[cfg(target_os = "none")]
fn on_tick_program() -> usize {
    use core::sync::atomic::Ordering;
    let limit = PROGRAM_LIMIT_US.load(Ordering::Acquire);
    let shell = ACTIVE.load(Ordering::Acquire);
    if limit == 0 || shell == 0 {
        return 0;
    }
    let Some(now) = now_us() else {
        return 0;
    };
    if now < NEXT_LOOK_US.load(Ordering::Relaxed) {
        return 0;
    }
    NEXT_LOOK_US.store(now + 500_000, Ordering::Relaxed);
    let watched = WATCHED.load(Ordering::Relaxed);

    // A new child of the shell starts a new program, so begin its clock now.
    // The watch is one of the shell's direct children, which is the root of a
    // lineage; its descendants share that lineage even when the child itself
    // has exited.
    if watched == 0 {
        let child = crate::scheduler::first_live_child(shell).unwrap_or(0);
        WATCHED.store(child, Ordering::Relaxed);
        WATCHED_SINCE_US.store(now, Ordering::Relaxed);
        return 0;
    }

    // Check the deadline *before* deciding the watch is over.  A lineage stays
    // live while any descendant runs, so a helper outliving the program that
    // started it can no longer reset the clock just as it expires -- the
    // single-pid parent link used to break there and let `cgroup_fj_proc` hold
    // the LTP step for its whole budget.
    if now >= WATCHED_SINCE_US.load(Ordering::Relaxed) + limit {
        WATCHED.store(0, Ordering::Relaxed);
        arch::serial::write_str("protofire: contest: program ran past its limit, ending process ");
        arch::serial::write_u32(watched);
        arch::serial::write_str("\n");
        return crate::scheduler::kill_tree(watched, 128 + 9);
    }

    // Only a lineage with no live member is over: move the watch to the next
    // child of the shell so the script can run the program after it.
    if !crate::scheduler::lineage_alive(watched) {
        let child = crate::scheduler::first_live_child(shell).unwrap_or(0);
        WATCHED.store(child, Ordering::Relaxed);
        WATCHED_SINCE_US.store(now, Ordering::Relaxed);
    }
    0
}

/// End the active step if it ran past its limit.
#[cfg(target_os = "none")]
fn on_tick_step() -> usize {
    let deadline = DEADLINE_US.load(core::sync::atomic::Ordering::Acquire);
    if deadline == 0 || now_us().is_none_or(|now| now < deadline) {
        return 0;
    }
    DEADLINE_US.store(0, core::sync::atomic::Ordering::Release);
    let pid = ACTIVE.load(core::sync::atomic::Ordering::Acquire);
    if pid == 0 {
        return 0;
    }
    TIMED_OUT.store(true, core::sync::atomic::Ordering::Release);
    arch::serial::write_str("protofire: contest: step ran past its limit, ending process ");
    arch::serial::write_u32(pid);
    arch::serial::write_str("\n");
    // SIGKILL's status.
    crate::scheduler::kill_tree(pid, 128 + 9)
}

/// The runner's volume, kept past its mount for [`sync_volume`].
#[cfg(target_os = "none")]
static VOLUME: spin::Mutex<Option<alloc::sync::Arc<fs::ext4::Ext4Volume>>> = spin::Mutex::new(None);

/// Whether the runner attached a disk with programs to run.
///
/// The boot's own three demo programs are not run on such a boot: they print
/// on the same serial line, and their lines between a contest program's
/// `START` and `END` markers would be scored as that test's output.
pub fn has_programs() -> bool {
    QUEUE
        .lock()
        .iter()
        .any(|step| matches!(step, Step::Program(_) | Step::Script(..)))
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
    if has_programs() {
        become_root();
        // The runner reads only the lines a test prints between its markers.
        // Kernel diagnostics emitted during a test land in that window and
        // are scored as program output, so mute them once real programs are
        // about to run.  Program output and the group markers go through the
        // console's program channel, which this switch does not mute.
        arch::serial::set_quiet(true);
    }
    if !advance() {
        sync_volume();
    }
}

/// A host has no scheduler and no contest program.
#[cfg(not(target_os = "none"))]
pub fn start_first() {}

/// Mount the runner's volume at `/` for the run, and point the queue there.
///
/// The runner's scripts treat its disk as the root: they print and compare
/// paths such as `/musl/basic/test_chdir`.  `test_chdir` reads its working
/// directory into a 30-byte buffer, and under `/contest` the glibc copy's
/// `/contest/glibc/basic/test_chdir` does not fit, so `getcwd` failed and
/// the point lost a mark.  The scan mounts the volume at `/contest` because
/// the boot's own checks still read the boot volume at `/` after it; by the
/// time programs start they are done, so the root is handed over here.
/// `/tmp`, `/proc` and the other mounts below `/` stay where they are, and
/// `/contest` keeps answering for anything that kept its path.
#[cfg(target_os = "none")]
fn become_root() {
    let Some(volume) = VOLUME.lock().clone() else {
        return;
    };
    let Some(namespace) = crate::syscall::table::mounted_table() else {
        return;
    };
    if namespace
        .mount("/", "ext4", "contest", volume.clone())
        .is_err()
    {
        arch::serial::write_str("protofire: contest: could not mount the disk at /\n");
        return;
    }
    for step in QUEUE.lock().iter_mut() {
        if let Step::Program(path) | Step::Script(path, ..) = step
            && let Some(rest) = path.strip_prefix(CONTEST_PATH)
        {
            *path = alloc::string::String::from(rest);
        }
    }
    arch::serial::write_str("protofire: contest: EXT4 mounted at / for the run\n");
    // POSIX shared memory: musl's `shm_open` opens a file in `/dev/shm`, and
    // cyclictest and libc-test's cancellation points use it.
    let shm = fs::TmpFsVolume::new("tmpfs", SHM_BYTES);
    if namespace
        .mount("/dev/shm", "tmpfs", "shm", alloc::sync::Arc::new(shm))
        .is_err()
    {
        arch::serial::write_str("protofire: contest: could not mount /dev/shm\n");
    }
    // The boot's `/tmp` is a megabyte, enough for its own checks; iperf3
    // keeps a 128 KiB file per stream there and LTP its whole scratch tree.
    let tmp = fs::TmpFsVolume::new("tmpfs", TMP_BYTES);
    if namespace
        .mount("/tmp", "tmpfs", "tmp", alloc::sync::Arc::new(tmp))
        .is_err()
    {
        arch::serial::write_str("protofire: contest: could not mount /tmp\n");
    }
    install_shell_in_bin(&namespace, &volume);
}

/// How large the `/dev/shm` volume may grow: a few shared segments.
#[cfg(target_os = "none")]
const SHM_BYTES: usize = 16 << 20;

/// How large the run's `/tmp` may grow.  Its bytes are the kernel heap's,
/// which is 64 MiB, so this is a share of it and not the disk's room.
#[cfg(target_os = "none")]
const TMP_BYTES: usize = 16 << 20;

/// Make `/tmp`, and link the common busybox applets into `/bin` unless
/// `/bin/ls` is there.
///
/// The scripts run bare `sleep`, `cp` and `basename`, and the busybox group
/// runs `which ls`: all of them walk `PATH` for an executable by that name,
/// and the runner's disk keeps its busybox beside the scripts with no
/// `/bin`.  Each link is a fast symlink to the first group's busybox, which
/// picks its applet by the name it was started under.
#[cfg(target_os = "none")]
fn install_shell_in_bin(namespace: &fs::MountTable, volume: &fs::ext4::Ext4Volume) {
    use fs::FileSystem as _;
    const APPLETS: &[&str] = &[
        "ls", "sleep", "cp", "basename", "dirname", "cat", "echo", "mkdir", "rm", "mv", "ln",
        "touch", "grep", "sed", "awk", "head", "tail", "wc", "sort", "kill", "ps", "env", "true",
        "false", "expr", "test", "tr", "uname", "date", "chmod", "which", "find", "xargs", "sh",
        "cut", "uniq", "printf", "pwd", "rmdir", "stat", "id", "seq", "od", "md5sum", "busybox",
    ];
    // LTP's test library and lmbench make their scratch files under `/tmp`,
    // which the runner's disk does not have.
    if namespace.lookup("/tmp").is_err() {
        let _ = volume.create_dir("/tmp");
    }
    // LTP's library looks up `nobody` with `getpwnam`, and the runner's disk
    // has no `/etc`: the two accounts every system has.
    if namespace.lookup("/etc").is_err() {
        let _ = volume.create_dir("/etc");
    }
    for (path, text) in [
        (
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/sh\nnobody:x:65534:65534:nobody:/:/bin/false\n",
        ),
        (
            "/etc/group",
            "root:x:0:\nnogroup:x:65534:\nnobody:x:65534:\n",
        ),
    ] {
        if namespace.lookup(path).is_err()
            && let Ok(file) = volume.create_file(path)
        {
            let _ = file.write(0, text.as_bytes());
        }
    }
    if namespace.lookup("/bin/ls").is_ok() {
        return;
    }
    // The target as the volume names it: its root is the disk's.
    let Some(target) = ["/glibc/busybox", "/musl/busybox"]
        .into_iter()
        .find(|path| volume.lookup(path).is_ok())
    else {
        return;
    };
    let _ = volume.create_dir("/bin");
    let linked = APPLETS
        .iter()
        .filter(|name| {
            volume
                .create_symlink(target, &alloc::format!("/bin/{name}"))
                .is_ok()
        })
        .count();
    arch::serial::write_str("protofire: contest: linked ");
    arch::serial::write_u32(linked as u32);
    arch::serial::write_str(" busybox applet(s) into /bin\n");
}

/// Print markers up to the next queued program, then start it.
///
/// Answers whether a program was started.  `false` means the queue is spent
/// and every marker in it, the last group's END included, has been printed.
#[cfg(target_os = "none")]
fn advance() -> bool {
    advance_from(None)
}

/// [`advance`], with a script step that could not start, to start again
/// once before the queue moves past it.
#[cfg(target_os = "none")]
fn advance_from(mut again: Option<ScriptStep>) -> bool {
    loop {
        let next = again
            .take()
            .map(|(shell, script, group)| Step::Script(shell, script, group));
        let next = next.or_else(|| QUEUE.lock().pop_front());
        let mut step = None;
        let path = match next {
            None => return false,
            Some(Step::Marker(line)) => {
                arch::serial::write_program_str(&line);
                continue;
            }
            Some(Step::Program(path)) => {
                *ACTIVE_GROUP.lock() = None;
                (path, None)
            }
            Some(Step::Script(shell, script, group)) => {
                step = Some((shell.clone(), script.clone(), group.clone()));
                *ACTIVE_GROUP.lock() = group;
                (shell, Some(script))
            }
        };
        let (path, script) = path;
        let limit = step_limit_seconds(script.as_deref());
        PROGRAM_LIMIT_US.store(
            program_limit_seconds(script.as_deref()) * 1_000_000,
            core::sync::atomic::Ordering::Release,
        );
        WATCHED.store(0, core::sync::atomic::Ordering::Relaxed);
        let argv = match script {
            None => alloc::vec![path.clone()],
            Some(script) => alloc::vec![
                alloc::format!("./{}", SHELL),
                alloc::string::String::from("sh"),
                script,
            ],
        };
        let mut start = crate::process::linux_start::LinuxStart::with_arguments(argv);
        // Each group's libc keeps its shared libraries in the `lib` beside
        // its programs, not in `/lib`: a dynamic program's interpreter finds
        // them through this, and the group's scripts pass it on.
        if let Some((dir, _)) = path.rsplit_once('/')
            && !dir.is_empty()
        {
            start.envp.push(alloc::format!("LD_LIBRARY_PATH={dir}/lib"));
        }
        match crate::scheduler::spawn_contest_process(&path, &start) {
            Ok(pid) => {
                ACTIVE.store(pid, core::sync::atomic::Ordering::Release);
                crate::scheduler::set_lineage_source(pid);
                DEADLINE_US.store(
                    now_us().map_or(0, |now| now + limit * 1_000_000),
                    core::sync::atomic::Ordering::Release,
                );
                arch::serial::write_str("protofire: contest: started ");
                arch::serial::write_str(&path);
                arch::serial::write_str(" as process ");
                arch::serial::write_u32(pid);
                arch::serial::write_str("\n");
                *ACTIVE_SCRIPT.lock() = step.map(|step| (step, now_us().unwrap_or(0)));
                return true;
            }
            Err(error) => {
                // A program that cannot load is over from the queue's point
                // of view; keep the series moving so one bad ELF cannot
                // strand the rest of the group.  A group script is the whole
                // group, so it is tried once more first.
                let line = alloc::format!(
                    "protofire: contest: could not start {}: {}\n",
                    path,
                    error.as_str()
                );
                if let Some(step) = step
                    && first_retry(&step)
                {
                    arch::serial::write_program_str(&line);
                    again = Some(step);
                } else {
                    arch::serial::write_str(&line);
                }
            }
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
    {
        // A step the deadline stopped never reached its END line, and a
        // group with no END is a group the judge cannot score.
        let timed_out = TIMED_OUT.swap(false, core::sync::atomic::Ordering::AcqRel);
        if timed_out && let Some(group) = ACTIVE_GROUP.lock().take() {
            arch::serial::write_program_str(&group_marker("END", &group));
        }
        let again = retry_early_end(timed_out);
        // What the step left running ends with it.
        crate::scheduler::kill_linux_except(pid, 128 + 9);
        if !advance_from(again) {
            // Nothing left to run, and the last END marker is out.
            sync_volume();
        }
    }
}

/// The active script step again, when it ended too soon to have run its
/// group and has not been started a second time.
///
/// The 2026-12-23 platform run on riscv64 queued busybox-musl after
/// lmbench-glibc and printed nothing for it, not even the START line the
/// script echoes first, then ran lua-musl from the same shell: the step's
/// shell failed to start or ended at once, and the group's 54 points went
/// with it.  A local run in the same order did not repeat it.  A group
/// script takes seconds at the least, so one that ends within
/// [`EARLY_END_US`] of starting is started once more, and the line saying
/// so goes to the program channel, where the platform's log keeps it.
#[cfg(target_os = "none")]
fn retry_early_end(timed_out: bool) -> Option<ScriptStep> {
    let (step, started) = ACTIVE_SCRIPT.lock().take()?;
    let ran = now_us()?.saturating_sub(started);
    if !ends_too_early(ran, timed_out) || !first_retry(&step) {
        return None;
    }
    arch::serial::write_program_str(&alloc::format!(
        "protofire: contest: {} ended {} ms after it started; starting it once more\n",
        step.1,
        ran / 1000
    ));
    Some(step)
}

/// Mark `step` as started a second time, answering whether it had not been.
#[cfg(target_os = "none")]
fn first_retry(step: &ScriptStep) -> bool {
    let key = alloc::format!("{}/{}", step.0, step.1);
    let mut retried = RETRIED.lock();
    if retried.contains(&key) {
        return false;
    }
    retried.push(key);
    true
}

/// How soon after its start a script step's end means its group never ran.
const EARLY_END_US: u64 = 1_000_000;

/// Whether a script step that ran `ran_us` and ended, by its deadline or
/// not, ended too soon to have run its group.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
fn ends_too_early(ran_us: u64, timed_out: bool) -> bool {
    !timed_out && ran_us < EARLY_END_US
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

    let mut steps = alloc::vec::Vec::new();
    let mut scripts = 0u32;
    let mut groups = 0u32;
    for dir in group_roots(namespace) {
        let entries = list_dir(namespace, &dir);
        let script_name = alloc::format!("{}{}", RUNNABLE_GROUP, SCRIPT_SUFFIX);
        let mut runnable = false;
        for entry in &entries {
            if entry.kind == fs::NodeKind::File && entry.name.ends_with(SCRIPT_SUFFIX) {
                scripts += 1;
                runnable |= entry.name == script_name;
            }
        }
        if !runnable {
            continue;
        }
        let script = read_text(namespace, &alloc::format!("{}/{}", dir, script_name));
        let program_dir = alloc::format!("{}/{}", dir, RUNNABLE_GROUP);
        let mut programs = list_programs(namespace, &program_dir);
        let order = read_text(namespace, &alloc::format!("{}/{}", program_dir, RUN_SCRIPT));
        let names = run_all_names(&order);
        keep_listed(&mut programs, &names);
        order_by_names(&mut programs, &names);

        if let Some(refusal) = group_refusal(&script, programs.len()) {
            arch::serial::write_str("protofire: contest: ");
            arch::serial::write_str(&program_dir);
            arch::serial::write_str(" ");
            arch::serial::write_str(refusal);
            arch::serial::write_str("\n");
            continue;
        }
        let group = alloc::string::String::from(group_name(&script).unwrap_or(RUNNABLE_GROUP));

        arch::serial::write_str("protofire: contest: ");
        arch::serial::write_str(&group);
        arch::serial::write_str(": ");
        arch::serial::write_u32(programs.len() as u32);
        arch::serial::write_str(" program(s) queued from ");
        arch::serial::write_str(&program_dir);
        arch::serial::write_str("\n");

        groups += 1;
        steps.push(Step::Marker(group_marker("START", &group)));
        steps.extend(programs.into_iter().map(Step::Program));
        steps.push(Step::Marker(group_marker("END", &group)));
    }
    // The shell groups come after every directory's native group, so a
    // shell that cannot start costs only its own columns.
    let mut available = alloc::vec::Vec::new();
    for dir in group_roots(namespace) {
        let entries = list_dir(namespace, &dir);
        let has = |name: &str| {
            entries
                .iter()
                .any(|entry| entry.kind == fs::NodeKind::File && entry.name == name)
        };
        if !has(SHELL) {
            continue;
        }
        let groups: alloc::vec::Vec<&'static str> = SHELL_GROUPS
            .iter()
            .copied()
            .filter(|group| has(&alloc::format!("{}{}", group, SCRIPT_SUFFIX)))
            .collect();
        available.push((dir, groups));
    }
    for (index, group) in shell_order(&available) {
        let dir = &available[index].0;
        let script = alloc::format!("{}{}", group, SCRIPT_SUFFIX);
        arch::serial::write_str("protofire: contest: ");
        arch::serial::write_str(group);
        arch::serial::write_str(": queued ");
        arch::serial::write_str(dir);
        arch::serial::write_str("/");
        arch::serial::write_str(&script);
        arch::serial::write_str(" under the shell\n");
        groups += 1;
        let text = read_text(namespace, &alloc::format!("{}/{}", dir, script));
        let name = group_name(&text).map(alloc::string::String::from);
        steps.push(Step::Script(
            alloc::format!("{}/{}", dir, SHELL),
            script,
            name,
        ));
    }
    arch::serial::write_str("protofire: contest: listed ");
    arch::serial::write_u32(scripts);
    arch::serial::write_str(" test script(s); ");
    arch::serial::write_u32(groups);
    arch::serial::write_str(" group(s) will run\n");
    QUEUE.lock().extend(steps);
}

/// The order the shell groups run in: each directory's groups in
/// [`SHELL_GROUPS`] order, except that every [`LAST_GROUPS`] entry waits until
/// all directories' other groups have run.
///
/// `available` is each directory with the groups its disk carries; the answer
/// names a directory by its index there.  LTP's step is the longest, and the
/// guest clock reaches its limit while the judge's own clock may not have:
/// queued in the glibc directory's turn, it stood between glibc's groups and
/// every musl group, so a run the judge cut short during LTP lost the musl
/// columns too.  Last, it can only cost its own.
fn shell_order(
    available: &[(alloc::string::String, alloc::vec::Vec<&'static str>)],
) -> alloc::vec::Vec<(usize, &'static str)> {
    let mut order = alloc::vec::Vec::new();
    for last in [false, true] {
        for (index, (_, groups)) in available.iter().enumerate() {
            for group in groups {
                if LAST_GROUPS.contains(group) == last {
                    order.push((index, *group));
                }
            }
        }
    }
    order
}

/// The directories that may hold group scripts: the mount point itself and
/// each directory directly below it (`musl/`, `glibc/`), in listing order.
fn group_roots(namespace: &fs::MountTable) -> alloc::vec::Vec<alloc::string::String> {
    let mut roots = alloc::vec![alloc::string::String::from(CONTEST_PATH)];
    for entry in list_dir(namespace, CONTEST_PATH) {
        if entry.kind == fs::NodeKind::Directory {
            roots.push(alloc::format!("{}/{}", CONTEST_PATH, entry.name));
        }
    }
    roots
}

/// A directory's entries, up to [`MAX_ENTRIES`]; an unreadable one is empty.
fn list_dir(namespace: &fs::MountTable, dir: &str) -> alloc::vec::Vec<fs::DirectoryEntry> {
    let mut entries = alloc::vec::Vec::new();
    for index in 0..MAX_ENTRIES {
        let Ok(entry) = namespace.read_dir(dir, index) else {
            break;
        };
        entries.push(entry);
    }
    entries
}

/// The programs in a group directory, in listing order.
///
/// A program is a regular file at least [`MIN_PROGRAM_BYTES`] long.  Nothing
/// here reads file contents: the entry's own kind and size are enough, and
/// they cost no block buffer.
fn list_programs(namespace: &fs::MountTable, dir: &str) -> alloc::vec::Vec<alloc::string::String> {
    let mut programs = alloc::vec::Vec::new();
    for entry in list_dir(namespace, dir) {
        if entry.kind != fs::NodeKind::File || entry.size < MIN_PROGRAM_BYTES {
            continue;
        }
        if programs.len() == MAX_PROGRAMS {
            break;
        }
        programs.push(alloc::format!("{}/{}", dir, entry.name));
    }
    programs
}

/// A script's text, or empty when it is missing, too large or not UTF-8.
///
/// Read straight through the mount table: the scan runs before the syscall
/// registry is installed, so `syscall::read_file` would answer `NotFound`.
fn read_text(namespace: &fs::MountTable, path: &str) -> alloc::string::String {
    let Ok(node) = namespace.lookup(path) else {
        return alloc::string::String::new();
    };
    let mut bytes = alloc::vec::Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let Ok(count) = node.read(bytes.len() as u64, &mut chunk) else {
            return alloc::string::String::new();
        };
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_SCRIPT_BYTES {
            return alloc::string::String::new();
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    alloc::string::String::from_utf8(bytes).unwrap_or_default()
}

/// Why a candidate group is not queued, or `None` when it is runnable.
///
/// A script that is missing, unreadable, oversized or has no `GROUP START`
/// leaves the group unnamed; falling back to `basic` would print a second
/// marker with the same name and lose both groups.  A group with no program
/// would leave empty START/END markers in the output.  Both are skipped with
/// a diagnostic line that names the directory.
fn group_refusal(script: &str, program_count: usize) -> Option<&'static str> {
    if group_name(script).is_none() {
        return Some("script names no GROUP START; skipped");
    }
    if program_count == 0 {
        return Some("holds no program; skipped");
    }
    None
}

/// The group a `<group>_testcode.sh` names in its own START marker.
///
/// The runner's script echoes `#### OS COMP TEST GROUP START basic-musl ####`
/// and scores the group under that name, so the name is read from there
/// rather than guessed from the file name, which carries no C library.
fn group_name(script: &str) -> Option<&str> {
    const OPEN: &str = "GROUP START ";
    let start = script.find(OPEN)? + OPEN.len();
    let name = script[start..]
        .split(|c: char| c.is_whitespace() || c == '#' || c == '"')
        .next()?;
    (!name.is_empty()).then_some(name)
}

/// A group marker line, the same text the runner's script would echo.
fn group_marker(edge: &str, group: &str) -> alloc::string::String {
    alloc::format!("#### OS COMP TEST GROUP {} {} ####\n", edge, group)
}

/// The program names `run-all.sh` lists in its `tests="..."` word list.
fn run_all_names(script: &str) -> alloc::vec::Vec<&str> {
    const OPEN: &str = "tests=\"";
    let Some(start) = script.find(OPEN).map(|at| at + OPEN.len()) else {
        return alloc::vec::Vec::new();
    };
    let tail = &script[start..];
    let end = tail.find('"').unwrap_or(tail.len());
    tail[..end].split_whitespace().collect()
}

/// Keep only the programs `run-all.sh` names, when it names any.
fn keep_listed(programs: &mut alloc::vec::Vec<alloc::string::String>, names: &[&str]) {
    if names.is_empty() {
        return;
    }
    programs.retain(|path| {
        names
            .iter()
            .any(|name| path.ends_with(&alloc::format!("/{}", name)))
    });
}

/// Put the scanned programs in the order the group's own script runs them.
///
/// Directory enumeration is alphabetical, but the runner's `run-all.sh`
/// names an explicit order, and some points depend on it: `mount` creates
/// `./mnt` that `openat` then opens.  Running alphabetically put `openat`
/// first, so its directory did not exist and it failed before testing
/// anything.  A program the script does not name is not one of its tests
/// (`test_echo` is the `execve` target), so the caller drops it before
/// calling this; without a readable list every scanned ELF stays.
fn order_by_names(elfs: &mut alloc::vec::Vec<alloc::string::String>, names: &[&str]) {
    let mut ordered = alloc::vec::Vec::with_capacity(elfs.len());
    for name in names {
        let candidate = alloc::format!("/{}", name);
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

#[cfg(test)]
mod script_tests {
    use super::group_marker;
    use super::group_name;
    use super::group_refusal;
    use super::order_by_names;
    use super::program_limit_seconds;
    use super::run_all_names;
    use super::step_limit_seconds;
    use alloc::string::String;

    /// The libc tests' group may run longest of the short ones; a lone
    /// program is the basic group's and has the shortest limit.
    #[test]
    fn each_step_has_a_limit_by_its_script() {
        assert_eq!(step_limit_seconds(Some("libctest_testcode.sh")), 900);
        assert_eq!(step_limit_seconds(Some("ltp_testcode.sh")), 2400);
        assert_eq!(step_limit_seconds(Some("busybox_testcode.sh")), 600);
        assert_eq!(step_limit_seconds(Some("cyclictest_testcode.sh")), 900);
        assert_eq!(step_limit_seconds(None), 120);
    }

    /// Only LTP's tests are timed one by one; another script's child is a
    /// runner that may rightly last the whole step.
    #[test]
    fn only_ltp_bounds_each_program() {
        assert_eq!(program_limit_seconds(Some("ltp_testcode.sh")), 5);
        assert_eq!(program_limit_seconds(Some("libctest_testcode.sh")), 0);
        assert_eq!(program_limit_seconds(None), 0);
    }

    /// The runner's own `basic_testcode.sh`, as the glibc tree carries it.
    const BASIC_GLIBC: &str = "./busybox echo \"#### OS COMP TEST GROUP START basic-glibc ####\"\n\
        cd ./basic\n./run-all.sh\ncd ..\n\
        ./busybox echo \"#### OS COMP TEST GROUP END basic-glibc ####\"\n";

    #[test]
    fn the_group_is_named_by_its_script_not_its_file() {
        assert_eq!(group_name(BASIC_GLIBC), Some("basic-glibc"));
        assert_eq!(group_name("echo nothing here"), None);
        assert_eq!(group_name("GROUP START "), None);
    }

    #[test]
    fn a_group_without_a_name_or_programs_is_skipped() {
        assert_eq!(group_refusal(BASIC_GLIBC, 32), None);
        assert_eq!(
            group_refusal("echo nothing here", 32),
            Some("script names no GROUP START; skipped")
        );
        assert_eq!(
            group_refusal(BASIC_GLIBC, 0),
            Some("holds no program; skipped")
        );
    }

    #[test]
    fn a_marker_matches_the_line_the_script_echoes() {
        assert_eq!(
            group_marker("START", "basic-musl"),
            "#### OS COMP TEST GROUP START basic-musl ####\n"
        );
    }

    #[test]
    fn run_all_lists_its_programs_in_order() {
        let script = "#!/bin/sh\n\ntests=\"\nbrk\nchdir\ndup2\ndup\n\"\nfor i in $tests\n";
        assert_eq!(run_all_names(script), ["brk", "chdir", "dup2", "dup"]);
        assert!(run_all_names("no list").is_empty());
    }

    /// The list in `run-all.sh` decides which programs are queued: a file
    /// the script does not name is not one of its tests.
    #[test]
    fn a_script_list_drops_the_programs_it_does_not_name() {
        use super::keep_listed;
        let mut elfs: alloc::vec::Vec<String> = ["/c/b/brk", "/c/b/chdir", "/c/b/test_echo"]
            .into_iter()
            .map(String::from)
            .collect();
        keep_listed(&mut elfs, &["brk", "chdir"]);
        assert_eq!(elfs, ["/c/b/brk", "/c/b/chdir"]);
    }

    /// `dup` must not take `dup2`'s place: the match is on the whole name.
    #[test]
    fn programs_follow_the_script_and_strays_go_last() {
        let mut elfs: alloc::vec::Vec<String> = ["/c/b/dup", "/c/b/dup2", "/c/b/extra", "/c/b/brk"]
            .into_iter()
            .map(String::from)
            .collect();
        order_by_names(&mut elfs, &["brk", "dup2", "dup", "missing"]);
        assert_eq!(elfs, ["/c/b/brk", "/c/b/dup2", "/c/b/dup", "/c/b/extra"]);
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

#[cfg(test)]
mod early_end_tests {
    use super::EARLY_END_US;
    use super::ends_too_early;

    /// A script that ends before a group could have run is started again;
    /// one its deadline stopped, or one that ran, is not.
    #[test]
    fn only_a_script_that_ended_at_once_is_started_again() {
        assert!(ends_too_early(0, false));
        assert!(ends_too_early(EARLY_END_US - 1, false));
        assert!(!ends_too_early(EARLY_END_US, false));
        assert!(!ends_too_early(40_000_000, false));
        assert!(!ends_too_early(0, true));
    }
}

#[cfg(test)]
mod order_tests {
    use super::shell_order;
    use alloc::string::String;
    use alloc::vec;

    /// Both directories' other groups run before either LTP, glibc's first
    /// and in each directory's own order.
    #[test]
    fn ltp_waits_for_every_other_group_of_both_libcs() {
        let available = vec![
            (
                String::from("/contest/glibc"),
                vec!["busybox", "lmbench", "ltp"],
            ),
            (String::from("/contest/musl"), vec!["busybox", "lua", "ltp"]),
        ];
        assert_eq!(
            shell_order(&available),
            vec![
                (0, "busybox"),
                (0, "lmbench"),
                (1, "busybox"),
                (1, "lua"),
                (0, "ltp"),
                (1, "ltp"),
            ]
        );
    }

    /// A disk without LTP keeps the plain order.
    #[test]
    fn a_disk_without_ltp_keeps_each_directory_in_turn() {
        let available = vec![
            (String::from("/contest/glibc"), vec!["busybox", "lua"]),
            (String::from("/contest/musl"), vec!["busybox"]),
        ];
        assert_eq!(
            shell_order(&available),
            vec![(0, "busybox"), (0, "lua"), (1, "busybox")]
        );
    }
}
