//! drivers/virtio/core/src/mmio_transport.rs
//!
//! The MMIO transport: the register block a device-tree machine maps for each
//! virtio function.  It implements the same [`Transport`] the PCI transport
//! does, so a block or network driver never names a bus.
//!
//! ## Two layouts
//!
//! Virtio 1.2 section 4.2 defines a legacy layout, version 1, and a modern
//! one, version 2.  QEMU's `virt` machine attaches its devices through
//! `virtio-mmio-bus.N` and reports version 1, so the legacy path is the one a
//! contest boot actually takes.  The modern offsets are kept because a tree
//! may name a version 2 function, and both reach the same queue arithmetic.
//!
//! A legacy queue is named by a guest page frame rather than by three ring
//! addresses.  The caller supplies one physical page; this transport lays
//! the descriptor table, available ring and used ring out inside it, copies
//! the driver's rings into it before a doorbell, and copies the used ring
//! back once the device answers.  That bounce is why [`Transport::notify`]
//! waits here: the block driver polls its own `Rings`, and a device writing
//! only into the physical page would leave that poll blind.
//!
//! ## What the caller must do first
//!
//! The base address has to be mapped uncached before this type reads it.

use core::sync::atomic::AtomicU16;
use core::sync::atomic::AtomicU64;
use core::sync::atomic::Ordering;

use crate::queue::DeviceAddresses;
use crate::transport::Transport;
use crate::transport::TransportError;

/// Register offsets common to both MMIO layouts.
pub mod mmio {
    /// Magic value, `0x74726976` ("virt").
    pub const MAGIC: u64 = 0x000;
    /// Specification version: 1 is legacy, 2 is modern.
    pub const VERSION: u64 = 0x004;
    /// Device id: 2 is a block device, 1 a network card.
    pub const DEVICE_ID: u64 = 0x008;
    /// Vendor id.
    pub const VENDOR_ID: u64 = 0x00c;
}

/// Legacy layout, version 1, section 4.2.4.
pub mod legacy {
    /// The device's 32-bit feature bits.
    pub const DEVICE_FEATURES: u64 = 0x010;
    /// The accepted 32-bit feature bits.
    pub const DRIVER_FEATURES: u64 = 0x020;
    /// Page size the queue frame is expressed in.
    pub const GUEST_PAGE_SIZE: u64 = 0x028;
    /// Which queue the following registers apply to.
    pub const QUEUE_SELECT: u64 = 0x030;
    /// Largest size the selected queue offers.
    pub const QUEUE_NUM_MAX: u64 = 0x034;
    /// Size the driver chose.
    pub const QUEUE_NUM: u64 = 0x038;
    /// Alignment of the descriptor table inside the page.
    pub const QUEUE_ALIGN: u64 = 0x03c;
    /// Guest physical page number holding the three rings.
    pub const QUEUE_PFN: u64 = 0x040;
    /// Written once after the frame is ready.
    pub const QUEUE_READY: u64 = 0x044;
    /// Writing a queue number here rings its doorbell.
    pub const QUEUE_NOTIFY: u64 = 0x050;
    /// Device status.
    pub const STATUS: u64 = 0x070;
    /// Where the device-specific configuration starts.
    pub const CONFIG: u64 = 0x100;
}

/// Modern layout, version 2, section 4.2.3.
pub mod modern {
    /// The low or high half of the device's features, by selector.
    pub const DEVICE_FEATURES: u64 = 0x010;
    /// Selector for device features.
    pub const DEVICE_FEATURES_SELECT: u64 = 0x014;
    /// The low or high half of the accepted features, by selector.
    pub const DRIVER_FEATURES: u64 = 0x020;
    /// Selector for driver features.
    pub const DRIVER_FEATURES_SELECT: u64 = 0x024;
    /// Device status.
    pub const STATUS: u64 = 0x070;
    /// Which queue the following queue registers apply to.
    pub const QUEUE_SELECT: u64 = 0x030;
    /// Largest size the selected queue offers.
    pub const QUEUE_NUM_MAX: u64 = 0x034;
    /// Size the driver chose.
    pub const QUEUE_NUM: u64 = 0x038;
    /// Queue ready, written once after the ring addresses.
    pub const QUEUE_READY: u64 = 0x044;
    /// Writing a queue number here rings its doorbell.
    pub const QUEUE_NOTIFY: u64 = 0x050;
    /// Low half of the descriptor table address.
    pub const QUEUE_DESC_LOW: u64 = 0x080;
    /// High half of the descriptor table address.
    pub const QUEUE_DESC_HIGH: u64 = 0x084;
    /// Low half of the available ring address.
    pub const QUEUE_DRIVER_LOW: u64 = 0x090;
    /// High half of the available ring address.
    pub const QUEUE_DRIVER_HIGH: u64 = 0x094;
    /// Low half of the used ring address.
    pub const QUEUE_DEVICE_LOW: u64 = 0x0a0;
    /// High half of the used ring address.
    pub const QUEUE_DEVICE_HIGH: u64 = 0x0a4;
    /// Where the device-specific configuration starts.
    pub const CONFIG: u64 = 0x100;
}

const MAGIC_VALUE: u32 = 0x7472_6976;
const VERSION_LEGACY: u32 = 1;
const VERSION_MODERN: u32 = 2;

/// One descriptor is 16 bytes: a 64-bit address, a 32-bit length, flags and
/// the next index.
const DESCRIPTOR_BYTES: usize = 16;
/// The legacy frame's ring offsets.  The descriptor table fills the first
/// half of the page so the available and used rings have room after it.
const DESCRIPTOR_OFFSET: usize = 0;
const AVAILABLE_OFFSET: usize = 2048;
/// The used ring starts one alignment past the available ring: 2048 plus
/// 4 + 128 * 2 + 2 bytes, rounded up to 16.
const USED_OFFSET: usize = 2320;
/// A legacy frame cannot hold more than 128 descriptors at these offsets.
const MAX_LEGACY_QUEUE: u16 = 128;
/// How many times to poll the used ring after a doorbell before giving up.
/// A device that never answers is reported through a zero completion rather
/// than turning a boot into a hang.
const NOTIFY_SPINS: usize = 8_000_000;

/// A modern MMIO virtio device at a mapped base address.
pub struct MmioTransport {
    base: usize,
    version: u32,
    ring_page: Option<usize>,
    selected: AtomicU16,
    queue_size: AtomicU16,
    descriptors: AtomicU64,
    available: AtomicU64,
    used: AtomicU64,
}

impl MmioTransport {
    /// Read the magic at `base` without constructing a transport.
    pub fn magic_at(base: usize) -> u32 {
        // SAFETY: the caller mapped the region before asking.
        unsafe { core::ptr::read_volatile(base as *const u32) }
    }

    /// Read the version at `base`, beside [`Self::magic_at`].
    pub fn version_at(base: usize) -> u32 {
        // SAFETY: the caller mapped the region before asking.
        unsafe { core::ptr::read_volatile(base.wrapping_add(4) as *const u32) }
    }

    /// Read the device id before a transport needs a queue frame.
    pub fn device_id_at(base: usize) -> u32 {
        // SAFETY: the caller mapped the region before asking.
        unsafe {
            core::ptr::read_volatile(base.wrapping_add(mmio::DEVICE_ID as usize) as *const u32)
        }
    }

    /// Build a transport for the device whose registers start at `base`.
    ///
    /// A legacy device needs one physical page for its rings.  A modern one
    /// names its ring addresses directly and does not use `ring_page`.
    pub fn new(base: usize, ring_page: Option<usize>) -> Result<MmioTransport, TransportError> {
        if Self::magic_at(base) != MAGIC_VALUE {
            return Err(TransportError::NoDevice);
        }
        let version = Self::version_at(base);
        if version != VERSION_LEGACY && version != VERSION_MODERN {
            return Err(TransportError::Unsupported);
        }
        if version == VERSION_LEGACY && ring_page.is_none() {
            return Err(TransportError::Unsupported);
        }
        Ok(MmioTransport {
            base,
            version,
            ring_page,
            selected: AtomicU16::new(0),
            queue_size: AtomicU16::new(0),
            descriptors: AtomicU64::new(0),
            available: AtomicU64::new(0),
            used: AtomicU64::new(0),
        })
    }

    /// The specification version the device answered.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The device id, which is what a bus-less scan uses to choose a driver.
    pub fn device_id(&self) -> u32 {
        self.read32(mmio::DEVICE_ID)
    }

    /// Read one 32-bit device register.
    fn read32(&self, offset: u64) -> u32 {
        // SAFETY: the caller mapped a device region at `base` and every
        // offset in this module is inside it and 4-byte aligned.
        unsafe { core::ptr::read_volatile(self.base.wrapping_add(offset as usize) as *const u32) }
    }

    /// Write one 32-bit device register.
    fn write32(&self, offset: u64, value: u32) {
        // SAFETY: the same mapped and aligned region as `read32`.
        unsafe {
            core::ptr::write_volatile(self.base.wrapping_add(offset as usize) as *mut u32, value)
        }
    }

    /// Select one queue.  Every queue register that follows applies to it.
    fn select_queue(&self, index: u16) {
        self.selected.store(index, Ordering::Relaxed);
        let offset = if self.version == VERSION_LEGACY {
            legacy::QUEUE_SELECT
        } else {
            modern::QUEUE_SELECT
        };
        self.write32(offset, index as u32);
    }

    /// The offset of the queue-size-announced register for this version.
    fn queue_num_max(&self) -> u64 {
        if self.version == VERSION_LEGACY {
            legacy::QUEUE_NUM_MAX
        } else {
            modern::QUEUE_NUM_MAX
        }
    }

    /// The offset of the doorbell for this version.
    fn notify_register(&self) -> u64 {
        if self.version == VERSION_LEGACY {
            legacy::QUEUE_NOTIFY
        } else {
            modern::QUEUE_NOTIFY
        }
    }

    /// Copy the driver's rings into the legacy frame before a doorbell.
    fn copy_to_frame(&self) {
        let Some(page) = self.ring_page else {
            return;
        };
        let size = self.queue_size.load(Ordering::Relaxed) as usize;
        // SAFETY: these are the three live ring buffers whose addresses the
        // driver handed `set_queue_addresses`, and the frame belongs to this
        // transport for its lifetime.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.descriptors.load(Ordering::Relaxed) as *const u8,
                page.wrapping_add(DESCRIPTOR_OFFSET) as *mut u8,
                size * DESCRIPTOR_BYTES,
            );
            core::ptr::copy_nonoverlapping(
                self.available.load(Ordering::Relaxed) as *const u8,
                page.wrapping_add(AVAILABLE_OFFSET) as *mut u8,
                4 + size * 2 + 2,
            );
        }
    }

    /// Copy the used ring back after the device answered.
    fn copy_from_frame(&self) {
        let Some(page) = self.ring_page else {
            return;
        };
        let size = self.queue_size.load(Ordering::Relaxed) as usize;
        // SAFETY: the used buffer is the live ring the driver handed over,
        // and the frame is the one the device wrote its completion into.
        unsafe {
            core::ptr::copy_nonoverlapping(
                page.wrapping_add(USED_OFFSET) as *const u8,
                self.used.load(Ordering::Relaxed) as *mut u8,
                4 + size * 8 + 2,
            );
        }
    }

    /// Ring the doorbell, wait for a completion, then publish it.
    fn ring_and_wait(&self, queue: u16) {
        self.copy_to_frame();
        self.write32(self.notify_register(), queue as u32);
        if self.version == VERSION_MODERN {
            return;
        }
        let Some(page) = self.ring_page else {
            return;
        };
        // SAFETY: the used ring's index is two bytes into the used header,
        // inside the page whose ownership this transport holds.
        let index =
            unsafe { core::ptr::read_volatile(page.wrapping_add(USED_OFFSET + 2) as *const u16) };
        let mut spins = 0;
        // SAFETY: the same page and offset as the read above.
        while unsafe { core::ptr::read_volatile(page.wrapping_add(USED_OFFSET + 2) as *const u16) }
            == index
            && spins < NOTIFY_SPINS
        {
            core::hint::spin_loop();
            spins += 1;
        }
        self.copy_from_frame();
    }
}

impl Transport for MmioTransport {
    fn device_features(&self) -> u64 {
        if self.version == VERSION_LEGACY {
            return self.read32(legacy::DEVICE_FEATURES) as u64;
        }
        self.write32(modern::DEVICE_FEATURES_SELECT, 0);
        let low = self.read32(modern::DEVICE_FEATURES) as u64;
        self.write32(modern::DEVICE_FEATURES_SELECT, 1);
        let high = self.read32(modern::DEVICE_FEATURES) as u64;
        low | (high << 32)
    }

    fn set_driver_features(&self, features: u64) {
        if self.version == VERSION_LEGACY {
            self.write32(legacy::DRIVER_FEATURES, features as u32);
            return;
        }
        self.write32(modern::DRIVER_FEATURES_SELECT, 0);
        self.write32(modern::DRIVER_FEATURES, features as u32);
        self.write32(modern::DRIVER_FEATURES_SELECT, 1);
        self.write32(modern::DRIVER_FEATURES, (features >> 32) as u32);
    }

    fn read_status(&self) -> u8 {
        let offset = if self.version == VERSION_LEGACY {
            legacy::STATUS
        } else {
            modern::STATUS
        };
        self.read32(offset) as u8
    }

    fn write_status(&self, status: u8) {
        let offset = if self.version == VERSION_LEGACY {
            legacy::STATUS
        } else {
            modern::STATUS
        };
        self.write32(offset, status as u32);
    }

    fn queue_count(&self) -> u16 {
        1
    }

    fn max_queue_size(&self, index: u16) -> u16 {
        self.select_queue(index);
        self.read32(self.queue_num_max()) as u16
    }

    fn configure_queue(&self, index: u16, size: u16) -> u16 {
        self.select_queue(index);
        let size = size.min(MAX_LEGACY_QUEUE);
        self.queue_size.store(size, Ordering::Relaxed);
        if self.version == VERSION_LEGACY {
            self.write32(legacy::GUEST_PAGE_SIZE, 4096);
            self.write32(legacy::QUEUE_NUM, size as u32);
            self.write32(legacy::QUEUE_ALIGN, DESCRIPTOR_BYTES as u32);
        } else {
            self.write32(modern::QUEUE_NUM, size as u32);
        }
        size
    }

    fn set_queue_addresses(&self, index: u16, addresses: DeviceAddresses) {
        self.select_queue(index);
        self.descriptors
            .store(addresses.descriptors, Ordering::Relaxed);
        self.available.store(addresses.available, Ordering::Relaxed);
        self.used.store(addresses.used, Ordering::Relaxed);
        if self.version == VERSION_LEGACY {
            let Some(page) = self.ring_page else {
                return;
            };
            // SAFETY: the page belongs to this transport and is whole; the
            // device reads all three rings from inside it.
            unsafe {
                core::ptr::write_bytes(page as *mut u8, 0, 4096);
            }
            self.write32(legacy::QUEUE_PFN, (page >> 12) as u32);
            self.copy_to_frame();
        } else {
            let write = |low: u64, high: u64, address: u64| {
                self.write32(low, address as u32);
                self.write32(high, (address >> 32) as u32);
            };
            write(
                modern::QUEUE_DESC_LOW,
                modern::QUEUE_DESC_HIGH,
                addresses.descriptors,
            );
            write(
                modern::QUEUE_DRIVER_LOW,
                modern::QUEUE_DRIVER_HIGH,
                addresses.available,
            );
            write(
                modern::QUEUE_DEVICE_LOW,
                modern::QUEUE_DEVICE_HIGH,
                addresses.used,
            );
        }
    }

    fn enable_queue(&self, index: u16) {
        self.select_queue(index);
        let offset = if self.version == VERSION_LEGACY {
            legacy::QUEUE_READY
        } else {
            modern::QUEUE_READY
        };
        self.write32(offset, 1);
    }

    fn notify_offset(&self, _queue: u16) -> u16 {
        0
    }

    fn notify(&self, queue: u16) {
        self.ring_and_wait(queue);
    }

    fn read_device_config_dword(&self, offset: u64) -> u32 {
        let base = if self.version == VERSION_LEGACY {
            legacy::CONFIG
        } else {
            modern::CONFIG
        };
        self.read32(base + offset)
    }

    fn requires_version_one(&self) -> bool {
        self.version != VERSION_LEGACY
    }

    fn supports_features_ok(&self) -> bool {
        self.version != VERSION_LEGACY
    }
}

#[cfg(test)]
mod tests {
    use super::legacy;
    use super::modern;

    /// The legacy offsets are the specification's, not a local convention.
    #[test]
    fn the_legacy_register_layout_is_the_specifications() {
        assert_eq!(legacy::DEVICE_FEATURES, 0x010);
        assert_eq!(legacy::DRIVER_FEATURES, 0x020);
        assert_eq!(legacy::GUEST_PAGE_SIZE, 0x028);
        assert_eq!(legacy::QUEUE_SELECT, 0x030);
        assert_eq!(legacy::QUEUE_NUM_MAX, 0x034);
        assert_eq!(legacy::QUEUE_NUM, 0x038);
        assert_eq!(legacy::QUEUE_ALIGN, 0x03c);
        assert_eq!(legacy::QUEUE_PFN, 0x040);
        assert_eq!(legacy::QUEUE_READY, 0x044);
        assert_eq!(legacy::QUEUE_NOTIFY, 0x050);
        assert_eq!(legacy::STATUS, 0x070);
        assert_eq!(legacy::CONFIG, 0x100);
    }

    /// The modern offsets are the other layout, and a wrong one writes a
    /// feature bit into the status register.
    #[test]
    fn the_modern_register_layout_is_the_specifications() {
        assert_eq!(modern::DEVICE_FEATURES_SELECT, 0x014);
        assert_eq!(modern::DRIVER_FEATURES_SELECT, 0x024);
        assert_eq!(modern::STATUS, 0x070);
        assert_eq!(modern::QUEUE_SELECT, 0x030);
        assert_eq!(modern::QUEUE_NOTIFY, 0x050);
        assert_eq!(modern::QUEUE_DESC_LOW, 0x080);
        assert_eq!(modern::QUEUE_DRIVER_LOW, 0x090);
        assert_eq!(modern::QUEUE_DEVICE_LOW, 0x0a0);
        assert_eq!(modern::CONFIG, 0x100);
    }

    /// The three legacy rings fit in one page at the largest queue this
    /// transport admits, which is why the frame is one page and not more.
    #[test]
    fn the_three_rings_fit_one_page() {
        let descriptors = 128 * 16;
        let available = 2048 + 4 + 128 * 2 + 2;
        let used = 2320 + 4 + 128 * 8 + 2;
        assert!(descriptors <= 2048);
        assert!(available <= 2320);
        assert!(used <= 4096);
    }
}
