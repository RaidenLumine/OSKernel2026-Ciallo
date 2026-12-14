//! arch/loongarch64/src/paging.rs
//!
//! LoongArch64's page-table encoding and the CSRs that install a root.
//!
//! The walk's *arithmetic* is the tree's `paging` crate: four levels of nine
//! bits, 4 KiB leaves, 512 entries per table.  What is this machine's is the
//! word in each entry:
//!
//! ```text
//! bit 0      V       the entry is valid
//! bit 1      D       dirty, so a write needs no second fault
//! bits 2..3  PLV     0 for the kernel, 3 for a program
//! bits 4..5  CCA     1 cached, 0 strong-ordered uncached for a device
//! bit 6      G       global, shared by every address space
//! bit 8      W       writable
//! bits 12..  PFN     the physical page number
//! bit 61     NR      no read
//! bit 62     NX      no execute
//! ```
//!
//! An absent entry is all zeroes, which is what `Entry::EMPTY` encodes.  A
//! table entry has V set but no leaf permission, so a walker following it
//! reaches the next level.  A leaf's permissions come from the mapping, and
//! read is expressed by *clearing* `NR`, not by setting a bit.
//!
//! The register pair `PGDL`/`PGDH` names the root for the low and high halves
//! of the address space; the kernel is linked into the high half, so
//! `install` writes both with the same root.  `invtlb` with `OP=0` invalidates
//! every translation on this CPU, which is this machine's `sfence.vma`.

use paging::Entry;
use paging::EntryEncoding;
use paging::Level;
use paging::Permissions;

pub const VALID: u64 = 1 << 0;
pub const DIRTY: u64 = 1 << 1;
pub const PLV_KERNEL: u64 = 0 << 2;
pub const PLV_USER: u64 = 3 << 2;
pub const CCA_CACHED: u64 = 1 << 4;
pub const CCA_UNCACHED: u64 = 0 << 4;
pub const GLOBAL: u64 = 1 << 6;
pub const WRITABLE: u64 = 1 << 8;
pub const PAGE_NUMBER_SHIFT: u64 = 12;
/// The physical page number inside an entry: bits 12 up to the machine's
/// 48-bit physical address.  The permission bits above it are not address.
const PAGE_NUMBER_MASK: u64 = ((1 << 48) - 1) & !((1 << PAGE_NUMBER_SHIFT) - 1);
pub const NO_READ: u64 = 1 << 61;
pub const NO_EXECUTE: u64 = 1 << 62;

/// Bits that make a valid entry a leaf rather than a pointer to another table.
/// LoongArch walks by level, so these are only used to keep a non-leaf from
/// carrying permissions that could be inherited; the walker itself decides
/// from the level it has reached.
const LEAF_BITS: u64 = WRITABLE | NO_READ | NO_EXECUTE;

/// The address a page-table *entry* must name.
///
/// The kernel builds its tables with pointers into DMW1, but a walker reads a
/// PFN and never knows about the direct window.  Storing the pointer would
/// make every root and every leaf name a page near `0x9000_0000_...`, which no
/// RAM implements.  A device's bus address is already physical and is left
/// alone.
pub(crate) fn entry_physical(address: usize) -> u64 {
    crate::physical_address(address as u64) & !((1u64 << PAGE_NUMBER_SHIFT) - 1)
}

/// The address a page-table *reader* must use.
///
/// A table entry names a physical page, and the kernel names the same page by
/// its pointer into the direct window.  That holds at every level: a directory
/// is dereferenced through the pointer, and a leaf's frame is compared,
/// counted, copied and freed by the pointer the frame allocator handed out.
/// Encoding and decoding are therefore inverses, and the physical number stays
/// inside the entry.
pub(crate) fn entry_address(word: u64) -> usize {
    let physical = word & PAGE_NUMBER_MASK;
    crate::virtual_address(physical) as usize
}

pub fn encode_at(entry: Entry, level: Level) -> u64 {
    if !entry.present {
        return 0;
    }
    let physical = entry_physical(entry.address);
    // A directory entry is a bare physical pointer to the next table.  The
    // hardware's `lddir` uses the whole word as the base and ORs the next
    // index into it, so flag bits here would shift every subsequent walk by
    // their low bits.  Linux's pgd/pud/pmd entries are plain addresses for
    // the same reason.  Presence at a directory level is "nonzero".
    if !entry.is_leaf && level != Level::Leaf {
        return physical;
    }

    let mut word = physical | VALID;
    if entry.permissions.writable {
        word |= DIRTY;
    }

    word |= if entry.permissions.user {
        PLV_USER
    } else {
        PLV_KERNEL
    };
    word |= if entry.permissions.cache == paging::Cache::Device {
        CCA_UNCACHED
    } else {
        CCA_CACHED
    };
    if entry.permissions.writable {
        word |= WRITABLE;
    }
    if !entry.permissions.executable {
        word |= NO_EXECUTE;
    }
    word
}

pub fn encode(entry: Entry, level: Level) -> u64 {
    encode_at(entry, level)
}

pub fn decode(word: u64, level: Level) -> Entry {
    if word == 0 {
        return Entry::default();
    }
    // A directory entry is a bare physical pointer: nonzero means present,
    // and it carries no V bit.  Only a leaf needs VALID, which is also what
    // keeps a table address with an accidental flag-looking bit from being
    // mistaken for a block mapping.
    let is_leaf = level == Level::Leaf || (word & VALID != 0 && word & LEAF_BITS != 0);
    if !is_leaf {
        return Entry {
            address: entry_address(word),
            permissions: Permissions::KERNEL_READ_WRITE,
            is_leaf: false,
            present: true,
        };
    }
    if word & VALID == 0 {
        return Entry::default();
    }
    let address = entry_address(word);
    Entry {
        address,
        permissions: Permissions {
            writable: word & WRITABLE != 0,
            executable: word & NO_EXECUTE == 0,
            user: word & PLV_USER == PLV_USER,
            cache: if word & (0x3 << 4) == CCA_CACHED {
                paging::Cache::Normal
            } else {
                paging::Cache::Device
            },
        },
        is_leaf: true,
        present: true,
    }
}

pub struct Encoding;

impl EntryEncoding for Encoding {
    fn encode(entry: Entry, level: Level) -> u64 {
        encode(entry, level)
    }

    fn decode(word: u64, level: Level) -> Entry {
        decode(word, level)
    }
}

/// A small set of address ranges that need a different cache attribute.
#[derive(Debug, Clone, Copy)]
pub struct Windows {
    entries: [(usize, usize); 4],
    length: usize,
}

impl Windows {
    pub const fn new() -> Windows {
        Windows {
            entries: [(0, 0); 4],
            length: 0,
        }
    }

    pub fn push(&mut self, start: usize, end: usize) {
        if self.length < self.entries.len() {
            self.entries[self.length] = (start, end);
            self.length += 1;
        }
    }

    pub fn as_slice(&self) -> &[(usize, usize)] {
        &self.entries[..self.length]
    }
}

impl Default for Windows {
    fn default() -> Self {
        Self::new()
    }
}

/// Device registers live in the hole between the virt machine's two RAM banks.
/// The kernel's tables use this window to choose a PTE's cache attribute, so
/// it has to cover every register and no RAM.
pub fn device_windows() -> Windows {
    let mut windows = Windows::new();
    windows.push(crate::boot::LOW_RAM_END, crate::boot::HIGH_RAM_START);
    windows
}

#[cfg(target_os = "none")]
pub fn flush_translation() {
    // SAFETY: `invtlb` with op 0 invalidates this CPU's whole TLB.  `op`,
    // `$r0` and `$r0` are immediate/register operands with no memory access.
    unsafe { core::arch::asm!("invtlb 0, $r0, $r0", options(nostack)) };
}

#[cfg(not(target_os = "none"))]
pub fn flush_translation() {}

#[cfg(target_os = "none")]
pub fn current_root_table() -> usize {
    let root: u64;
    // SAFETY: reading PGDL has no side effect.
    unsafe { core::arch::asm!("csrrd {}, 0x19", out(reg) root, options(nomem, nostack)) };
    // The CSR holds a PFN; the rest of the kernel knows the root by its DMW1
    // pointer, which is what `installed_root_table` compares against.
    crate::virtual_address(root) as usize
}

/// PWCL/PWCH for the tree this crate encodes: four directory levels of nine
/// bits each, eight-byte entries, 4 KiB leaves.  Linux writes the same fields
/// in `setup_ptwalker()`; without them neither `lddir`/`ldpte` nor a hardware
/// walker can find the second level.  QEMU's reset values (`0xc`, `0`) only
/// say "8-byte entries" and leave every directory width at zero.
#[cfg(target_os = "none")]
const PWCL_4K_4LEVELS: u64 = 0x13e4d52c;
#[cfg(target_os = "none")]
const PWCH_4K_4LEVELS: u64 = 0x267;
/// `PS_4K << CSR_TLBIDX_PS_SHIFT`, the page size a normal `tlbwr` installs.
#[cfg(target_os = "none")]
const TLBIDX_PS_4K: u64 = 0x0c << 24;
/// `CSR_STLBPS.PS` for the STLB's 4 KiB page size.
#[cfg(target_os = "none")]
const STLBPS_4K: u64 = 0x0c;

#[cfg(target_os = "none")]
unsafe extern "C" {
    static tlb_refill_entry: u8;
}

/// Program the page-table walker before any address space is installed.
///
/// `TLBRENTRY` is a **PC**, unlike `PGDL`/`PGDH` (physical PFNs), so it takes
/// the DMW1 virtual address `addr_of!(tlb_refill_entry)` directly; converting
/// it to physical would jump outside the kernel's mapped window.  QEMU's
/// `-d int` trace confirms the refill PC is `0x9000_0000_...`.
///
/// A TLB refill on LoongArch jumps to `TLBRENTRY` and uses `lddir`/`ldpte` to
/// walk the table; that path needs the same level widths a hardware walker
/// would use, and it needs the refill's page size to be 4 KiB.  Leaving any of
/// these at reset makes the first instruction fetch after `ertn` trap before
/// the program has run a single instruction.
#[cfg(target_os = "none")]
unsafe fn configure_walker() {
    let refill = core::ptr::addr_of!(tlb_refill_entry) as usize;
    // `csrwr` **exchanges**: the register it writes from comes back holding the
    // CSR's old value, so every operand is declared as overwritten.
    // SAFETY: all five writes are to this CPU's own translation CSRs, and
    // `refill` names this image's assembly refill handler.
    unsafe {
        core::arch::asm!(
            "csrwr {pwcl}, 0x1c",
            "csrwr {pwch}, 0x1d",
            "csrwr {size}, 0x10",
            "csrwr {stlb}, 0x1e",
            "csrwr {refill}, 0x88",
            pwcl = inout(reg) PWCL_4K_4LEVELS => _,
            pwch = inout(reg) PWCH_4K_4LEVELS => _,
            size = inout(reg) TLBIDX_PS_4K => _,
            stlb = inout(reg) STLBPS_4K => _,
            refill = inout(reg) refill => _,
            options(nostack)
        );
    }
}

/// Install a four-level root in both halves of the address space.
///
/// # Safety
///
/// `table` must be a page-aligned root whose entries name physical memory and
/// whose mappings include the code performing this call.
#[cfg(target_os = "none")]
/// # Safety
/// The root must be page aligned and map the kernel; the caller must be in
/// privileged context before CSR writes.
pub unsafe fn install(table: usize) -> bool {
    // SAFETY: this only writes CSRs with values derived from this image.
    unsafe { configure_walker() };
    let previous = current_root_table();
    if previous == table {
        return false;
    }
    // SAFETY: the caller promises the table is complete and aligned.  PGDL and
    // PGDH take physical PFNs, not the DMW1 pointer the kernel holds.  Each
    // gets its own register: `csrwr` leaves the old PGDL in the first, and a
    // second write from that register would give the high half the **previous**
    // root.
    unsafe {
        core::arch::asm!(
            "csrwr {low}, 0x19",
            "csrwr {high}, 0x1a",
            "invtlb 0, $r0, $r0",
            low = inout(reg) crate::physical_address(table as u64) => _,
            high = inout(reg) crate::physical_address(table as u64) => _,
            options(nostack)
        );
    }
    true
}

// A host has no page-table root register to install; returning `false`
// says "nothing changed" and keeps `switch_address_space` buildable so the
// page-table encoders can be unit-tested on a workstation.
#[cfg(not(target_os = "none"))]
/// # Safety
/// The root must be page aligned and map the kernel; the caller must be in
/// privileged context before CSR writes.
pub unsafe fn install(_table: usize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_is_zero() {
        assert_eq!(encode(Entry::EMPTY, Level::Leaf), 0);
        assert_eq!(decode(0, Level::Leaf), Entry::default());
    }

    #[test]
    fn a_leaf_is_cached_and_user_when_asked() {
        let entry = Entry::page(
            0x1234_5000,
            Permissions {
                writable: true,
                executable: true,
                user: true,
                cache: paging::Cache::Normal,
            },
        );
        let word = encode(entry, Level::Leaf);
        assert_ne!(word & VALID, 0);
        assert_ne!(word & WRITABLE, 0);
        assert_ne!(word & PLV_USER, 0);
        assert_eq!(word & NO_EXECUTE, 0);
        assert!(decode(word, Level::Leaf).permissions.user);
    }

    #[test]
    fn a_device_page_is_uncached() {
        let entry = Entry::page(0x1fe0_0000, Permissions::DEVICE);
        assert_eq!(encode(entry, Level::Leaf) & CCA_CACHED, 0);
    }

    /// The device window is the hole between the machine's two RAM banks.
    ///
    /// The addresses are QEMU's own device tree's: RAM at 0 for 256 MiB and
    /// again from 2 GiB, and the UART, the ECAM and the BAR window between.
    #[test]
    fn the_device_window_covers_the_devices_and_no_ram() {
        let windows = device_windows();
        let is_device = |address: usize| {
            windows
                .as_slice()
                .iter()
                .any(|&(start, end)| (start..end).contains(&address))
        };
        for ram in [0, 0x0020_0000, 0x0fff_f000, 0x8000_0000] {
            assert!(!is_device(ram), "{ram:#x} is RAM");
        }
        let (ecam, ecam_length) = crate::boot::pcie_ecam_window().expect("has an ECAM");
        let (bars, bars_length) = crate::boot::pcie_memory_window().expect("has a BAR window");
        assert_eq!((ecam, ecam_length), (0x2000_0000, 0x0800_0000));
        for device in [
            0x1fe0_01e0,
            ecam,
            ecam + ecam_length - 1,
            bars as usize,
            (bars + bars_length - 1) as usize,
        ] {
            assert!(is_device(device), "{device:#x} is a device");
        }
    }

    #[test]
    fn a_table_is_a_bare_physical_pointer() {
        let word = encode(Entry::table(0x4000_0000), Level::Third);
        // QEMU's `lddir` uses the whole word as the next table's physical
        // base, so a directory entry carries no flags at all.  "Present"
        // for a directory is simply "nonzero".
        assert_eq!(word, 0x4000_0000);
        assert_eq!(word & LEAF_BITS, 0);
        assert!(decode(word, Level::Third).present);
        assert_eq!(decode(word, Level::Third).address, 0x9000_0000_4000_0000);
    }

    /// The frame allocator, the copy-on-write marks and the copy itself all
    /// name a frame by the pointer the allocator handed out.  A leaf that came
    /// back as a bare physical number was a frame none of them had heard of:
    /// `fork` was refused as out of memory, and a page that was unmapped never
    /// went back to the pool.
    #[test]
    fn a_leaf_decodes_back_to_the_pointer_it_was_made_from() {
        let pointer = crate::virtual_address(0x0c9b_5000) as usize;
        let entry = Entry::page(
            pointer,
            Permissions {
                writable: false,
                executable: true,
                user: true,
                cache: paging::Cache::Normal,
            },
        );
        let word = encode(entry, Level::Leaf);
        // The walker reads a physical page number, never the direct window.
        assert_eq!(word & 0x0000_ffff_ffff_f000, 0x0c9b_5000);
        assert_eq!(word & crate::DMW1_BASE, 0);
        assert_eq!(decode(word, Level::Leaf).address, pointer);
    }
}
