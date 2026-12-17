//! kernel/src/virtio_mmio.rs
//!
//! Find a virtio function on a device-tree machine and hand its transport to
//! a device driver.
//!
//! The machine names every MMIO function in its device tree; this file asks
//! for their bases, sorts them by ascending address, checks which one is a
//! block device, and builds the modern transport over it.  Sorting matters:
//! QEMU's RISC-V `virt` tree lists `virtio,mmio` nodes from the highest
//! address down, so the first block device in tree order is the optional
//! second disk (`bus.1`) rather than the test disk on `bus.0`, which is the
//! lowest address.  It knows no PCI and no filesystem, which is why the same
//! function can serve a disk and, later, a network card.

use alloc::sync::Arc;

/// An MMIO device's register window is one page in every machine this tree
/// boots.  The device tree says the same, and the constant bounds the mapping.
#[cfg(target_os = "none")]
const REGION_BYTES: usize = 0x1000;
/// Virtio's device id for a block device.
const DEVICE_ID_BLOCK: u32 = 2;
/// How many MMIO functions a boot will look at.  QEMU's `virt` machine names
/// eight slots; a tree with more has functions this boot does not claim.
const MAX_REGIONS: usize = 16;

/// Find the first virtio block device on the MMIO bus.
///
/// `None` is an ordinary answer: most machines this tree boots have no MMIO
/// virtio function at all.  Candidates are probed from the lowest address
/// up, because the device tree does not promise an order; each candidate is
/// mapped uncached before its registers are read, because a cached device
/// register is a stale answer.
pub fn find_block() -> Option<Arc<dyn virtio_core::Transport>> {
    let mut regions = [0u64; MAX_REGIONS];
    let count = arch::virtio_mmio_regions(&mut regions);
    if count == 0 {
        return None;
    }
    sort_regions(&mut regions, count);
    arch::serial::write_str("protofire: device tree names ");
    arch::serial::write_u32(count as u32);
    arch::serial::write_str(" virtio-mmio function(s)\n");

    for base in regions.iter().take(count) {
        let base = *base as usize;
        // SAFETY: the device tree named this region as an MMIO register
        // window; mapping it uncached is what makes the reads below reach the
        // device rather than a cached copy of its registers.
        #[cfg(target_os = "none")]
        unsafe {
            crate::address_space::map_device(base, REGION_BYTES);
        }

        // `new` validates the magic; this first read only avoids spending a
        // queue frame on a slot that is not a disk.
        if virtio_core::MmioTransport::device_id_at(base) != DEVICE_ID_BLOCK {
            continue;
        }
        // A legacy device names its queue by a physical page number.  The
        // frame is taken only for the function that is a disk: allocating one
        // for every empty slot would spend frames the boot's own census
        // counts, and those slots have no queue to hold.
        #[cfg(target_os = "none")]
        let ring_page = crate::address_space::allocate_image_frame();
        #[cfg(not(target_os = "none"))]
        let ring_page: Option<usize> = None;
        let transport = match virtio_core::MmioTransport::new(base, ring_page) {
            Ok(transport) => transport,
            Err(_) => continue,
        };
        arch::serial::write_str("protofire: virtio-blk on mmio at ");
        arch::serial::write_hex(base as u64);
        arch::serial::write_str("\n");
        return Some(Arc::new(transport));
    }
    None
}

/// Put the device tree's regions in ascending address order.
///
/// Only the first `count` entries came from the tree; anything past them is
/// left alone.  A sixteen-entry insertion sort is smaller than pulling in a
/// sort routine for a list this short.
fn sort_regions(regions: &mut [u64], count: usize) {
    let count = count.min(regions.len());
    for index in 1..count {
        let value = regions[index];
        let mut at = index;
        while at > 0 && regions[at - 1] > value {
            regions[at] = regions[at - 1];
            at -= 1;
        }
        regions[at] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::sort_regions;

    /// QEMU's `virt` tree lists the eight slots from the highest address down;
    /// the test disk is on the lowest one (`bus.0`), so it must be probed
    /// first even when a second disk sits on `bus.1`.
    #[test]
    fn regions_are_probed_from_the_lowest_address_up() {
        let mut regions = [0x1000_8000, 0x1000_7000, 0x1000_2000, 0x1000_1000];
        sort_regions(&mut regions, 4);
        assert_eq!(
            regions,
            [0x1000_1000, 0x1000_2000, 0x1000_7000, 0x1000_8000]
        );
    }

    /// Entries past the count the tree returned are not part of the list.
    #[test]
    fn entries_past_the_count_are_untouched() {
        let mut regions = [0x1000_2000, 0x1000_1000, 0x99];
        sort_regions(&mut regions, 2);
        assert_eq!(regions, [0x1000_1000, 0x1000_2000, 0x99]);
    }
}
