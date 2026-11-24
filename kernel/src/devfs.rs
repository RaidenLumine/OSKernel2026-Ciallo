//! kernel/src/devfs.rs
//!
//! `/dev`: a read-only view of the block devices this boot found.
//!
//! ## What it serves
//!
//! | path | content |
//! |---|---|
//! | `/` | one directory per recorded device |
//! | `/<name>/` | that device's facts, one file each |
//! | `/<name>/size` | bytes, `block_size * block_count` |
//! | `/<name>/block-size` | bytes per block |
//! | `/<name>/blocks` | how many blocks |
//! | `/<name>/mode` | `read-only` or `writable` |
//!
//! ## What the old tree's `/dev` had, and why this is smaller
//!
//! The old devfs served two kinds of node: **openable** devices -- `console`,
//! `null`, `serial0` -- whose `read` and `write` dispatched into the kernel,
//! and probe-found devices as directories of facts.  The first kind needs a
//! device model this tree does not have: a `VNode` here is bytes in an
//! address space, and nothing turns one into a character device with a
//! dispatch table.  Opening `/dev/console` and writing to it would be a call
//! into a mechanism that has not been built, and a node that answered
//! `PermissionDenied` to every write would be a device a program could see and
//! not use.
//!
//! So this is the second kind only: the facts the boot recorded about each
//! block device, which is what `ListBlockDevices` already answers as a call.
//! A filesystem over those facts is not the same mechanism the old tree had --
//! it is the read-only half of it, and the openable half is a step that needs
//! a device model first.  Naming that here is the point: a reader comparing
//! this to the old tree should see which half is present.
//!
//! ## Why the list is injected
//!
//! The device list is a process-wide `static`, and a test that reached it
//! would share state with every other test in the crate.  The view takes a
//! function pointer instead, so a test builds one over a list it owns and the
//! boot builds one over the live registry, and the code in between is the same
//! code.  The same reason `servicefs` holds its source.

use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;

use fs::DirectoryEntry;
use fs::NodeKind;
use fs::ReadOnlyFileSystem;
use fs::VNode;

use abi::Error;
use abi::Result;

/// The name this filesystem reports in a mount line.
pub const FS_NAME: &str = "devfs";

/// The device a mount line names for it.
pub const MOUNT_DEVICE: &str = "/dev/protofire-devfs";

/// One device, as this filesystem needs it: a name and three numbers.
///
/// A local type rather than `block_devices::ListedDevice`, because that one's
/// name is a fixed byte array and this one's is a `&'static str`: the view
/// lives inside the kernel and can borrow the name it already has, where the
/// ABI's record is a wire shape with a length limit.  Converting between them
/// is the boot's one-line job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The name the device answers to, which is what a program matches on.
    pub name: String,
    /// Bytes per block.
    pub block_size: u64,
    /// How many blocks it has.
    pub block_count: u64,
    /// Whether the device's driver was told it may not be written.
    pub read_only: bool,
}

/// Where a view's device list comes from.
///
/// A function pointer because the boot records devices after the filesystem
/// could have been built, so a list captured at construction would be the
/// list of the moment it was made -- and at boot that moment is empty.
pub struct DeviceSource {
    /// The devices recorded right now, in the order they were found.
    pub devices: fn() -> Vec<Device>,
}

/// The source a boot uses: the block device registry it filled.
fn live_devices() -> Vec<Device> {
    let count = crate::block_devices::count();
    let mut devices = Vec::with_capacity(count);
    for index in 0..count {
        let Some(recorded) = crate::block_devices::get(index) else {
            continue;
        };
        // The registry's name is a byte array with a NUL; the view's is owned.
        // A name that does not read as text is skipped: a device a program
        // cannot name is one a directory entry cannot list either.
        let name = recorded.name();
        if name.is_empty() {
            continue;
        }
        devices.push(Device {
            name: name.to_string(),
            block_size: recorded.block_size,
            block_count: recorded.block_count,
            read_only: recorded.read_only,
        });
    }
    devices
}

/// The boot's source: the block devices the boot recorded.
pub const LIVE: DeviceSource = DeviceSource {
    devices: live_devices,
};

/// One fact-file inside a device's directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fact {
    Size,
    BlockSize,
    Blocks,
    Mode,
}

impl Fact {
    /// The file name, which is also what a lookup matches.
    fn name(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::BlockSize => "block-size",
            Self::Blocks => "blocks",
            Self::Mode => "mode",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "size" => Some(Self::Size),
            "block-size" => Some(Self::BlockSize),
            "blocks" => Some(Self::Blocks),
            "mode" => Some(Self::Mode),
            _ => None,
        }
    }

    /// The bytes this fact answers for `device`.
    fn bytes(self, device: &Device) -> Vec<u8> {
        let text = match self {
            Self::Size => format!("{}\n", device.block_size * device.block_count),
            Self::BlockSize => format!("{}\n", device.block_size),
            Self::Blocks => format!("{}\n", device.block_count),
            Self::Mode => {
                let mode = if device.read_only {
                    "read-only"
                } else {
                    "writable"
                };
                format!("{mode}\n")
            }
        };
        text.into_bytes()
    }
}

/// The facts in the order a listing answers them.
const FACTS: [Fact; 4] = [Fact::Size, Fact::BlockSize, Fact::Blocks, Fact::Mode];

/// A fact file.
struct FactVNode {
    name: String,
    fact: Fact,
    device: Device,
}

impl VNode for FactVNode {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn size(&self) -> usize {
        self.fact.bytes(&self.device).len()
    }

    fn read(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let bytes = self.fact.bytes(&self.device);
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

/// One device's directory.
struct DeviceDirVNode {
    name: String,
}

impl VNode for DeviceDirVNode {
    fn name(&self) -> &str {
        &self.name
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

/// The root.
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

/// `/dev`, over a source of block devices.
pub struct DevFs {
    source: DeviceSource,
}

impl DevFs {
    /// A view over `source`.  The boot passes [`LIVE`]; a test passes its own.
    pub const fn over(source: DeviceSource) -> Self {
        Self { source }
    }

    /// A view over the devices the boot recorded.
    pub const fn new() -> Self {
        Self::over(LIVE)
    }
}

impl Default for DevFs {
    fn default() -> Self {
        Self::new()
    }
}

/// The path split into its non-empty segments.
fn segments(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

impl DevFs {
    fn devices(&self) -> Vec<Device> {
        (self.source.devices)()
    }

    /// The device called `name`, if one was recorded under it.
    fn device(&self, name: &str) -> Option<Device> {
        self.devices()
            .into_iter()
            .find(|device| device.name == name)
    }
}

impl ReadOnlyFileSystem for DevFs {
    fn name(&self) -> &str {
        FS_NAME
    }

    fn lookup(&self, path: &str) -> Result<Arc<dyn VNode>> {
        let parts = segments(path);
        match parts.as_slice() {
            [] => Ok(Arc::new(RootVNode)),
            [device] => {
                let found = self.device(device).ok_or(Error::NotFound)?;
                Ok(Arc::new(DeviceDirVNode {
                    name: found.name.clone(),
                }))
            }
            [device, file] => {
                let found = self.device(device).ok_or(Error::NotFound)?;
                let fact = Fact::parse(file).ok_or(Error::NotFound)?;
                Ok(Arc::new(FactVNode {
                    name: fact.name().to_string(),
                    fact,
                    device: found,
                }))
            }
            _ => Err(Error::NotFound),
        }
    }

    fn read_dir(&self, path: &str, index: usize) -> Result<DirectoryEntry> {
        let parts = segments(path);
        match parts.as_slice() {
            [] => {
                let device = self
                    .devices()
                    .into_iter()
                    .nth(index)
                    .ok_or(Error::NotFound)?;
                Ok(DirectoryEntry::new(
                    NodeKind::Directory,
                    0,
                    device.name.to_string(),
                ))
            }
            [device] => {
                let found = self.device(device).ok_or(Error::NotFound)?;
                let fact = FACTS.get(index).ok_or(Error::NotFound)?;
                let size = fact.bytes(&found).len();
                Ok(DirectoryEntry::new(
                    NodeKind::File,
                    size,
                    fact.name().to_string(),
                ))
            }
            _ => Err(Error::InvalidArgument),
        }
    }
}

#[cfg(test)]
mod tests {
    //! `/dev` over a list a test owns, so no test touches the boot's registry.

    use super::DevFs;
    use super::Device;
    use super::DeviceSource;
    use alloc::string::String;
    use fs::NodeKind;
    use fs::ReadOnlyFileSystem;
    use fs::VNode;

    fn disk() -> Device {
        Device {
            name: String::from("nvme0n1"),
            block_size: 512,
            block_count: 1024,
            read_only: false,
        }
    }

    fn cdrom() -> Device {
        Device {
            name: String::from("bootdisc"),
            block_size: 2048,
            block_count: 64,
            read_only: true,
        }
    }

    fn one() -> alloc::vec::Vec<Device> {
        alloc::vec![disk()]
    }

    fn two() -> alloc::vec::Vec<Device> {
        alloc::vec![disk(), cdrom()]
    }

    fn none() -> alloc::vec::Vec<Device> {
        alloc::vec::Vec::new()
    }

    fn over(devices: fn() -> alloc::vec::Vec<Device>) -> DevFs {
        DevFs::over(DeviceSource { devices })
    }

    fn read_text(node: &alloc::sync::Arc<dyn VNode>) -> alloc::string::String {
        let mut buffer = [0u8; 64];
        let count = node.read(0, &mut buffer).expect("read");
        alloc::string::String::from(core::str::from_utf8(&buffer[..count]).expect("utf-8"))
    }

    #[test]
    fn an_empty_registry_lists_nothing() {
        let fs = over(none);
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/", 0).err(),
            Some(abi::Error::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/nvme0n1").err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn a_device_is_a_directory_of_four_facts_in_order() {
        let fs = over(one);
        let directory = ReadOnlyFileSystem::lookup(&fs, "/nvme0n1").expect("device");
        assert_eq!(directory.kind(), NodeKind::Directory);

        let mut names = alloc::vec::Vec::new();
        let mut index = 0;
        while let Ok(entry) = ReadOnlyFileSystem::read_dir(&fs, "/nvme0n1", index) {
            names.push(entry.name);
            index += 1;
        }
        assert_eq!(names, ["size", "block-size", "blocks", "mode"]);
    }

    #[test]
    fn every_fact_answers_the_number_it_names() {
        let fs = over(one);
        let size = ReadOnlyFileSystem::lookup(&fs, "/nvme0n1/size").expect("size");
        assert_eq!(read_text(&size), "524288\n");
        let block_size =
            ReadOnlyFileSystem::lookup(&fs, "/nvme0n1/block-size").expect("block-size");
        assert_eq!(read_text(&block_size), "512\n");
        let blocks = ReadOnlyFileSystem::lookup(&fs, "/nvme0n1/blocks").expect("blocks");
        assert_eq!(read_text(&blocks), "1024\n");
        let mode = ReadOnlyFileSystem::lookup(&fs, "/nvme0n1/mode").expect("mode");
        assert_eq!(read_text(&mode), "writable\n");
    }

    #[test]
    fn a_read_only_device_says_read_only() {
        let fs = over(two);
        let mode = ReadOnlyFileSystem::lookup(&fs, "/bootdisc/mode").expect("mode");
        assert_eq!(read_text(&mode), "read-only\n");
    }

    #[test]
    fn the_listing_names_every_device_in_the_order_found() {
        let fs = over(two);
        let first = ReadOnlyFileSystem::read_dir(&fs, "/", 0).expect("first");
        let second = ReadOnlyFileSystem::read_dir(&fs, "/", 1).expect("second");
        assert_eq!(first.name, "nvme0n1");
        assert_eq!(second.name, "bootdisc");
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/", 2).err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn an_unknown_device_or_fact_is_not_found() {
        let fs = over(one);
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/ghost").err(),
            Some(abi::Error::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/nvme0n1/serial").err(),
            Some(abi::Error::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/ghost", 0).err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn every_mutation_is_refused_by_the_read_only_skeleton() {
        let fs = over(one);
        assert_eq!(
            fs::FileSystem::create_file(&fs, "/new").err(),
            Some(abi::Error::PermissionDenied)
        );
        assert_eq!(
            fs::FileSystem::remove_path(&fs, "/nvme0n1").err(),
            Some(abi::Error::PermissionDenied)
        );
    }
}
