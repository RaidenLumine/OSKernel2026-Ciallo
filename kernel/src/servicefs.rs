//! kernel/src/servicefs.rs
//!
//! `/service`: a read-only view of the services this boot installed.
//!
//! ## What it serves
//!
//! | path | content |
//! |---|---|
//! | `/` | one directory per installed service |
//! | `/<name>/` | that service's facts, one file each |
//! | `/<name>/state` | `installed` or `frozen` |
//!
//! ## What the old tree's `/service` had, and why this is smaller
//!
//! The old tree's servicefs rendered a `ServiceRecord`: a state machine
//! (`Pending`/`Running`/`Stopped`/`Failed`), a restart count, an origin, a
//! digest, and the pid the supervisor gave it.  That record exists because the
//! old kernel **supervised** services itself.
//!
//! This tree's supervisor is a ring-3 program (`apps/service_manager`), and the
//! kernel's table holds exactly what the kernel has to hold to route a request:
//! a name and the service behind it.  So the facts a servicefs over this table
//! can render are the two the kernel actually knows -- is it installed, and is
//! the table frozen -- and the rest of a supervision's history belongs to the
//! program that did the supervising.
//!
//! That is a deliberate narrowing rather than an unfinished port: a `state`
//! file that answered "Running" for a service whose supervisor had given up
//! would be the filesystem guessing at something the kernel does not track.
//! The value of this node is that it says what the kernel knows, and nothing
//! more.
//!
//! ## Why the table is injected
//!
//! The filesystem holds two function pointers rather than calling
//! `crate::service::table` directly.  That is not indirection for its own
//! sake: the table is a process-wide `static`, and a test that reached it
//! would be a test that mutates state every other test in the crate shares --
//! the shape `kernel/src/service/table.rs`'s own header says turned its suite
//! into "one test written six times".  With the source injected, a test builds
//! a view over a list it owns and the boot builds one over the live table, and
//! the code in between is the same code.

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
pub const FS_NAME: &str = "servicefs";

/// The device a mount line names for it.
pub const MOUNT_DEVICE: &str = "/dev/protofire-servicefs";

/// Where a view's answers come from: the installed names in installation
/// order, and whether the table is frozen.
///
/// Both are function pointers because both change during a boot -- a service
/// is installed and the table is frozen -- so a view that captured them at
/// construction would be a view of the moment it was built.
pub struct ServiceSource {
    /// The names installed right now.
    pub names: fn() -> Vec<&'static str>,
    /// Whether the table is frozen right now.
    pub frozen: fn() -> bool,
}

/// The source a boot uses: the live table.
fn live_names() -> Vec<&'static str> {
    crate::service::table::names()
        .into_iter()
        .flatten()
        .collect()
}

fn live_frozen() -> bool {
    crate::service::table::is_frozen()
}

/// The boot's source: the kernel's own service table.
pub const LIVE: ServiceSource = ServiceSource {
    names: live_names,
    frozen: live_frozen,
};

/// A file inside one service's directory.
struct StatusVNode {
    frozen: fn() -> bool,
}

impl VNode for StatusVNode {
    fn name(&self) -> &str {
        "state"
    }

    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn size(&self) -> usize {
        self.bytes().len()
    }

    fn read(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let bytes = self.bytes();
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

impl StatusVNode {
    /// The state, computed per read: a table can be frozen after a node was
    /// looked up, so a value captured at lookup is a value that goes stale.
    fn bytes(&self) -> Vec<u8> {
        let text = if (self.frozen)() {
            "frozen\n"
        } else {
            "installed\n"
        };
        text.as_bytes().to_vec()
    }
}

/// One service's directory.
struct ServiceDirVNode {
    name: &'static str,
}

impl VNode for ServiceDirVNode {
    fn name(&self) -> &str {
        self.name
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

/// `/service`, over a source of service names.
pub struct ServiceFs {
    source: ServiceSource,
}

impl ServiceFs {
    /// A view over `source`.  The boot passes [`LIVE`]; a test passes its own.
    pub const fn over(source: ServiceSource) -> Self {
        Self { source }
    }

    /// A view over the kernel's own service table.
    pub const fn new() -> Self {
        Self::over(LIVE)
    }
}

impl Default for ServiceFs {
    fn default() -> Self {
        Self::new()
    }
}

/// The path split into its non-empty segments.
fn segments(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

impl ServiceFs {
    /// The installed names, in installation order.
    fn names(&self) -> Vec<&'static str> {
        (self.source.names)()
    }
}

impl ReadOnlyFileSystem for ServiceFs {
    fn name(&self) -> &str {
        FS_NAME
    }

    fn lookup(&self, path: &str) -> Result<Arc<dyn VNode>> {
        let parts = segments(path);
        match parts.as_slice() {
            [] => Ok(Arc::new(RootVNode)),
            [service] => {
                let name = self
                    .names()
                    .into_iter()
                    .find(|installed| *installed == *service)
                    .ok_or(Error::NotFound)?;
                Ok(Arc::new(ServiceDirVNode { name }))
            }
            [service, "state"] => {
                if !self.names().contains(service) {
                    return Err(Error::NotFound);
                }
                Ok(Arc::new(StatusVNode {
                    frozen: self.source.frozen,
                }))
            }
            _ => Err(Error::NotFound),
        }
    }

    fn read_dir(&self, path: &str, index: usize) -> Result<DirectoryEntry> {
        let parts = segments(path);
        match parts.as_slice() {
            [] => {
                let name = self.names().into_iter().nth(index).ok_or(Error::NotFound)?;
                Ok(DirectoryEntry::new(
                    NodeKind::Directory,
                    0,
                    name.to_string(),
                ))
            }
            [service] => {
                // One service's directory holds one file, and the check that
                // the service exists is what makes a listing of a name that was
                // never installed a `NotFound` rather than a stale answer.
                if !self.names().contains(service) {
                    return Err(Error::NotFound);
                }
                if index != 0 {
                    return Err(Error::NotFound);
                }
                Ok(DirectoryEntry::new(
                    NodeKind::File,
                    0,
                    String::from("state"),
                ))
            }
            _ => Err(Error::InvalidArgument),
        }
    }
}

#[cfg(test)]
mod tests {
    //! `/service` over a list a test owns.
    //!
    //! The source is injected, so these tests never touch the kernel's
    //! process-wide table and need no lock between them: each one builds the
    //! view it is about.

    use super::ServiceFs;
    use super::ServiceSource;
    use fs::NodeKind;
    use fs::ReadOnlyFileSystem;

    fn names_zulu() -> alloc::vec::Vec<&'static str> {
        alloc::vec!["zulu"]
    }

    fn names_two() -> alloc::vec::Vec<&'static str> {
        alloc::vec!["alpha", "zulu"]
    }

    fn names_none() -> alloc::vec::Vec<&'static str> {
        alloc::vec::Vec::new()
    }

    fn not_frozen() -> bool {
        false
    }

    fn frozen() -> bool {
        true
    }

    fn over(names: fn() -> alloc::vec::Vec<&'static str>, frozen: fn() -> bool) -> ServiceFs {
        ServiceFs::over(ServiceSource { names, frozen })
    }

    #[test]
    fn an_empty_table_lists_nothing_and_answers_not_found_for_a_name() {
        let fs = over(names_none, not_frozen);
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/", 0).err(),
            Some(abi::Error::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/anything").err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn an_installed_service_is_a_directory_holding_one_status_file() {
        let fs = over(names_zulu, not_frozen);

        let directory = ReadOnlyFileSystem::lookup(&fs, "/zulu").expect("zulu is a directory");
        assert_eq!(directory.kind(), NodeKind::Directory);

        let entry = ReadOnlyFileSystem::read_dir(&fs, "/zulu", 0).expect("one entry");
        assert_eq!(entry.name, "state");
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/zulu", 1).err(),
            Some(abi::Error::NotFound)
        );

        let state = ReadOnlyFileSystem::lookup(&fs, "/zulu/state").expect("state");
        assert_eq!(state.kind(), NodeKind::File);
        let mut buffer = [0u8; 32];
        let count = state.read(0, &mut buffer).expect("read");
        assert_eq!(&buffer[..count], b"installed\n");
    }

    #[test]
    fn a_frozen_table_says_so_on_every_status_file() {
        let fs = over(names_zulu, frozen);
        let state = ReadOnlyFileSystem::lookup(&fs, "/zulu/state").expect("state");
        let mut buffer = [0u8; 32];
        let count = state.read(0, &mut buffer).expect("read");
        assert_eq!(&buffer[..count], b"frozen\n");
    }

    #[test]
    fn the_listing_holds_every_installed_name_in_order() {
        let fs = over(names_two, not_frozen);
        let first = ReadOnlyFileSystem::read_dir(&fs, "/", 0).expect("first");
        let second = ReadOnlyFileSystem::read_dir(&fs, "/", 1).expect("second");
        assert_eq!(first.name, "alpha");
        assert_eq!(second.name, "zulu");
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/", 2).err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn a_name_that_was_never_installed_is_not_found_at_every_depth() {
        let fs = over(names_zulu, not_frozen);
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/ghost").err(),
            Some(abi::Error::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/ghost/state").err(),
            Some(abi::Error::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::read_dir(&fs, "/ghost", 0).err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn an_unknown_file_under_a_real_service_is_not_found() {
        let fs = over(names_zulu, not_frozen);
        assert_eq!(
            ReadOnlyFileSystem::lookup(&fs, "/zulu/restarts").err(),
            Some(abi::Error::NotFound)
        );
    }

    #[test]
    fn every_mutation_is_refused_by_the_read_only_skeleton() {
        let fs = over(names_zulu, not_frozen);
        assert_eq!(
            fs::FileSystem::create_file(&fs, "/new").err(),
            Some(abi::Error::PermissionDenied)
        );
        assert_eq!(
            fs::FileSystem::remove_path(&fs, "/zulu").err(),
            Some(abi::Error::PermissionDenied)
        );
    }
}
