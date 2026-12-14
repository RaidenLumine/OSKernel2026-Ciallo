//! arch/loongarch64/src/boot.rs
//!
//! What QEMU's LoongArch virt machine hands the image, and the boot's answers
//! about it.
//!
//! The loader does **not** put a device tree pointer in a register on this
//! machine.  QEMU's direct `-kernel` path sets `a0 = 1`, `a1` to the command
//! line's offset in the boot ROM and `a2` to the EFI system table's offset;
//! the tree is visible at physical `0x100000` (`FDT_BASE` in QEMU's
//! `hw/loongarch/virt.h`).  The entry maps that physical address through the
//! cached direct window before Rust starts, so this module reads the tree at
//! `0x9000_0000_0010_0000` and still checks its magic, as every other
//! machine's boot parser does.
//!
//! The PCI answers are the ones RFC 0027 measured from the runner image's
//! tree: ECAM at `0x20000000` and a BAR-assignment window at `0x40000000`.
//! `virtio_mmio_regions` answers zero: this machine's disk is a PCI function,
//! and `contest`'s discovery fallback is what finds it.

/// Where QEMU places the flattened device tree, in the cached direct window.
const DEVICE_TREE_ADDRESS: usize = 0x9000_0000_0010_0000;

/// The PCIe ECAM window, as the machine's device tree reports it: the `reg` of
/// `pcie@20000000`, 128 MiB, which is 128 buses.
const ECAM_BASE: usize = 0x2000_0000;
const ECAM_LENGTH: usize = 0x0800_0000;
/// Where the host bridge hands BARs out, in physical addresses.
const PCI_MEMORY_BASE: u64 = 0x4000_0000;
const PCI_MEMORY_LENGTH: u64 = 0x4000_0000;
/// Where the low bank of RAM ends.
///
/// QEMU's virt machine splits RAM in two: `memory@0` is 256 MiB whatever `-m`
/// says, and the rest is `memory@80000000`.  The kernel image, its heap and its
/// frame pool are all linked into the low bank.
pub(crate) const LOW_RAM_END: usize = 0x1000_0000;
/// Where the high bank of RAM starts.  Everything between the two banks is a
/// device: the UART, the ECAM and the BAR window.
pub(crate) const HIGH_RAM_START: usize = 0x8000_0000;

/// Whether the tree at the fixed address is usable.  A pointer the loader did
/// not leave is not a different machine's register convention here: the tree
/// is either at the platform's fixed address or it is absent.
pub fn device_tree() -> Option<fdt::Fdt<'static>> {
    // SAFETY: QEMU's boot ROM maps the first megabyte with the tree at
    // `FDT_BASE`; the direct window keeps it mapped for the boot's life.
    // Reading the header first makes the blob's length its own claim, and
    // `fdt::Fdt::new` bounds-checks every later access against it.
    unsafe {
        let header = core::slice::from_raw_parts(DEVICE_TREE_ADDRESS as *const u8, 40);
        let total = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if total < 40 {
            return None;
        }
        let blob = core::slice::from_raw_parts(DEVICE_TREE_ADDRESS as *const u8, total);
        fdt::Fdt::new(blob).ok()
    }
}

/// What the machine's loader was: a device tree, even when the tree did not
/// parse.  [`device_tree_summary`] is the separate question of whether it did.
pub fn boot_info() -> abi::BootInfo {
    abi::BootInfo {
        loader: abi::Loader::DeviceTree,
    }
}

/// The tree's own summary, for the boot line and for a reader comparing a log
/// against a machine.
pub fn device_tree_summary() -> Option<abi::DeviceTreeSummary> {
    let tree = device_tree()?;
    let version = tree.version()?;
    let root = tree.root().ok()?;
    let mut regions = [(0_u64, 0_u64); 4];
    let mut count = 0;
    collect_memory(root, &mut regions, &mut count);
    let uart = tree
        .find_compatible("ns16550a")
        .and_then(|node| node.region())
        .map_or(0, |region| region.address as usize);
    Some(abi::DeviceTreeSummary {
        version,
        memory_regions: count as u32,
        uart,
    })
}

/// No virtio MMIO functions on this machine: `-device virtio-blk-pci` is a
/// PCI function, discovered through the window below.
pub fn virtio_mmio_regions(_out: &mut [u64]) -> usize {
    0
}

pub fn pcie_ecam_window() -> Option<(usize, usize)> {
    Some((ECAM_BASE, ECAM_LENGTH))
}

pub fn pcie_memory_window() -> Option<(u64, u64)> {
    Some((PCI_MEMORY_BASE, PCI_MEMORY_LENGTH))
}

pub fn interrupt_controller() -> Option<(usize, usize)> {
    None
}

pub fn msi_frame() -> Option<usize> {
    None
}

pub fn managed_pool_bytes() -> Option<usize> {
    let tree = device_tree()?;
    let root = tree.root().ok()?;
    let mut regions = [(0_u64, 0_u64); 4];
    let mut count = 0;
    collect_memory(root, &mut regions, &mut count);
    if count == 0 {
        return None;
    }
    let total: u64 = regions[..count]
        .iter()
        .map(|(start, end)| end.saturating_sub(*start))
        .sum();
    Some(total as usize)
}

const MAX_MEMORY_NODES: usize = 4;

pub(crate) fn collect_memory(
    node: fdt::Node<'_>,
    out: &mut [(u64, u64); MAX_MEMORY_NODES],
    count: &mut usize,
) {
    if node.property("device_type").and_then(|p| p.as_str()) == Some("memory") {
        for region in node.reg() {
            if *count < MAX_MEMORY_NODES {
                out[*count] = (region.address, region.address.saturating_add(region.size));
                *count += 1;
            }
        }
    }
    for child in node.children() {
        if *count < MAX_MEMORY_NODES {
            collect_memory(child, out, count);
        }
    }
}
