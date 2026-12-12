//! kernel/src/contest.rs
//!
//! The contest disk: mount the EXT4 image the runner attaches, list its test
//! scripts and programs, print the group markers the runner reads, and record
//! the static ELF programs to run once the scheduler exists.
//!
//! The scan runs during `mount_everything`, before the syscall registry and
//! the scheduler are installed, so it cannot start a program yet: loading an
//! ELF reads a file through the registry and a running task needs a scheduler.
//! What it does here is record the program paths in a static list.
//! `programs::run` takes them after both are installed and starts each as a
//! Linux-ABI task.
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

/// The ELF programs found on the runner's disk, in listing order.
///
/// Filled by [`mount_and_scan`] before the scheduler exists and drained by
/// [`take_programs`] once it does.  A boot with no runner disk leaves this
/// empty, which is the tree's ordinary boot and keeps its gate unchanged.
static PENDING: spin::Mutex<alloc::vec::Vec<alloc::string::String>> =
    spin::Mutex::new(alloc::vec::Vec::new());

/// Take the programs the scan found, leaving the list empty for this boot.
pub fn take_programs() -> alloc::vec::Vec<alloc::string::String> {
    core::mem::take(&mut *PENDING.lock())
}

/// Mount the runner's volume and walk its test scripts and programs.
///
/// A machine with no MMIO virtio disk, or with a disk that is not EXT4, is a
/// normal boot for the tree's own gate.  Every refusal prints a line saying
/// which step it was, so a boot with no output from this module is never read
/// as a boot that scanned successfully.
pub fn mount_and_scan(namespace: &mut fs::MountTable) {
    let Some(transport) = crate::virtio_mmio::find_block() else {
        arch::serial::write_str("protofire: contest: no virtio-mmio block device\n");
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
    for index in 0..MAX_ENTRIES {
        let Ok(entry) = namespace.read_dir(CONTEST_PATH, index) else {
            break;
        };
        if entry.name.ends_with(SCRIPT_SUFFIX) {
            scripts.push(entry.name);
        } else if is_elf(namespace, &entry.name) && elfs.len() < MAX_PROGRAMS {
            elfs.push(entry.name);
        }
    }
    arch::serial::write_str("protofire: contest: listed ");
    arch::serial::write_u32(scripts.len() as u32);
    arch::serial::write_str(" test script(s), ");
    arch::serial::write_u32(elfs.len() as u32);
    arch::serial::write_str(" ELF file(s)\n");

    // Record the programs before printing the markers: a marker announces a
    // group is about to run, and the list is what makes that true later.
    {
        let mut pending = PENDING.lock();
        for name in &elfs {
            pending.push(alloc::format!("{}/{}", CONTEST_PATH, name));
        }
    }

    for script in scripts {
        report_group(&script, elfs.len());
    }
}

/// Whether a root entry starts with the ELF magic, which is what a test
/// program the runner precompiled looks like.  Reading four bytes through the
/// mount also proves the EXT4 read path, not only its directory listing.
fn is_elf(namespace: &fs::MountTable, name: &str) -> bool {
    let path = alloc::format!("{}/{}", CONTEST_PATH, name);
    let Ok(node) = namespace.lookup(&path) else {
        return false;
    };
    let mut magic = [0_u8; 4];
    matches!(node.read(0, &mut magic), Ok(4) if magic == [0x7f, b'E', b'L', b'F'])
}

/// Print one group's markers around the programs that will run for it.
fn report_group(script: &str, programs: usize) {
    let Some(group) = script.strip_suffix(SCRIPT_SUFFIX) else {
        return;
    };
    let start = alloc::format!("#### OS COMP TEST GROUP START {} ####\n", group);
    arch::serial::write_str(&start);
    arch::serial::write_str("protofire: contest: ");
    arch::serial::write_str(group);
    arch::serial::write_str(": ");
    arch::serial::write_u32(programs as u32);
    arch::serial::write_str(" program(s) queued\n");
    let end = alloc::format!("#### OS COMP TEST GROUP END {} ####\n", group);
    arch::serial::write_str(&end);
}
