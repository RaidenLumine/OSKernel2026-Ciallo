//! kernel/src/virtio_mmio.rs
//!
//! Find a virtio function on a device-tree machine and hand its transport to
//! a device driver.
//!
//! The machine names every MMIO function in its device tree; this file asks
//! for their bases, checks which one is a block device, and builds the
//! modern transport over it.  It knows no PCI and no filesystem, which is why
//! the same function can serve a disk and, later, a network card.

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
/// virtio function at all.  Each candidate is mapped uncached before its
/// registers are read, because a cached device register is a stale answer.
pub fn find_block() -> Option<Arc<dyn virtio_core::Transport>> {
    let mut regions = [0u64; MAX_REGIONS];
    let count = arch::virtio_mmio_regions(&mut regions);
    if count == 0 {
        return None;
    }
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
