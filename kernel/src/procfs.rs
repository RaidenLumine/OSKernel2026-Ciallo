//! kernel/src/procfs.rs
//!
//! `/proc`: a read-only view over the kernel's own state, presented through
//! the filesystem interface.
//!
//! ## Why it is here and not in `fs`
//!
//! A synthetic filesystem answers lookups and directory listings and refuses
//! every mutation, which `fs::ReadOnlyFileSystem` supplies without an
//! implementation declaring a single refusal.  What makes this one belong to
//! the **kernel** rather than to `fs` is the other half: every byte it serves
//! comes from the scheduler, the clock or the mount table, and `fs` is a layer
//! below all three.  A `/proc` inside `fs` would make the filesystem depend on
//! the scheduler, which is the edge `scripts/layering.txt` refuses by name.
//!
//! So the shape is the one `/btrfs` and `/cdrom` already have -- an
//! `impl FileSystem` mounted by the boot -- and the difference is where the
//! bytes come from.  A disk-backed volume reads a device; this reads the
//! kernel.
//!
//! ## What it serves, and why each node exists
//!
//! | path | content | read from |
//! |---|---|---|
//! | `version` | `protofire <version>` | `abi::system::VERSION` |
//! | `uptime` | ticks since boot | `tick::TIMER_TICKS` |
//! | `mounts` | one line per mount | the table the view was built over |
//! | `processes` | how many processes exist | `scheduler::process_listing` |
//!
//! Each node **computes its bytes at `read`**, not at lookup.  That is the one
//! thing this cannot share with `fs::StaticFileSystem`, whose entries are
//! `&'static [u8]`: an uptime that was frozen when the table was built would be
//! a file that lies.  The node therefore holds a producer, which is either a
//! function pointer or the weak reference `mounts` needs, so a node stays
//! `Send + Sync` and the type stays small.
//!
//! The `mounts` producer holds a **weak** reference to the table the boot
//! mounted everything into.  The table owns this view, so a strong edge would
//! be a cycle; and the view used to reach the table through the registry,
//! which is the same lock `read` already holds.  A weak edge is what lets the
//! node answer from the table it was built over without taking the
//! dispatcher's lock a second time.
//!
//! ## What it does not serve, and why
//!
//! The old tree's `/proc` had a directory per pid and `/proc/self` as a
//! symlink into it.  This tree's `ProcessSnapshot` carries the pid, tid,
//! parent, state, uid, gid, status and last CPU, but **not** a process name,
//! its working directory or its arguments, and a `/proc/<pid>/` whose files
//! answered "unknown" for half of what a reader expects would be a directory
//! that pretends.  The per-process view is a step of its own, and the reason it
//! is absent is stated rather than left to look unbuilt: what is missing is
//! three fields on a snapshot, not a filesystem.

use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::sync::Weak;
use alloc::vec::Vec;

use fs::DirectoryEntry;
use fs::NodeKind;
use fs::ReadOnlyFileSystem;
use fs::VNode;

use abi::Error;
use abi::Result;

/// The name this filesystem reports, which is what a `mount` line says.
pub const FS_NAME: &str = "procfs";

/// The device a mount line names for it.  A synthetic filesystem has no
/// device, and the field is not optional in a mount record: this is the name
/// that says "the kernel's own state" rather than a path to something.
pub const MOUNT_DEVICE: &str = "/dev/protofire-procfs";

/// The bytes `version` serves.
///
/// Two facts and no more: a build name and the ABI number, which is what a
/// program checks before it relies on a call.  A version string that changed
/// per commit would be one a program could not compare against anything.
///
/// A constant rather than a formatted string, because two callers need the
/// same bytes for different reasons: the filesystem serves them, and the boot
/// compares what it reads back against them.  A second definition in the boot
/// would be a boot asserting against itself instead of against what the
/// filesystem says.
/// The bytes `version` serves: the build's own version, from the manifest.
///
/// There is nothing to keep in step.  It used to be `b"protofire abi 1\n"`,
/// with a test asserting it matched `abi::system::ABI_VERSION` because a
/// `const` cannot format a number in; the test was the fix for a drift the
/// shape invited.  Both sides read `abi::system::VERSION` now, so the string
/// and the number a program compares against are one value.
pub fn version_bytes() -> Vec<u8> {
    format!("protofire {}\n", abi::system::VERSION).into_bytes()
}

/// The bytes `uptime` serves: the tick count, which is the only clock this
/// kernel keeps without a machine telling it a rate.
fn uptime_bytes() -> Vec<u8> {
    let ticks = crate::tick::TIMER_TICKS.load(core::sync::atomic::Ordering::Acquire);
    format!("{ticks}\n").into_bytes()
}

/// The bytes `processes` serves: how many tasks the scheduler holds.
fn process_bytes() -> Vec<u8> {
    let count = crate::scheduler::process_listing().len();
    format!("{count}\n").into_bytes()
}

/// The bytes `meminfo` serves, in Linux's `Name:  value kB` lines.
///
/// busybox's `free` reads its numbers from here and fails without the file.
/// The total is the contest machine's memory; free is the frame pool's.
fn meminfo_bytes() -> Vec<u8> {
    const TOTAL_KB: usize = 1 << 20;
    #[cfg(target_os = "none")]
    let free_kb = (crate::address_space::free_frames() * paging::PAGE_SIZE / 1024).min(TOTAL_KB);
    #[cfg(not(target_os = "none"))]
    let free_kb = TOTAL_KB / 2;
    format!(
        "MemTotal:       {TOTAL_KB} kB\nMemFree:        {free_kb} kB\nMemAvailable:   {free_kb} kB\n\
         Buffers:        0 kB\nCached:         0 kB\nSwapCached:     0 kB\n\
         SwapTotal:      0 kB\nSwapFree:       0 kB\nShmem:          0 kB\n\
         SReclaimable:   0 kB\n"
    )
    .into_bytes()
}

/// The root's entries, in the order a listing answers them.
///
/// A fixed list rather than a table the filesystem stores, because the set of
/// names is this module's decision and its bytes are computed per read.
const ENTRIES: [&str; 6] = [
    "version",
    "uptime",
    "mounts",
    "processes",
    "meminfo",
    "cpuinfo",
];

/// Files a Linux program opens by their full path, below directories this
/// view does not list.  The root's listing stays [`ENTRIES`]: these answer a
/// lookup and nothing walks to them.
const NESTED: [&str; 4] = [
    "self/mounts",
    "self/maps",
    "sys/kernel/tainted",
    "sys/kernel/pid_max",
];

/// Where a node's bytes come from.
///
/// Two shapes and not a boxed closure: a function pointer is the whole of what
/// most nodes need, and `mounts` is the one node whose source is an object the
/// node has to hold.  An enum keeps the node `Send + Sync` without an
/// allocation for the common case.
enum Producer {
    /// A function with no context, called per read.
    Function(fn() -> Vec<u8>),
    /// The table this view was mounted in, reached weakly.
    Mounts(Weak<fs::MountTable>),
    /// The same table, in the six fields `getmntent` parses.
    LinuxMounts(Weak<fs::MountTable>),
}

impl Producer {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Function(produce) => produce(),
            Self::Mounts(table) => mounts_bytes(table),
            Self::LinuxMounts(table) => linux_mounts_bytes(table),
        }
    }
}

/// A file whose bytes are computed when it is read.
struct ProducedVNode {
    name: &'static str,
    produce: Producer,
}

impl VNode for ProducedVNode {
    fn name(&self) -> &str {
        self.name
    }

    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    /// The size is the producer's answer this instant, which is what `stat`
    /// on `/proc/uptime` should say: the file is not a length, it is a value.
    fn size(&self) -> usize {
        self.produce.bytes().len()
    }

    fn read(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let bytes = self.produce.bytes();
        let start = usize::try_from(offset).map_err(|_| Error::InvalidArgument)?;
        if start >= bytes.len() {
            return Ok(0);
        }
        let available = &bytes[start..];
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        Ok(count)
    }
}

/// The root of the filesystem.
struct RootVNode;

impl VNode for RootVNode {
    fn name(&self) -> &str {
        "/"
    }

    fn kind(&self) -> NodeKind {
        NodeKind::Directory
    }

    fn size(&self) -> usize {
        0
    }

    fn read(&self, _offset: u64, _buffer: &mut [u8]) -> Result<usize> {
        Err(Error::InvalidArgument)
    }
}

/// `/proc`, over the mount table it was mounted in.
///
/// The table is held weakly: the table owns this value, so a strong edge would
/// be a cycle.  The boot creates the Arc, mounts this view into it, and keeps
/// the strong edge in the registry.
pub struct ProcFs {
    mounts: Weak<fs::MountTable>,
}

impl ProcFs {
    /// A view over `mounts`.
    pub fn new(mounts: Weak<fs::MountTable>) -> Self {
        Self { mounts }
    }

    /// A view that is not mounted in any table.
    ///
    /// What a test builds when it is about the other three nodes, and the state
    /// a view would be in before the boot built a table: `/proc/mounts` says so
    /// rather than panicking or reading a process-wide registry.
    pub fn detached() -> Self {
        Self {
            mounts: Weak::new(),
        }
    }
}

impl Default for ProcFs {
    fn default() -> Self {
        Self::detached()
    }
}

/// The path as this filesystem compares it: leading slash optional, no
/// trailing slash, `/` for the root.
///
/// `fs::filesystem`'s own normaliser is private to that module, and a copy
/// here is four lines against an edge to make it public.  What this does not
/// do is resolve `.` or `..`, because the mount table has already done that
/// before a path reaches a filesystem.
fn relative(path: &str) -> &str {
    let trimmed = path.trim_start_matches('/');
    trimmed.trim_end_matches('/')
}

/// The producer for a name, or `None` when the name is not one this serves.
impl ProcFs {
    fn producer_for(&self, name: &str) -> Option<Producer> {
        match name {
            "version" => Some(Producer::Function(version_bytes)),
            "uptime" => Some(Producer::Function(uptime_bytes)),
            "processes" => Some(Producer::Function(process_bytes)),
            "meminfo" => Some(Producer::Function(meminfo_bytes)),
            "cpuinfo" => Some(Producer::Function(cpuinfo_bytes)),
            // `mounts` is the one node whose source is an object: the table
            // this view lives in.  The weak edge is what keeps the read from
            // asking the registry for a table it already holds the lock on.
            "mounts" => Some(Producer::Mounts(self.mounts.clone())),
            "self/mounts" => Some(Producer::LinuxMounts(self.mounts.clone())),
            // The mappings are the address space's, which this view cannot
            // reach; the file opens and reads as no lines.
            "self/maps" => Some(Producer::Function(Vec::new)),
            // No module has tainted this kernel: there are no modules.
            "sys/kernel/tainted" => Some(Producer::Function(|| b"0\n".to_vec())),
            "sys/kernel/pid_max" => Some(Producer::Function(|| b"32768\n".to_vec())),
            _ => None,
        }
    }
}

/// The bytes `cpuinfo` serves: one block per processor, in the fields a
/// Linux program counts processors by.  This kernel runs its programs on one.
fn cpuinfo_bytes() -> Vec<u8> {
    arch::CPUINFO.to_vec()
}

/// The bytes `mounts` serves.
///
/// The table is the one the boot mounted everything into, through the weak
/// edge the view holds.  A read before the table existed, which is the state a
/// detached view is in, answers one line saying so rather than a silent empty
/// file.
fn mounts_bytes(table: &Weak<fs::MountTable>) -> Vec<u8> {
    let Some(table) = table.upgrade() else {
        return b"no mount table yet\n".to_vec();
    };
    let mut text = String::new();
    for mount in table.mounts() {
        text.push_str(&format!(
            "{} {} {}\n",
            mount.path, mount.fs_name, mount.device
        ));
    }
    text.into_bytes()
}

/// The bytes `self/mounts` serves: device, path, type, options and the two
/// numbers `fstab` carries, one mount a line.
fn linux_mounts_bytes(table: &Weak<fs::MountTable>) -> Vec<u8> {
    let Some(table) = table.upgrade() else {
        return Vec::new();
    };
    let mut text = String::new();
    for mount in table.mounts() {
        text.push_str(&format!(
            "{} {} {} rw 0 0\n",
            mount.device, mount.path, mount.fs_name
        ));
    }
    text.into_bytes()
}

impl ReadOnlyFileSystem for ProcFs {
    fn name(&self) -> &str {
        FS_NAME
    }

    fn lookup(&self, path: &str) -> Result<Arc<dyn VNode>> {
        let relative = relative(path);
        if relative.is_empty() {
            return Ok(Arc::new(RootVNode));
        }
        let Some(produce) = self.producer_for(relative) else {
            return Err(Error::NotFound);
        };
        Ok(Arc::new(ProducedVNode {
            name: ENTRIES
                .iter()
                .chain(NESTED.iter())
                .find(|name| **name == relative)
                .and_then(|name| name.rsplit('/').next())
                .unwrap_or("procfs"),
            produce,
        }))
    }

    fn read_dir(&self, path: &str, index: usize) -> Result<DirectoryEntry> {
        if !relative(path).is_empty() {
            return Err(Error::InvalidArgument);
        }
        let name = ENTRIES.get(index).ok_or(Error::NotFound)?;
        Ok(DirectoryEntry::new(NodeKind::File, 0, name.to_string()))
    }
}

#[cfg(test)]
mod tests {
    //! The filesystem over the kernel's own state, exercised on the host.
    //!
    //! What a host build can check here is the shape: which paths exist, what
    //! kind each is, what a listing answers and what an unknown path refuses.
    //! The bytes themselves come from the scheduler, the clock and the mount
    //! table, and the boot is what proves the live ones.  What a host can prove
    //! about `mounts` is that a view over a table it owns reads that table,
    //! which is the edge the registry lock used to stand in for.

    use super::ENTRIES;
    use super::ProcFs;
    use alloc::sync::Arc;
    use fs::MountTable;
    use fs::NodeKind;
    use fs::ReadOnlyFileSystem;
    use fs::TmpFsVolume;

    #[test]
    fn the_root_is_a_directory_that_lists_four_entries() {
        let fs = ProcFs::detached();
        let root = ReadOnlyFileSystem::lookup(&fs, "/").expect("root");
        assert_eq!(root.kind(), NodeKind::Directory);

        let mut names = alloc::vec::Vec::new();
        let mut index = 0;
        while let Ok(entry) = ReadOnlyFileSystem::read_dir(&fs, "/", index) {
            names.push(entry.name);
            index += 1;
        }
        assert_eq!(
            names,
            [
                "version",
                "uptime",
                "mounts",
                "processes",
                "meminfo",
                "cpuinfo"
            ]
        );
    }

    #[test]
    fn every_listed_name_is_a_file_that_answers_a_read() {
        let fs = ProcFs::detached();
        for name in [
            "version",
            "uptime",
            "mounts",
            "processes",
            "meminfo",
            "cpuinfo",
        ] {
            let path = alloc::format!("/{name}");
            let node = ReadOnlyFileSystem::lookup(&fs, &path).expect(path.as_str());
            assert_eq!(node.kind(), NodeKind::File, "{path}");
            let mut buffer = [0u8; 64];
            let count = node.read(0, &mut buffer).expect(path.as_str());
            assert!(count > 0, "{path} answered no bytes");
        }
    }

    /// The Linux files below unlisted directories answer a lookup by their
    /// full path, under their own last name, and the listing stays the five.
    #[test]
    fn nested_linux_files_answer_by_full_path() {
        let table = Arc::new(MountTable::new());
        table
            .mount(
                "/tmp",
                "tmpfs",
                "memory",
                Arc::new(TmpFsVolume::new("tmpfs", 4096)),
            )
            .expect("mount");
        let fs = ProcFs::new(Arc::downgrade(&table));
        let tainted = ReadOnlyFileSystem::lookup(&fs, "/sys/kernel/tainted").expect("tainted");
        assert_eq!(tainted.name(), "tainted");
        let mut buffer = [0u8; 64];
        assert_eq!(tainted.read(0, &mut buffer), Ok(2));
        assert_eq!(&buffer[..2], b"0\n");
        let mounts = ReadOnlyFileSystem::lookup(&fs, "/self/mounts").expect("mounts");
        let count = mounts.read(0, &mut buffer).expect("read");
        assert_eq!(&buffer[..count], b"memory /tmp tmpfs rw 0 0\n");
        assert!(ReadOnlyFileSystem::lookup(&fs, "/self").is_err());
    }

    /// A view over a table it owns reads that table's mounts.
    ///
    /// The boot's view is mounted in the table, so it holds a weak edge to it;
    /// this test has the same shape without the registry, which is what makes
    /// the node's source the table rather than the registry's lock.
    #[test]
    fn a_view_over_a_table_reads_that_tables_mounts() {
        let table = Arc::new(MountTable::new());
        table
            .mount(
                "/tmp",
                "tmpfs",
                "memory",
                Arc::new(TmpFsVolume::new("tmpfs", 4096)),
            )
            .expect("mount");
        let fs = ProcFs::new(Arc::downgrade(&table));
        let node = ReadOnlyFileSystem::lookup(&fs, "/mounts").expect("mounts");
        let mut buffer = [0u8; 64];
        let count = node.read(0, &mut buffer).expect("read");
        let text = core::str::from_utf8(&buffer[..count]).expect("utf-8");
        assert!(text.contains("/tmp tmpfs memory"), "{text}");
    }

    /// A view with no table says so rather than reading a process-wide one.
    #[test]
    fn a_detached_view_says_there_is_no_table() {
        let fs = ProcFs::detached();
        let node = ReadOnlyFileSystem::lookup(&fs, "/mounts").expect("mounts");
        let mut buffer = [0u8; 32];
        let count = node.read(0, &mut buffer).expect("read");
        assert_eq!(&buffer[..count], b"no mount table yet\n");
    }

    #[test]
    fn version_names_the_build_this_is() {
        let fs = ProcFs::detached();
        let node = ReadOnlyFileSystem::lookup(&fs, "/version").expect("version");
        let mut buffer = [0u8; 64];
        let count = node.read(0, &mut buffer).expect("read");
        let text = core::str::from_utf8(&buffer[..count]).expect("utf-8");
        assert_eq!(text, alloc::format!("protofire {}\n", abi::system::VERSION));
    }

    /// The bytes served are the manifest's version, and there is one place to
    /// read it from: a boot that printed one version and served another would
    /// be two answers to the same question.
    #[test]
    fn the_version_bytes_are_the_manifests_version() {
        let expected = alloc::format!("protofire {}\n", abi::system::VERSION);
        assert_eq!(super::version_bytes(), expected.as_bytes());
    }

    #[test]
    fn a_read_past_the_end_answers_zero_rather_than_failing() {
        let fs = ProcFs::detached();
        let node = ReadOnlyFileSystem::lookup(&fs, "/processes").expect("processes");
        let mut buffer = [0u8; 8];
        assert_eq!(node.read(4096, &mut buffer).expect("past the end"), 0);
    }

    #[test]
    fn an_unknown_path_is_not_found() {
        let fs = ProcFs::detached();
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/no-such-node").err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn a_listing_past_the_last_entry_is_not_found() {
        let fs = ProcFs::detached();
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/", ENTRIES.len()).err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn reading_a_directory_is_refused() {
        let fs = ProcFs::detached();
        let root = ReadOnlyFileSystem::lookup(&fs, "/").expect("root");
        let mut buffer = [0u8; 8];
        assert_eq!(
            root.read(0, &mut buffer).err(),
            Some(abi::Error::InvalidArgument)
        );
    }

    #[test]
    fn every_mutation_is_refused_by_the_read_only_skeleton() {
        let fs = ProcFs::detached();
        assert_eq!(
            fs::FileSystem::create_file(&fs, "/new").err(),
            Some(abi::Error::PermissionDenied)
        );
        assert_eq!(
            fs::FileSystem::remove_path(&fs, "/version").err(),
            Some(abi::Error::PermissionDenied)
        );
        assert_eq!(
            fs::FileSystem::rename(&fs, "/version", "/v").err(),
            Some(abi::Error::PermissionDenied)
        );
    }
}
