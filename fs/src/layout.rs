//! fs/src/layout.rs
//!
//! The seven subtrees a machine's namespace is made of, and what each one is.
//!
//! ## Why this is a type and not a table in the boot
//!
//! A namespace layout is a **policy about paths**, and a policy that lives in
//! the boot is one every second caller copies.  The old tree had the same
//! reasoning and the same shape: `StorageZone` in its filesystem crate named
//! the three disk zones, their mount flags and their case-sensitivity, and the
//! boot mounted them by asking.
//!
//! This is that type grown to the seven subtrees this tree's namespace is
//! meant to have.  Three of them are disk zones (a read-only `/system`, a
//! writable `/apps`, a persistent `/data`), one is memory (`/tmp`), and three
//! are views the kernel serves (`/dev`, `/proc`, `/service`).
//!
//! ## What a zone is not
//!
//! It is not where the bytes come from.  `Zone::System` says "the machine runs
//! code from here and nothing writes it"; whether those bytes are a PyroFS
//! volume, a second partition, or a directory in the boot volume is the
//! boot's arrangement and can change without this type changing.  That
//! separation is why this landed before the disk was repartitioned: the
//! *semantics* are settled, and the storage behind them is not.
//!
//! It is also not a permission.  [`Zone::flags`] is what the **mount** claims,
//! and `security`'s policy decides who may do what.  The old tree's argument
//! for the split is still the argument: `/apps` is writable at the mount
//! because installing is writing it, and a guest is refused by the zone's
//! descriptor rather than by the flag.

use crate::mount::MountFlags;

/// One subtree of the namespace, as this kernel means it.
///
/// The order is the order a reader should meet them: the three disk zones,
/// then the scratch volume, then the three views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Zone {
    /// The read-only system area: the code the machine is running.
    System,
    /// The writable application area: what an install writes.
    Apps,
    /// The persistent user area: what survives a reboot and a system update.
    Data,
    /// Scratch space, memory-backed, emptied by a reboot.
    Temp,
    /// Device nodes and the state of the devices behind them.
    Dev,
    /// Process and kernel state.
    Proc,
    /// The local service declarations and the service registry.
    Service,
}

/// Every zone, in the order above.
pub const ALL: [Zone; 7] = [
    Zone::System,
    Zone::Apps,
    Zone::Data,
    Zone::Temp,
    Zone::Dev,
    Zone::Proc,
    Zone::Service,
];

impl Zone {
    /// Where this zone is mounted.
    ///
    /// The three views keep the names a reader of Linux expects, and the
    /// directory a *piece* of a view lives at is not a zone: the removable
    /// media a stick is mounted into sits at `/dev/media`, which is inside
    /// `Zone::Dev` because a stick is a device and where it is mounted is a
    /// fact about the device rather than a subtree of its own.
    pub const fn root(self) -> &'static str {
        match self {
            Self::System => "/system",
            Self::Apps => "/apps",
            Self::Data => "/data",
            Self::Temp => "/tmp",
            Self::Dev => "/dev",
            Self::Proc => "/proc",
            Self::Service => "/service",
        }
    }

    /// What the mount at [`root`](Self::root) claims about itself.
    ///
    /// The two answers that matter are `/system`'s and `/apps`'s, and they are
    /// the old tree's:
    ///
    /// * `/system` is read-only **and** executable, because the machine runs
    ///   the code there and cannot change it.  An update replaces a whole
    ///   system volume rather than a file inside this one.
    /// * `/apps` is executable and **not** read-only, because installing is
    ///   writing it.  A read-only mount would refuse the installer along with
    ///   everyone else, and the only bypass for one is a recovery token, which
    ///   is narrower than an install.
    ///
    /// `/data` is user data and nothing else: not executable, because a
    /// machine that ran a program from its own data area would be running the
    /// thing an attacker writes first.
    ///
    /// The three views claim `NONE`.  They refuse writes by being read-only
    /// filesystems, which is a property of what they are rather than of how
    /// they are mounted: `fs::ReadOnlyFileSystem` supplies every refusal, so a
    /// view has nowhere to declare a mutation, let alone forget to refuse one.
    pub const fn flags(self) -> MountFlags {
        match self {
            // Read-only **and** executable: the machine runs this code and
            // cannot change it.  The two are one answer, not a choice between
            // them, which the test below asserts in both directions.
            Self::System => MountFlags::READ_ONLY.union(MountFlags::EXECUTABLE),
            Self::Apps => MountFlags::EXECUTABLE,
            Self::Data => MountFlags::USER_DATA,
            Self::Temp => MountFlags::USER_DATA,
            Self::Dev | Self::Proc | Self::Service => MountFlags::NONE,
        }
    }

    /// Whether names in this zone are compared case-sensitively.
    ///
    /// The system and app areas are, because they hold files whose names were
    /// chosen by a program's author and a case-insensitive comparison would
    /// let `Shell` and `shell` be one name.  The data area is not, because it
    /// holds names a person typed, and a person on a machine with one user
    /// does not expect `/data/users/raiden/Notes.txt` and `notes.txt` to be
    /// two files.
    ///
    /// This is the old tree's answer, kept because it is a decision about who
    /// names what rather than a fact about any format.
    pub const fn case_sensitive(self) -> bool {
        match self {
            Self::System | Self::Apps => true,
            Self::Data => false,
            // The rest hold no volume this kernel gives a case rule to.
            Self::Temp | Self::Dev | Self::Proc | Self::Service => true,
        }
    }

    /// Whether this zone is a filesystem a program can run code from.
    ///
    /// A separate question from [`flags`](Self::flags), which says what the
    /// mount claims: this is the predicate a loader asks, and it is here so
    /// that the two cannot drift into disagreeing about `/apps`.
    pub const fn is_executable(self) -> bool {
        matches!(self, Self::System | Self::Apps)
    }

    /// Whether a write to `path` is refused by the layout alone.
    ///
    /// ## Why this is a function and not a clause in the kernel
    ///
    /// The answer is a property of the **path**, which is this crate's to
    /// state and a host test's to check.  The kernel's check asks this and
    /// then the mount's flags, and having the two as separate answers is what
    /// makes each testable on its own: a kernel-only check can only be
    /// exercised by booting, and a boot exercises whichever of the two
    /// refuses first, which is how a check that did nothing can pass.
    ///
    /// Measured: with this deleted from the kernel's write path the boot still
    /// refused the create, because the security policy refused it too, so the
    /// boot alone could not tell the two apart.  This function is the half the
    /// host can tell apart.
    pub fn refuses_write(path: &str) -> bool {
        Zone::for_path(path).is_some_and(|zone| zone.flags().is_read_only())
    }

    /// The zone whose root owns `path`, or `None` for a path outside all seven.
    ///
    /// ## Why this is a path question and not a mount question
    ///
    /// A mount's flags say what the **volume** is; this says what the **path**
    /// is.  They are different when a zone is a directory in a volume mounted
    /// elsewhere: with `/system` absent as a mount, the volume that answers
    /// for `/system/bin/init` is still the boot volume at `/`, whose flags
    /// claim nothing, and the path is still the read-only system area.
    ///
    /// That is the whole reason this function exists.  A check that asked only
    /// the mount would leave `/system` writable on every machine this tree
    /// boots, because no machine has a second partition to mount there yet.
    ///
    /// The match is on **components**, not bytes: a zone at `/data` owns
    /// `/data/file` and does not own `/database`, which a prefix comparison
    /// would have claimed.
    pub fn for_path(path: &str) -> Option<Self> {
        let path = if path.is_empty() { "/" } else { path };
        for zone in ALL {
            if path == zone.root() {
                return Some(zone);
            }
            if let Some(rest) = path.strip_prefix(zone.root())
                && rest.starts_with('/')
            {
                return Some(zone);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::ALL;
    use super::Zone;
    use crate::mount::MountFlags;

    /// The zone roots are seven distinct absolute paths, each one component.
    ///
    /// A zone is a **subtree**, so a root that were `/dev/media` would be a
    /// second claim on a path inside another zone's.  The removable media a
    /// stick is mounted into is `/dev/media/<n>`, and it is deliberately not a
    /// zone: the stick is a device, and where it is mounted is a fact about
    /// the device.
    #[test]
    fn every_zone_is_one_root_of_its_own() {
        for (index, zone) in ALL.iter().enumerate() {
            let root = zone.root();
            assert!(root.starts_with('/'), "{root}");
            assert_eq!(
                root.matches('/').count(),
                1,
                "{root} is a subtree, not a path inside one"
            );
            for other in ALL.iter().skip(index + 1) {
                assert_ne!(root, other.root(), "two zones claim one root");
            }
        }
    }

    /// `/system` is the only mount closed to writes, and `/apps` is executable.
    ///
    /// The two are the whole point of having flags at all: a `/system` that
    /// were writable is a machine whose running code can be changed, and an
    /// `/apps` that were read-only is a machine nobody can install into.  The
    /// test asserts both directions so that "make `/system` writable" and
    /// "make `/apps` read-only" are each a failure rather than a change nobody
    /// noticed.
    #[test]
    fn system_is_closed_and_apps_is_executable() {
        assert!(Zone::System.flags().is_read_only());
        assert!(!Zone::Apps.flags().is_read_only());
        assert!(!Zone::Data.flags().is_read_only());

        assert!(Zone::System.flags().is_executable());
        assert!(Zone::Apps.flags().is_executable());
        assert!(
            !Zone::Data.flags().is_executable(),
            "a program does not run from the user's own area"
        );

        for zone in ALL {
            assert_eq!(
                zone.flags().is_read_only(),
                zone == Zone::System,
                "{zone:?} is read-only exactly when it is the system zone"
            );
        }
    }

    /// A zone's flags are exactly the bits it means, and nothing else.
    ///
    /// `MountFlags::from_bits` refuses a bit the tree does not define, so a
    /// zone whose flags had a stray bit would be a mount no caller could
    /// reconstruct.  This is the round trip that says the two agree.
    #[test]
    fn every_zones_flags_round_trip() {
        for zone in ALL {
            let flags = zone.flags();
            assert_eq!(
                MountFlags::from_bits(flags.bits()),
                Some(flags),
                "{zone:?} has a bit the tree does not define"
            );
        }
    }

    /// The case rule is the old tree's: the areas a program's author names are
    /// sensitive, the one a person names is not.
    #[test]
    fn the_case_rule_follows_who_names_the_files() {
        assert!(Zone::System.case_sensitive());
        assert!(Zone::Apps.case_sensitive());
        assert!(
            !Zone::Data.case_sensitive(),
            "a person's own file names are not two files for two spellings"
        );
    }
}

/// Tests for the path-to-zone match, which is the function a write check uses.
#[cfg(test)]
mod path_tests {
    use super::Zone;

    /// A zone owns its root and everything under it, and nothing that merely
    /// shares its first characters.
    ///
    /// The `/database` case is the one a byte-prefix comparison gets wrong, and
    /// it is not hypothetical: a machine whose user data is at `/data` would
    /// have `/database` counted as the user's area, so a write there would be
    /// allowed by a rule meant for something else.
    #[test]
    fn a_zone_owns_its_root_and_its_children_only() {
        assert_eq!(Zone::for_path("/data"), Some(Zone::Data));
        assert_eq!(Zone::for_path("/data/"), Some(Zone::Data));
        assert_eq!(
            Zone::for_path("/data/users/raiden/notes.txt"),
            Some(Zone::Data)
        );
        assert_eq!(Zone::for_path("/database"), None);
        assert_eq!(Zone::for_path("/database/x"), None);
    }

    /// Every zone's own root resolves to that zone, and `/` resolves to none.
    ///
    /// `/` is the boot volume, which is not one of the seven subtrees: it holds
    /// them.  A root that answered `Some(zone)` would make the whole namespace
    /// inherit one zone's rule.
    #[test]
    fn the_root_is_not_a_zone() {
        assert_eq!(Zone::for_path("/"), None);
        assert_eq!(Zone::for_path(""), None);
        assert_eq!(Zone::for_path("/greeting.txt"), None);
        for zone in super::ALL {
            assert_eq!(Zone::for_path(zone.root()), Some(zone));
        }
    }

    /// `/dev/media` is inside `/dev`, which is why removable media is not a
    /// zone of its own.
    ///
    /// A stick is a device, and where it is mounted is a fact about the device.
    /// The path still belongs to the device subtree, so a rule about `/dev`
    /// reaches it.
    /// Only the system area refuses a write, and it refuses every path under
    /// it.
    ///
    /// This is the host-testable half of the kernel's write check.  The other
    /// half is the mount's flags, which a namespace has and a path does not,
    /// and the two are asked separately so that each can be proved on its own.
    #[test]
    fn only_the_system_area_refuses_a_write() {
        assert!(Zone::refuses_write("/system"));
        assert!(Zone::refuses_write("/system/bin/init"));
        assert!(Zone::refuses_write("/system/cannot-exist"));

        for path in [
            "/apps/hello/manifest.toml",
            "/data/users/raiden/notes.txt",
            "/tmp/scratch",
            "/dev/attr/vda/size",
            "/proc/version",
            "/service/local/shell.toml",
            "/greeting.txt",
            "/",
        ] {
            assert!(!Zone::refuses_write(path), "{path} is writable");
        }
    }

    #[test]
    fn a_mount_point_inside_a_zone_belongs_to_that_zone() {
        assert_eq!(Zone::for_path("/dev/media"), Some(Zone::Dev));
        assert_eq!(Zone::for_path("/dev/media/0"), Some(Zone::Dev));
        assert_eq!(Zone::for_path("/dev/media/0/STICK.TXT"), Some(Zone::Dev));
    }
}
