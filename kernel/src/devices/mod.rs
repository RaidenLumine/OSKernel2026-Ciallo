//! kernel/src/devices/mod.rs
//!
//! Finding the machine's devices, and handing the ones it has to the driver
//! that wants them.
//!
//! A scan is a *policy*: which bus, how many of them, which devices are worth
//! keeping, and what happens when the one you wanted is absent.  The bus crate
//! knows how to walk a bus; only the kernel knows that this boot wants a block
//! device and that a machine without one still has to boot.
//!
//! ## The identity map
//!
//! A driver hands the device physical addresses: the virtqueue's rings, and the
//! buffers a request names.  This boot runs on an identity map, the first
//! gigabyte of physical memory is at the same virtual address, so a `Vec`'s
//! address *is* its physical address and the two need no conversion.
//!
//! That is a property of this boot and not of the driver, which is why
//! [`physical_address`] is a function with its argument: when the kernel gets a
//! real address space, this is the one place that has to learn to translate.
//!
//! The boot's network self-test is in `devices/net_probe.rs`.  It is one
//! exchange the boot runs against a card, not a way of finding a device, and it
//! reaches back here only for the bus scan and the card's message plan.

#[cfg(any(target_os = "none", test))]
use core::sync::atomic::AtomicBool;
#[cfg(any(target_os = "none", test))]
use core::sync::atomic::Ordering;

use alloc::sync::Arc;

use pci::ConfigSpace;
use pci::Device;
use pci::EcamConfig;
use pci::PortConfig;
use virtio_core::PciTransport;
use virtio_core::RegisterFile;

mod net_probe;

#[cfg(target_os = "none")]
pub use net_probe::exercise_network;

/// The class code a storage controller carries.
///
/// The PCI code is three bytes: class, subclass, interface.  `0x01` is mass
/// storage, and virtio's block device reports `0x01 / 0x00 / 0x00`.
const CLASS_STORAGE: u8 = 0x01;

/// Vendors whose storage devices this boot can drive.
///
/// QEMU's `virtio-blk-pci` reports vendor `0x1AF4`, Red Hat's virtio ID, and
/// device `0x1001` for the legacy interface or `0x1042` for the modern one.
/// Only the modern device is usable here, because the transport this tree
/// implements is the modern one.
const VENDOR_REDHAT: u16 = 0x1AF4;
const DEVICE_VIRTIO_BLOCK_MODERN: u16 = 0x1042;
const DEVICE_VIRTIO_BLOCK_TRANSITIONAL: u16 = 0x1001;

/// QEMU's `nvme` function: vendor `0x1B36`, device `0x0010`.
///
/// The class is the check that means anything (see [`find_nvme`]); these two
/// are what the boot's line reports, and they are the same pair on any machine
/// that emulates the controller with QEMU's device model.
const NVME_VENDOR_ID: u16 = 0x1B36;
const NVME_DEVICE_ID: u16 = 0x0010;
/// NVMe's class code: `0x01` mass storage, `0x08` non-volatile memory.
const NVME_CLASS: u8 = 0x01;
const NVME_SUBCLASS: u8 = 0x08;

/// A virtio input device's ids: device 18 over the PCI transport.
///
/// The modern device id is `0x1040` plus the device's own number, and the
/// transitional one adds the number to `0x1000`.  The class is what QEMU's
/// `virtio-keyboard-pci` reports -- an input device, `0x09` -- and it is the
/// check that matters, the same reasoning the two disks' scans state.
const DEVICE_VIRTIO_INPUT_MODERN: u16 = 0x1052;
const DEVICE_VIRTIO_INPUT_TRANSITIONAL: u16 = 0x1012;
const CLASS_INPUT: u8 = 0x09;

/// A virtio GPU's ids: device 16 over the PCI transport.
///
/// `0x1040` plus sixteen is `0x1050` for the modern interface and `0x1000` plus
/// sixteen is `0x1010` for the transitional one.  The class is the display
/// controller's, `0x03`, which QEMU's own monitor reports for
/// `virtio-gpu-pci`; it is the check that matters for the reason the other
/// scans give, so the ids are what the boot's line reports rather than what the
/// scan tests.
const DEVICE_VIRTIO_GPU_MODERN: u16 = 0x1050;
const DEVICE_VIRTIO_GPU_TRANSITIONAL: u16 = 0x1010;
const CLASS_DISPLAY: u8 = 0x03;

/// AHCI's class code: `0x01` mass storage, `0x06` SATA.
///
/// The ids are not the check -- QEMU's `ich9-ahci` reports Intel's `8086:2922`
/// and a real controller reports its own -- so the class is the check and the
/// ids are what the boot's line reports.
const AHCI_CLASS: u8 = 0x01;
const AHCI_SUBCLASS: u8 = 0x06;

/// A mapped region of device memory.
///
/// The identity map again: a BAR's address is already the address this code
/// can read, so the file is a pointer and a length.  On a machine whose
/// physical memory is not the virtual one, this is the second place that has to
/// learn to map.
struct MappedBar {
    base: usize,
    length: usize,
}

impl WordAccess for MappedBar {
    fn read16(&self, offset: u64) -> u16 {
        <Self as RegisterFile>::read16(self, offset)
    }

    fn write16(&self, offset: u64, value: u16) {
        <Self as RegisterFile>::write16(self, offset, value)
    }
}

impl RegisterFile for MappedBar {
    fn read32(&self, offset: u64) -> u32 {
        let offset = offset as usize;
        assert!(offset + 4 <= self.length, "read past the mapped BAR");
        // SAFETY: `offset` is inside the region `map_bar` was asked for, and
        // the region is the device's memory as the machine mapped it.  A
        // volatile read is what MMIO needs: the compiler must not fold two
        // reads of a register the device may have changed between them.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }

    fn write32(&self, offset: u64, value: u32) {
        let offset = offset as usize;
        assert!(offset + 4 <= self.length, "write past the mapped BAR");
        // SAFETY: as `read32`.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, value) }
    }

    fn read8(&self, offset: u64) -> u8 {
        let offset = offset as usize;
        assert!(offset < self.length, "read past the mapped BAR");
        // SAFETY: as `read32`, one byte wide.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u8) }
    }

    fn write8(&self, offset: u64, value: u8) {
        let offset = offset as usize;
        assert!(offset < self.length, "write past the mapped BAR");
        // SAFETY: as `read32`, one byte wide.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u8, value) }
    }

    fn read16(&self, offset: u64) -> u16 {
        let offset = offset as usize;
        assert!(offset + 2 <= self.length, "read past the mapped BAR");
        // SAFETY: as `read32`, two bytes wide and 16-bit aligned by the
        // specification's layout.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u16) }
    }

    fn write16(&self, offset: u64, value: u16) {
        let offset = offset as usize;
        assert!(offset + 2 <= self.length, "write past the mapped BAR");
        // SAFETY: as `read32`, two bytes wide.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u16, value) }
    }
}

/// How this machine's configuration space is reached.
///
/// Two mechanisms, one trait.  x86_64 has the `0xCF8`/`0xCFC` ports and no
/// memory-mapped window, so [`arch::pcie_ecam_window`] answers `None` and a
/// `PortConfig` is what runs.  A device-tree machine has the window and no port
/// space, so it gets an [`EcamConfig`].  Everything above this function, ///
/// enumeration, capability walks, BAR decoding, is written against
/// `ConfigSpace` and never learns which one it is.
///
/// Before it, aarch64's scan asked a `PortConfig` about a machine with no I/O
/// space: `arch::port`'s aarch64 arm returns all ones, so every bus, device and
/// function answered "nothing here" and the boot printed `pci scan found 0
/// device(s)`.  That was correct and it was not the machine's fault, there was
/// no ECAM, so there was no way to ask.
fn configuration_space() -> Arc<dyn ConfigSpace> {
    if let Some((base, length)) = arch::pcie_ecam_window() {
        arch::serial::write_str("protofire: pcie ecam at ");
        arch::serial::write_hex(base as u64);
        arch::serial::write_str(", window ");
        arch::serial::write_u32((length / 1024) as u32);
        arch::serial::write_str(" KiB");

        // The window must be mapped before the first read of it.  A device-tree
        // machine's ECAM sits wherever the firmware put it, which on `virt` is
        // past the identity map's four gigabytes, so this is not a permission
        // change but the creation of a mapping, and reading before it faults at
        // an address nothing chose.  The first version of this function did
        // exactly that and the boot printed `data abort` at `0x4010000000`.
        //
        // SAFETY: the region is the ECAM window a `pci-host-ecam-generic` node
        // declared, so it is the machine's configuration space and nothing
        // else.
        #[cfg(target_os = "none")]
        let mapped = unsafe { crate::address_space::map_device(base, length) };
        #[cfg(not(target_os = "none"))]
        let mapped = false;

        arch::serial::write_str(if mapped {
            ", mapped"
        } else {
            ", already mapped"
        });
        arch::serial::write_str("\n");
        return Arc::new(EcamConfig::new(base, length));
    }
    Arc::new(PortConfig::new())
}

/// The most functions this boot enumerates.
///
/// A bus has 32 slots of 8 functions; the number that are ever populated is a
/// handful.  64 covers every machine this tree boots and is one array rather
/// than a growable structure, because the enumeration runs before anything has
/// an allocator to grow.
const MAX_FUNCTIONS: usize = 64;

/// The PCI bus this boot scans.
///
/// One bus, and that is the machine's statement rather than a limit of the
/// code: QEMU's `q35` puts every device a boot cares about on bus 0, and a
/// second bus is behind a bridge, which [`pci::device::scan`] reports and does
/// not descend into.
const BUS_COUNT: u8 = 1;

/// A virtio function found on the PCI bus, ready for its driver.
///
/// One type for both devices because what a boot has, after the scan, is the
/// same three things whatever the function does: the transport its driver
/// submits through, the PCI address its message table hangs off, and the
/// configuration space that answers questions about it.  A second struct per
/// device would have carried three identical fields and a name.
/// The word-wide access a display's register block needs.
///
/// Two operations, not six.  The trait `virtio_core` owns is the right shape
/// for a virtio function, whose registers are dwords and bytes; a
/// bochs-display's are words, and a display crate that reached for
/// `virtio_core::RegisterFile` would be a non-virtio device depending on the
/// virtio framework to compile. That inversion is the one this file's
/// `DisplayBar` refuses: the two operations below are all a register block
/// uses, and `MappedBar` happens to implement both sets because it is one
/// mapping.
pub trait WordAccess: Send + Sync {
    /// Read a 16-bit register at `offset`.
    fn read16(&self, offset: u64) -> u16;
    /// Write a 16-bit register at `offset`.
    fn write16(&self, offset: u64, value: u16);
}

/// A display found on the bus, with both of its BARs mapped.
pub struct FoundDisplay {
    /// The register block, in BAR2.
    pub registers: Arc<dyn WordAccess>,
    /// Which way the register block is reached.
    pub layout: vga::VbeLayout,
    /// The linear framebuffer's address, in BAR0, mapped for the console's
    /// mode.
    pub framebuffer_address: usize,
}

/// An NVMe controller found on the bus, with BAR0 mapped.
///
/// One field, unlike [`FoundDisplay`]: a controller has everything a driver
/// needs in its first BAR, and the two addresses are carried as numbers so the
/// controller's own file owns their arithmetic.
pub struct FoundNvme {
    /// Where BAR0 is, mapped uncached.
    pub bar0: usize,
    /// How long the window is, so a register read can be refused rather than
    /// landing outside the mapping.
    pub bar0_length: usize,
}

/// An AHCI controller found on the bus, with BAR5 mapped.
///
/// BAR5 is the HBA's whole register set: the six global registers and up to
/// 32 port blocks behind them, so one window is everything a driver needs.
pub struct FoundAhci {
    /// Where BAR5 is, mapped uncached.
    pub bar5: usize,
    /// How long the window is.
    pub bar5_length: usize,
    /// The identity the boot's line reports.
    pub vendor: u16,
    pub device: u16,
}

/// An xHCI controller found on the bus, with BAR0 mapped.
///
/// The controller's register set is BAR0: the capability block, whose first
/// byte names where the operational block begins, and the doorbell array the
/// `DBOFF` register names.  One window is everything a driver needs.
pub struct FoundXhci {
    /// Where BAR0 is, mapped uncached.
    pub bar0: usize,
    /// How long the window is.
    pub bar0_length: usize,
    /// The bus address the boot's line reports.
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor: u16,
    pub device_id: u16,
}

pub struct FoundVirtio {
    pub transport: Arc<virtio_core::PciTransport>,
    pub device: Device,
    /// The bus's configuration space, for a caller that has to ask the
    /// function a question after the driver has taken the transport, the
    /// message wiring's MSI-X capability walk is one.
    pub config: Arc<dyn ConfigSpace>,
}

/// Where one device's message is armed: which identity it carries, and which
/// MSI-X vector carries it.
///
/// The numbers are the boot's because a message's identity is the kernel's
/// numbering and not the device's: an MSI-X table entry is `(address, word)`
/// and the word is whatever the driver put there.  Choosing them here, once
/// per device, is what makes a colliding pair a compile-time question rather
/// than a delivery that served two drivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagePlan {
    /// The identity the message carries into the IMSIC file.
    pub identity: u32,
    /// The MSI-X vector the device's queue is mapped to.
    pub vector: u16,
    /// The queue whose completions this message reports.
    pub queue: u16,
    /// A word for the line the wiring prints, so a reader can tell two
    /// devices' lines apart.
    pub name: &'static str,
}

/// The block device's completion message.
///
/// Above the wired sources an APLIC owns (this machine declares 96) so it
/// cannot be confused with one, and below the identity the IMSIC self-test
/// takes (one past the last), so the two never share a pending bit.
pub const BLOCK_MESSAGE: MessagePlan = MessagePlan {
    identity: 200,
    // Vector zero is reserved for the device's configuration-change message,
    // which this tree does not use; the queue gets the next one.
    vector: 2,
    queue: virtio_block::REQUEST_QUEUE,
    name: "block",
};

/// The network card's receive message.
///
/// Receive is the queue a message is worth having for: a frame arriving is the
/// event a driver cannot poll for cheaply, because it has nothing to check
/// until one does.  Transmit completes into the driver's own count and needs
/// no message.
///
/// The identity is the block device's plus one, which is the whole of the
/// numbering: two devices, two bits in the file, two entries in the handler
/// table.  It stays below the self-test's 254 for the reason the block
/// device's does.
pub const NETWORK_MESSAGE: MessagePlan = MessagePlan {
    identity: 201,
    vector: 2,
    queue: virtio_net::RECEIVE_QUEUE,
    name: "net",
};

/// Wire one device's queue completion to this machine's IMSIC.
///
/// ## Why this runs after the driver is built
///
/// The driver's construction begins with a device reset (`write_status(0)`),
/// and a reset is the device forgetting every queue's interrupt state.  A
/// wiring before it arms a table entry and a queue vector the reset then
/// discards, and the failure is completely silent: the device finishes its
/// requests, QEMU's `virtio_notify` trace records each one, and the transport
/// drops every one of them because the queue's vector is `VIRTIO_NO_VECTOR`
/// again.  Measured: the same wiring before the reset took **0 of 4** boots,
/// and after it **8 of 8**, with every step of the wiring reading back what it
/// wrote in both runs.
///
/// ## Why the plan is a parameter and the handler is not
///
/// The numbers differ per device and the mechanism does not, so the numbers
/// are [`MessagePlan`] and the mechanism is this function.  A second copy of
/// it for the network card was the alternative, and it would have been the
/// second place a bug in the table arithmetic could hide.
///
/// The handler is separate because it has to be a `fn`, not a closure: the
/// registry stores a function pointer, and an identity is what the trap path
/// hands it.  So each device names its own counter and this function registers
/// it under the identity from the plan.
///
/// ## What it returns
///
/// The line it prints is the evidence, and every fact on it was read back from
/// the device: the table entry's address and word, the MSI-X enable, the queue
/// vector, and the IMSIC file's enable.  A machine whose tree names no IMSIC
/// answers `false` and gains nothing, the driver completes through its polling
/// as every other machine's does, so this is an extra, not a dependency.
pub fn wire_device_message(found: &FoundVirtio, plan: MessagePlan, handler: irq::Handler) -> bool {
    wire_device_message_inner(found, plan, handler)
}

/// The wiring itself, on a machine.
#[cfg(target_os = "none")]
fn wire_device_message_inner(
    found: &FoundVirtio,
    plan: MessagePlan,
    handler: irq::Handler,
) -> bool {
    let config = &*found.config;
    let device = found.device;

    let Some(page) = arch::message_page() else {
        return false;
    };

    // The MSI-X capability, found by walking the list.  A virtio function that
    // reported `STATUS_CAPABILITY_LIST` and no MSI-X is one with nothing to
    // wire, which is not an error: the driver polls.
    let Some(offset) = device.capabilities(config, |id, offset, _word| {
        (id == pci::msix::CAPABILITY_ID).then_some(offset)
    }) else {
        return false;
    };
    let Some(capability) = pci::msix::capability(config, device.address, offset) else {
        return false;
    };

    // The table's BAR, read by **register** number: that is what the
    // capability's `bar` field counts, and it is not the slot a BAR-walk array
    // uses, because a 64-bit BAR occupies one slot and two registers.
    let Some(bar) = device.bar_register(config, capability.table_bar) else {
        return false;
    };
    let bar_base = physical_address(bar.address);
    // SAFETY: the region is a BAR the bus reported, so it is a device's memory
    // and nothing else.
    #[cfg(target_os = "none")]
    unsafe {
        crate::address_space::map_device(bar_base, 0x1000);
    }

    // The entry, written and read back.  The address is this hart's MSI page
    // and the word is the bare identity: the file reads the 4-byte store as an
    // identity and nothing else, so a word with a bit above it is dropped.
    let entry_address = pci::msix::entry_address(bar_base, &capability, plan.vector as usize);
    let entry = pci::msix::Entry::new(page as u64, plan.identity).unmasked();
    write_table_entry(entry_address, entry);
    let read_back = read_table_entry(entry_address);
    if read_back != entry {
        arch::serial::write_str("protofire: ");
        arch::serial::write_str(plan.name);
        arch::serial::write_str(" message entry did not stick\n");
        return false;
    }

    // MSI-X on, then the queue's vector, then the file's enable.  The order
    // matters at the last step only: a message whose identity the file has not
    // enabled is held pending for ever, which looks exactly like a device that
    // never sent one.
    let msix_enabled = pci::msix::enable(config, device.address, &capability);
    let vector_set =
        virtio_core::Transport::set_queue_vector(&*found.transport, plan.queue, plan.vector);
    // SAFETY: `message_page` answered, so the tree named an IMSIC and the CSR
    // pair exists on this hart.
    let identity_enabled = unsafe { arch::enable_message_identity(plan.identity) };
    if !msix_enabled || !vector_set || !identity_enabled {
        arch::serial::write_str("protofire: ");
        arch::serial::write_str(plan.name);
        arch::serial::write_str(" message wiring refused: msix ");
        arch::serial::write_str(if msix_enabled { "on" } else { "off" });
        arch::serial::write_str(", queue vector ");
        arch::serial::write_str(if vector_set { "set" } else { "cleared" });
        arch::serial::write_str(", identity ");
        arch::serial::write_str(if identity_enabled {
            "enabled"
        } else {
            "not enabled"
        });
        arch::serial::write_str("\n");
        return false;
    }

    // The handler, registered under the identity the message carries, which is
    // the number the trap path hands the registry for an IMSIC delivery.
    irq::register(plan.identity as usize, handler);

    arch::serial::write_str("protofire: ");
    arch::serial::write_str(plan.name);
    arch::serial::write_str(" message wired to imsic page ");
    arch::serial::write_hex(page as u64);
    arch::serial::write_str(", identity ");
    arch::serial::write_u32(plan.identity);
    arch::serial::write_str(", vector ");
    arch::serial::write_u32(plan.vector as u32);
    arch::serial::write_str(", queue ");
    arch::serial::write_u32(plan.queue as u32);
    arch::serial::write_str("\n");
    true
}

/// A host has no device and no IMSIC, so there is nothing to wire.
///
/// `false` rather than an invented table write: the function's caller treats
/// the answer as "the driver polls", which is also what a boot on a machine
/// whose tree names no IMSIC does.
#[cfg(not(target_os = "none"))]
fn wire_device_message_inner(
    _found: &FoundVirtio,
    _plan: MessagePlan,
    _handler: irq::Handler,
) -> bool {
    false
}

/// Count one completion message from the block device.
///
/// The handler does one thing, because there is one thing to do: the completion
/// itself is in the queue's used ring, and the driver takes it on its next
/// drain whether or not a message arrived.  So a message is a **notification**,
/// and the count is what makes "the device's MSI arrived" a fact about a boot
/// rather than about the wiring's print.
#[cfg(target_os = "none")]
pub fn note_block_message_interrupt(_identity: usize) -> bool {
    crate::note_block_message_interrupt();
    true
}

/// Count one message from the network card's receive queue, and wake a waiter.
///
/// The frame itself is taken from the used ring by the driver's own drain, so
/// the message is a notification, but unlike the block device's it is the
/// **only** thing that ends a wait.  The block device is read and written by a
/// caller that already knows it asked for something; a received frame arrives
/// when nobody asked, which is the case a poll cannot answer cheaply and the
/// reason this queue has an identity at all.
///
/// So the handler does two things: it counts, which is what makes "the card's
/// message arrived" a fact about a boot, and it wakes the blocked set, which is
/// what makes the frame reach a caller that parked rather than spun.  The wake
/// is [`crate::scheduler::wake_blocked`], the same call a pipe's write makes
/// and with the same discipline: the waiter re-checks before it parks, under
/// the lock that wake takes, so the two have exactly two orders and neither
/// loses a frame.
#[cfg(target_os = "none")]
pub fn note_network_message_interrupt(_identity: usize) -> bool {
    crate::note_network_message_interrupt();
    // A wake with nothing blocked is not an error: the boot's own exchange
    // polls before it parks, and the message can land between those two.  The
    // count reports it either way, for the reason the pipe's wake line reports
    // a zero.
    let woken = crate::scheduler::wake_blocked();
    if woken > 0 {
        // The woken task may be held by another CPU parked in a wait whose own
        // clock may never move, and only the IPI ends that wait.
        // SAFETY: the boot's own IPI path, installed before any program ran.
        unsafe { arch::send_ipi_to_others() };
    }
    true
}

/// Write one MSI-X table entry, as its sixteen bytes.
#[cfg(target_os = "none")]
fn write_table_entry(address: usize, entry: pci::msix::Entry) {
    for (index, word) in entry.encode().chunks(4).enumerate() {
        let value = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        // SAFETY: the address is inside the table's BAR, at the entry the
        // capability's own arithmetic named, and the write is four bytes.
        unsafe {
            core::ptr::write_volatile((address + index * 4) as *mut u32, value);
        }
    }
}

/// Read one MSI-X table entry back, as its sixteen bytes.
#[cfg(target_os = "none")]
fn read_table_entry(address: usize) -> pci::msix::Entry {
    let mut bytes = [0_u8; pci::msix::ENTRY_SIZE];
    for (index, slot) in bytes.chunks_mut(4).enumerate() {
        // SAFETY: as `write_table_entry`, reading the entry that was written.
        let value = unsafe { core::ptr::read_volatile((address + index * 4) as *const u32) };
        slot.copy_from_slice(&value.to_le_bytes());
    }
    pci::msix::Entry::decode(&bytes)
}

/// What a virtio function is, so a scan can match one family.
///
/// The bus reports a vendor, a device id and a class, and a driver cares about
/// a combination of them: the vendor is Red Hat's either way, and the class is
/// what says whether this is a disk or a card.
struct VirtioIds {
    modern: u16,
    transitional: u16,
    class: u8,
}

/// A block device's ids.
const BLOCK_IDS: VirtioIds = VirtioIds {
    modern: DEVICE_VIRTIO_BLOCK_MODERN,
    transitional: DEVICE_VIRTIO_BLOCK_TRANSITIONAL,
    class: CLASS_STORAGE,
};

/// Bring up a virtio function's transport, with the BARs mapped uncached.
///
/// The steps are the machine's and not any device's: the ECAM window or the
/// port pair, the BAR assignment pass a firmware-less machine needs, the
/// capability walk, and the mapping that makes a register a register.  Both
/// drivers reach their transport through here so that a machine whose BARs are
/// not addressed is a question with one answer.
fn virtio_transport(config: &Arc<dyn ConfigSpace>, device: Device) -> Option<Arc<PciTransport>> {
    // Give the devices their addresses before anything reads a BAR.
    //
    // On a machine with firmware this does nothing: every BAR already holds an
    // address and the pass reports them as `already`.  On a device-tree machine
    // booted directly there is no firmware to have run it, so every BAR reads
    // zero and nothing behind one is reachable, the registers, the queues, and
    // the MSI-X table, which lives in a BAR.
    //
    // The window is the host bridge's, from its `ranges` property. A machine
    // that has no window is one where this cannot be done, and the driver below
    // then fails with a reason.
    if let Some((base, size)) = arch::pcie_memory_window() {
        let mut listing = [Device::ABSENT; MAX_FUNCTIONS];
        let found = pci::scan_all(&**config, BUS_COUNT, &mut listing);
        let assignment =
            pci::assign_memory_bars(&**config, &listing[..found.min(MAX_FUNCTIONS)], base, size);
        arch::serial::write_str("protofire: pci bars assigned ");
        arch::serial::write_u32(assignment.assigned as u32);
        arch::serial::write_str(", kept ");
        arch::serial::write_u32(assignment.already as u32);
        arch::serial::write_str(", no room ");
        arch::serial::write_u32(assignment.no_room as u32);
        arch::serial::write_str(", refused ");
        arch::serial::write_u32(assignment.refused as u32);
        arch::serial::write_str("\n");
    }
    // A transitional device (0x1001) offers the legacy interface *and* the
    // modern one: the modern capabilities are still in its capability list,
    // and `PciTransport` walks for them.  So it is not refused here, refusing
    // it would mean QEMU's default `virtio-blk-pci` could never be driven.
    // A device with no modern capabilities fails inside `PciTransport::new`,
    // which is where the list is actually read.

    let map_bar = |_bar: u8, address: u64, length: u64| -> Option<Arc<dyn RegisterFile>> {
        let base = physical_address(address);
        // The boot's table maps this window cached, which for a device's
        // registers means a read returns whatever was true when the line was
        // fetched and a store may never arrive.  Re-mapping it uncached is what
        // makes the registers the device's rather than the cache's.
        //
        // SAFETY: the region is a BAR the bus reported, so it is a device's
        // memory and nothing else.
        #[cfg(target_os = "none")]
        unsafe {
            crate::address_space::map_device(base, length as usize);
        }
        Some(Arc::new(MappedBar {
            base,
            length: length as usize,
        }))
    };

    // The same mechanism the scan used.  A transport built on a `PortConfig`
    // while the scan ran over ECAM reads every capability as `0xFF`, which is
    // what a port that does not exist answers, and reports the device as
    // having none.
    match PciTransport::new(config.clone(), device, &map_bar) {
        Ok(transport) => Some(Arc::new(transport.with_dma_translation(arch::dma_address))),
        Err(error) => {
            arch::serial::write_str("protofire: virtio transport failed: ");
            arch::serial::write_str(match error {
                virtio_core::transport::TransportError::NoDevice => "no device",
                virtio_core::transport::TransportError::BadCapability => "bad capability",
                virtio_core::transport::TransportError::DeviceRefused => "device refused",
                virtio_core::transport::TransportError::Unsupported => "unsupported",
                virtio_core::transport::TransportError::MissingCapability(which, seen) => {
                    arch::serial::write_str("missing ");
                    arch::serial::write_str(match which {
                        virtio_core::Capability::Common => "common",
                        virtio_core::Capability::Notify => "notify",
                        virtio_core::Capability::Device => "device",
                        virtio_core::Capability::SharedMemory => "shared memory",
                    });
                    arch::serial::write_str("; the walk saw ");
                    arch::serial::write_u32(seen.count as u32);
                    arch::serial::write_str(" structure(s), types");
                    for kind in seen.types.iter().take(seen.walked) {
                        arch::serial::write_str(" ");
                        arch::serial::write_u32(*kind as u32);
                    }
                    ""
                }
            });
            arch::serial::write_str("\n");
            None
        }
    }
}

/// Find one virtio function of a family, and bring up its transport.
fn find_virtio(
    ids: &VirtioIds,
    what: &str,
) -> Option<(Arc<PciTransport>, Device, Arc<dyn ConfigSpace>)> {
    let config = configuration_space();
    let (scan_result, found) = pci::device::scan(&*config, BUS_COUNT, |device| {
        let modern = device.vendor == VENDOR_REDHAT
            && device.device == ids.modern
            && device.class == ids.class;
        let transitional = device.vendor == VENDOR_REDHAT
            && device.device == ids.transitional
            && device.class == ids.class;
        if modern || transitional {
            Some((device, modern))
        } else {
            None
        }
    });

    // A probe that found nothing is worth reporting: "no virtio-blk" and "the
    // bus answered for nothing" are different states, and only the second means
    // the scan itself is not reaching the machine.
    arch::serial::write_str("protofire: pci scan found ");
    arch::serial::write_u32(scan_result.devices as u32);
    arch::serial::write_str(" device(s) on ");
    arch::serial::write_u32(scan_result.buses as u32);
    arch::serial::write_str(" bus, looking for ");
    arch::serial::write_str(what);
    arch::serial::write_str("\n");

    let (device, _modern) = found?;
    let transport = virtio_transport(&config, device)?;
    Some((transport, device, config))
}

/// Record that the boot volume owns the first virtio block function.
///
/// A virtio transport is not a view: bringing one up resets the device and
/// installs a queue.  A second scan of the same PCI function therefore tears
/// down the queue the boot volume's driver is still using.  Measured on
/// x86_64: the contest scan reset the device after the boot volume had mounted,
/// the next `/greeting.txt` read waited on a completion that could not arrive,
/// and QEMU printed `virtio: zero sized buffers are not allowed` because the
/// reset had cleared the ring the old driver still named.  One owner is the
/// rule; a volume that leaves a foreign filesystem alone does not claim it.
#[cfg(any(target_os = "none", test))]
pub fn claim_boot_virtio_block() {
    BOOT_VIRTIO_BLOCK_CLAIMED.store(true, Ordering::Release);
}

/// Whether the boot volume already owns the virtio block function.
#[cfg(any(target_os = "none", test))]
fn boot_virtio_block_claimed() -> bool {
    BOOT_VIRTIO_BLOCK_CLAIMED.load(Ordering::Acquire)
}

#[cfg(any(target_os = "none", test))]
static BOOT_VIRTIO_BLOCK_CLAIMED: AtomicBool = AtomicBool::new(false);

/// Find a virtio block function on PCI and return its transport.
///
/// A machine whose virtio functions are PCI rather than memory-mapped has no
/// answer from `virtio_mmio::find_block()`.  The scan below is the same one
/// the other PCI devices use: walk the bus, match the virtio storage IDs,
/// assign BARs, and bring up a modern transport.  `None` is an answer a
/// caller can report, the same shape the MMIO search returns when it finds
/// nothing.
#[cfg(target_os = "none")]
pub fn find_block_transport() -> Option<Arc<dyn virtio_core::Transport>> {
    if boot_virtio_block_claimed() {
        arch::serial::write_str("protofire: virtio-blk already claimed by the boot volume\n");
        return None;
    }
    let (transport, _, _) = find_virtio(&BLOCK_IDS, "virtio-blk")?;
    arch::serial::write_str("protofire: virtio-blk on pci\n");
    Some(transport)
}

/// Scan the bus for a bochs-display, and map both of its BARs.
///
/// `None` on a machine with no display controller, which some machines this
/// tree boots have: a headless boot is still a bootable machine, and a probe
/// that treated an absent screen as an error would make one unfixable.
///
/// The device is identified by its vendor and device id and by its class.  The
/// class check is the one that matters: `0x1234:0x1111` is what QEMU answers
/// for its `std` VGA, and a machine that put some other function there, a
/// different emulator's, would answer a different pair of ids and be refused
/// rather than programmed with a register map that is not its own.
pub fn find_display() -> Option<FoundDisplay> {
    let config = configuration_space();
    let (scan, found) = pci::device::scan(&*config, BUS_COUNT, |device| {
        let is_bochs = device.vendor == vga::BOCHS_VENDOR_ID
            && device.device == vga::BOCHS_DEVICE_ID
            // Class 0x03 is a display controller; subclass 0x00 is VGA.
            && device.class == 0x03
            && device.subclass == 0x00;
        is_bochs.then_some(device)
    });

    let device = match found {
        Some(device) => device,
        None => {
            // Said out loud, because "no screen" and "the scan found nothing"
            // are different states of the machine and only one of them is
            // normal on a headless boot.
            arch::serial::write_str("protofire: display scan found ");
            arch::serial::write_u32(scan.devices as u32);
            arch::serial::write_str(" device(s), none of them a display\n");
            return None;
        }
    };

    // BAR0 is the linear framebuffer and BAR2 the register block.  The
    // assignment pass is the same one every device on a firmware-less machine
    // needs: a BAR that reads zero names no window, and a display whose
    // registers are at zero is one nothing can program.
    if let Some((base, size)) = arch::pcie_memory_window() {
        let mut listing = [Device::ABSENT; MAX_FUNCTIONS];
        let count = pci::scan_all(&*config, BUS_COUNT, &mut listing);
        pci::assign_memory_bars(&*config, &listing[..count.min(MAX_FUNCTIONS)], base, size);
    }

    let framebuffer_bar = device.bar_register(&*config, 0)?;
    let registers_bar = device.bar_register(&*config, 2)?;
    if !framebuffer_bar.is_assigned() || !registers_bar.is_assigned() {
        arch::serial::write_str("protofire: display found but a BAR is unassigned\n");
        return None;
    }

    let registers_size =
        pci::bar::size(&*config, device.address, registers_bar.register).unwrap_or(0x1000) as usize;

    // Both windows, mapped uncached.  A device's registers read through a
    // cached line answer what was true when the line was fetched, and a
    // framebuffer read that way is a screen that draws yesterday's frame.
    let map = |address: u64, length: usize| -> Option<Arc<dyn WordAccess>> {
        let base = physical_address(address);
        // SAFETY: the region is a BAR the bus reported, so it is a device's
        // memory and nothing else.
        #[cfg(target_os = "none")]
        unsafe {
            crate::address_space::map_device(base, length);
        }
        Some(Arc::new(MappedBar { base, length }) as Arc<dyn WordAccess>)
    };

    let registers = map(registers_bar.address, registers_size)?;
    let framebuffer_address = physical_address(framebuffer_bar.address);

    // The framebuffer is mapped too, and it is the half a probe that only set a
    // mode could forget: the registers were mapped because the mode sequence
    // writes them, and the window the mode *draws into* is a different BAR.  A
    // console writing an unmapped address faults on the first character.
    //
    // The size comes from the mode rather than from the BAR's own request: the
    // device asks for a window large enough for every mode it offers, and the
    // console only needs the one it set.  Mapping the smaller range is what
    // keeps the identity map's budget for the rest of the boot.
    // SAFETY: the region is a BAR the bus reported and the size is the mode the
    // device will be told to drive, so nothing outside the window is touched.
    #[cfg(target_os = "none")]
    unsafe {
        crate::address_space::map_device(framebuffer_address, vga::Mode::CONSOLE.size());
    }

    arch::serial::write_str("protofire: display at ");
    arch::serial::write_hex(framebuffer_address as u64);
    arch::serial::write_str(", registers at ");
    arch::serial::write_hex(registers_bar.address);
    arch::serial::write_str("\n");

    Some(FoundDisplay {
        registers,
        // QEMU's `std` VGA answers the flat layout: register `i` is a word at
        // `0x500 + 2*i`.  A discrete bochs-display answers the index/data
        // pair, and telling them apart is a read of the ID register through
        // the flat window: a device that speaks the flat layout answers a
        // version there, and one that does not answers something outside the
        // range.  That decision is `framebuffer`'s, because it is the caller
        // that has the block.
        layout: vga::VbeLayout::Flat,
        framebuffer_address,
    })
}

/// Scan the bus for an NVMe controller, and map its BAR0.
///
/// `None` on a machine with no controller, which is the normal state for two of
/// the three machines this tree boots: only the x86_64 one is given an `nvme`
/// function, so a boot on the other two reaches the caller's "no disk" path
/// rather than a probe that failed.
///
/// The class check is the one that matters and the ids are what the boot
/// prints.  NVMe's class code is `0x01 / 0x08`, mass storage and non-volatile
/// memory, and a machine that put some other function there would answer a
/// different pair and be refused instead of being programmed with a register
/// map that is not its own.
pub fn find_nvme() -> Option<FoundNvme> {
    let config = configuration_space();
    let (scan, found) = pci::device::scan(&*config, BUS_COUNT, |device| {
        let is_nvme = device.vendor == NVME_VENDOR_ID
            && device.device == NVME_DEVICE_ID
            && device.class == NVME_CLASS
            && device.subclass == NVME_SUBCLASS;
        is_nvme.then_some(device)
    });

    let device = match found {
        Some(device) => device,
        None => {
            // Said out loud, because "no controller" and "the scan reached
            // nothing" are different states and only one is normal.
            arch::serial::write_str("protofire: nvme scan found ");
            arch::serial::write_u32(scan.devices as u32);
            arch::serial::write_str(" device(s), none of them a controller\n");
            return None;
        }
    };

    // The assignment pass, for the machines whose firmware left BARs at zero.
    // On x86_64 the firmware has already done it and this answers `None`, which
    // is why it is asked rather than assumed.
    if let Some((base, size)) = arch::pcie_memory_window() {
        let mut listing = [Device::ABSENT; MAX_FUNCTIONS];
        let count = pci::scan_all(&*config, BUS_COUNT, &mut listing);
        pci::assign_memory_bars(&*config, &listing[..count.min(MAX_FUNCTIONS)], base, size);
    }

    // BAR0 is the controller's register block, and it is the only window a
    // polling driver needs: no MSI-X table, no memory window, no doorbell
    // outside it.
    let bar = device.bar_register(&*config, 0)?;
    if !bar.is_assigned() {
        arch::serial::write_str("protofire: nvme found but BAR0 is unassigned\n");
        return None;
    }

    let length = pci::bar::size(&*config, device.address, bar.register).unwrap_or(0x2000) as usize;
    let base = physical_address(bar.address);
    // SAFETY: the region is BAR0 of a function the bus reported, so it is that
    // device's registers and nothing else.
    #[cfg(target_os = "none")]
    unsafe {
        crate::address_space::map_device(base, length);
    }

    Some(FoundNvme {
        bar0: base,
        bar0_length: length,
    })
}

/// Scan the bus for an AHCI controller, and map its BAR5.
///
/// `None` on a machine with no controller, which is the ordinary state on two
/// of the three machines: only `q35` carries one, an Intel ICH9 the firmware
/// puts at function 31.2, so a boot on the others reaches the caller's "no
/// controller" path rather than a probe that failed.
///
/// The check is the class and subclass -- `0x01/0x06`, SATA -- because the ids
/// name a vendor and not a protocol.  A machine that put a different SATA
/// controller there is still an AHCI controller; a machine that put a virtio
/// function there is not, and would be refused rather than programmed with a
/// register map that is not its own.
pub fn find_ahci() -> Option<FoundAhci> {
    let config = configuration_space();
    let (scan, found) = pci::device::scan(&*config, BUS_COUNT, |device| {
        let is_ahci = device.class == AHCI_CLASS && device.subclass == AHCI_SUBCLASS;
        is_ahci.then_some(device)
    });

    let device = match found {
        Some(device) => device,
        None => {
            // Said out loud, because "no controller" and "the scan reached
            // nothing" are different states and only one is normal.
            arch::serial::write_str("protofire: ahci scan found ");
            arch::serial::write_u32(scan.devices as u32);
            arch::serial::write_str(" device(s), none of them a controller\n");
            return None;
        }
    };

    // The assignment pass, for the machines whose firmware left BARs at zero.
    // On x86_64 the firmware has already done it and this answers `None`.
    if let Some((base, size)) = arch::pcie_memory_window() {
        let mut listing = [Device::ABSENT; MAX_FUNCTIONS];
        let count = pci::scan_all(&*config, BUS_COUNT, &mut listing);
        pci::assign_memory_bars(&*config, &listing[..count.min(MAX_FUNCTIONS)], base, size);
    }

    // BAR5 is the HBA's register set.  BAR4 is a legacy I/O window the
    // driver does not use, and a driver that programmed through it would be
    // speaking IDE where it means AHCI.
    let bar = device.bar_register(&*config, 5)?;
    if !bar.is_assigned() {
        arch::serial::write_str("protofire: ahci found but BAR5 is unassigned\n");
        return None;
    }

    let length = pci::bar::size(&*config, device.address, bar.register).unwrap_or(0x8000) as usize;
    let base = physical_address(bar.address);
    // SAFETY: the region is BAR5 of a function the bus reported, so it is that
    // device's registers and nothing else.
    #[cfg(target_os = "none")]
    unsafe {
        crate::address_space::map_device(base, length);
    }

    arch::serial::write_str("protofire: ahci at ");
    arch::serial::write_hex(base as u64);
    arch::serial::write_str(", ");
    arch::serial::write_u32(length as u32);
    arch::serial::write_str(" byte(s)\n");

    Some(FoundAhci {
        bar5: base,
        bar5_length: length,
        vendor: device.vendor,
        device: device.device,
    })
}

/// Scan the bus for an xHCI controller, and map its BAR0.
///
/// `None` on a machine with no controller, which is the ordinary state on two
/// of the three machines: only the x86_64 one is given a `qemu-xhci` function,
/// so a boot on the others reaches the caller's "no controller" path rather
/// than a probe that failed.
///
/// The check is class, subclass and interface -- `0x0C/0x03/0x30` -- because
/// the interface byte is what separates an xHCI controller from the EHCI and
/// OHCI functions the same class carries.
pub fn find_xhci() -> Option<FoundXhci> {
    let config = configuration_space();
    let (scan, found) = pci::device::scan(&*config, BUS_COUNT, |device| {
        let is_xhci = device.class == 0x0C && device.subclass == 0x03 && device.interface == 0x30;
        is_xhci.then_some(device)
    });

    let device = match found {
        Some(device) => device,
        None => {
            arch::serial::write_str("protofire: xhci scan found ");
            arch::serial::write_u32(scan.devices as u32);
            arch::serial::write_str(" device(s), none of them a controller\n");
            return None;
        }
    };

    // The assignment pass, for the machines whose firmware left BARs at zero.
    if let Some((base, size)) = arch::pcie_memory_window() {
        let mut listing = [Device::ABSENT; MAX_FUNCTIONS];
        let count = pci::scan_all(&*config, BUS_COUNT, &mut listing);
        pci::assign_memory_bars(&*config, &listing[..count.min(MAX_FUNCTIONS)], base, size);
    }

    let bar = device.bar_register(&*config, 0)?;
    if !bar.is_assigned() {
        arch::serial::write_str("protofire: xhci found but BAR0 is unassigned\n");
        return None;
    }

    let length = pci::bar::size(&*config, device.address, bar.register).unwrap_or(0x8000) as usize;
    let base = physical_address(bar.address);
    // SAFETY: the region is BAR0 of a function the bus reported, so it is that
    // device's registers and nothing else.
    #[cfg(target_os = "none")]
    unsafe {
        crate::address_space::map_device(base, length);
    }

    arch::serial::write_str("protofire: xhci at ");
    arch::serial::write_hex(base as u64);
    arch::serial::write_str(", ");
    arch::serial::write_u32(length as u32);
    arch::serial::write_str(" byte(s)\n");

    Some(FoundXhci {
        bar0: base,
        bar0_length: length,
        bus: device.address.bus,
        device: device.address.device,
        function: device.address.function,
        vendor: device.vendor,
        device_id: device.device,
    })
}

/// An Intel HDA controller found on the bus, with BAR0 mapped.
///
/// BAR0 is the controller's whole register block: the globals, the two
/// engines' registers, the position buffer's base and the eight stream
/// descriptors, `0x20` bytes each.  One window is everything a driver needs,
/// which is why an HDA function has exactly one memory BAR and no doorbell
/// anywhere else.
pub struct FoundHda {
    /// Where BAR0 is, mapped uncached.
    pub bar0: usize,
    /// How long the window is.
    pub bar0_length: usize,
    /// The identity the boot's line reports.
    pub vendor: u16,
    pub device: u16,
}

/// Scan the bus for an HDA controller, and map its BAR0.
///
/// `None` on a machine with no controller.  Every machine this tree boots is
/// given an `intel-hda` function, because the driver is the same file on all
/// three and a path that compiles and never runs is the defect this tree keeps
/// finding.
///
/// The check is the class and subclass -- `0x04/0x03`, audio and
/// high-definition -- because the ids name a vendor and not a protocol.  An
/// HDA controller is an HDA controller whatever built it: the register map is
/// the specification's, and every function offering it implements the same
/// one.
pub fn find_hda() -> Option<FoundHda> {
    let config = configuration_space();
    let (scan, found) = pci::device::scan(&*config, BUS_COUNT, |device| {
        let is_hda = device.class == hda::HDA_CLASS && device.subclass == hda::HDA_SUBCLASS;
        is_hda.then_some(device)
    });

    let device = match found {
        Some(device) => device,
        None => {
            // Said out loud, because "no controller" and "the scan reached
            // nothing" are different states and only one is normal.
            arch::serial::write_str("protofire: hda scan found ");
            arch::serial::write_u32(scan.devices as u32);
            arch::serial::write_str(" device(s), none of them a controller\n");
            return None;
        }
    };

    // The assignment pass, for the machines whose firmware left BARs at zero.
    // On x86_64 the firmware has already done it and this answers `None`.
    if let Some((base, size)) = arch::pcie_memory_window() {
        let mut listing = [Device::ABSENT; MAX_FUNCTIONS];
        let count = pci::scan_all(&*config, BUS_COUNT, &mut listing);
        pci::assign_memory_bars(&*config, &listing[..count.min(MAX_FUNCTIONS)], base, size);
    }

    // BAR0 is the register block, and the engines reach guest memory through
    // bus mastering.
    //
    // `assign_memory_bars` enables bus mastering, but **only on the path that
    // assigns a BAR**.  A machine whose firmware already assigned one skips
    // that path entirely, and the command register keeps whatever the firmware
    // left in it.  Measured on QEMU's `intel-hda` over x86_64, whose firmware
    // assigns: the register read `0x103`, the controller accepted every verb,
    // its RIRB write pointer advanced with each one, and not a single response
    // byte landed in memory, because the DMA had no permission to write it.
    // Every register read back as written.
    //
    // So the two bits are set here rather than assumed, and the read-back is
    // what makes the assumption checkable instead of a comment.
    pci::bar::enable_memory_and_bus_master(&*config, device.address);
    let command = config.read_dword(device.address, pci::device::REG_COMMAND_STATUS) & 0xFFFF;
    if command & pci::bar::COMMAND_BUS_MASTER == 0 {
        arch::serial::write_str("protofire: hda will not bus-master, command register ");
        arch::serial::write_hex(u64::from(command));
        arch::serial::write_str("\n");
        return None;
    }

    let bar = device.bar_register(&*config, 0)?;
    if !bar.is_assigned() {
        arch::serial::write_str("protofire: hda found but BAR0 is unassigned\n");
        return None;
    }

    let length = pci::bar::size(&*config, device.address, bar.register).unwrap_or(0x4000) as usize;
    let base = physical_address(bar.address);
    // SAFETY: the region is BAR0 of a function the bus reported, so it is that
    // device's registers and nothing else.
    #[cfg(target_os = "none")]
    unsafe {
        crate::address_space::map_device(base, length);
    }

    arch::serial::write_str("protofire: hda at ");
    arch::serial::write_hex(base as u64);
    arch::serial::write_str(", ");
    arch::serial::write_u32(length as u32);
    arch::serial::write_str(" byte(s), vendor ");
    arch::serial::write_hex(u64::from(device.vendor));
    arch::serial::write_str(" device ");
    arch::serial::write_hex(u64::from(device.device));
    arch::serial::write_str("\n");

    Some(FoundHda {
        bar0: base,
        bar0_length: length,
        vendor: device.vendor,
        device: device.device,
    })
}

/// Scan the bus for a virtio block device, and bring up its transport.
///
/// Returns `None` when the machine has no such device, which is a normal
/// state: a boot with no disk still has a console and a heap, and a machine
/// that refused to boot because a disk was absent could not be debugged.
pub fn find_virtio_block() -> Option<FoundVirtio> {
    let (transport, device, config) = find_virtio(&BLOCK_IDS, "virtio-blk")?;
    Some(FoundVirtio {
        transport,
        device,
        config,
    })
}

/// Scan the bus for a virtio input device, and bring up its transport.
///
/// `None` on a machine with no device, which is the ordinary state on two of
/// the three machines: this one is the keyboard over the virtio transport the
/// tree's other devices share, and the emulator's other keyboards ride
/// whichever bus their machine describes.
pub fn find_virtio_input() -> Option<FoundVirtio> {
    let ids = VirtioIds {
        modern: DEVICE_VIRTIO_INPUT_MODERN,
        transitional: DEVICE_VIRTIO_INPUT_TRANSITIONAL,
        class: CLASS_INPUT,
    };
    let (transport, device, config) = find_virtio(&ids, "virtio-input")?;
    Some(FoundVirtio {
        transport,
        device,
        config,
    })
}

/// Scan the bus for a virtio GPU, and bring up its transport.
///
/// `None` on a machine with no device, which is the ordinary state on two of
/// the three machines: QEMU's `virt`: the other two machines' trees carry the
/// display each machine's own firmware or device model supplies, and a required
/// virtio GPU on them would be a requirement the machine cannot meet.
pub fn find_virtio_gpu() -> Option<FoundVirtio> {
    let ids = VirtioIds {
        modern: DEVICE_VIRTIO_GPU_MODERN,
        transitional: DEVICE_VIRTIO_GPU_TRANSITIONAL,
        class: CLASS_DISPLAY,
    };
    let (transport, device, config) = find_virtio(&ids, "virtio-gpu")?;
    Some(FoundVirtio {
        transport,
        device,
        config,
    })
}

/// The address the device sees, for an address this code can use.
///
/// Identity, and that is this boot's arrangement rather than a fact about
/// memory: the boot assembly maps the first gigabyte at the same virtual
/// address, so a pointer and its physical address are the same number.  When
/// the kernel gets an address space of its own, this is where the translation
/// goes, and it is a function so that becomes one change rather than a search.
pub fn physical_address(virtual_address: u64) -> usize {
    virtual_address as usize
}

// The devices' identities are clear of every other user of the file, and these
// are compile-time assertions because an identity that collides is not a case a
// test catches at run time, it is a constant the next editor can break, and
// the break has to fail the build rather than a boot.
//
// An IMSIC file holds one pending bit per identity, so two users sharing one is
// one delivery for two of them.  The firmware enables identity 1 in every
// hart's file at hart start (OpenSBI's S-mode IPI); an APLIC in message mode
// uses each wired source's own number, and this machine declares 96 of them;
// identity 10 is the console's own source on that machine; and the boot's
// IMSIC self-test takes the last identity the file holds (254 of 255), so a
// device has to sit strictly below it or the two share the bit the self-test
// reads back.
//
// Written over the plans rather than over each device's number so that adding a
// third device is a row in this list and not a new set of assertions the next
// author has to remember.  The pairwise check is the one a per-device pair of
// assertions could not make.
const DEVICE_MESSAGES: [MessagePlan; 2] = [BLOCK_MESSAGE, NETWORK_MESSAGE];

const _: () = {
    let mut index = 0;
    while index < DEVICE_MESSAGES.len() {
        let plan = DEVICE_MESSAGES[index];
        assert!(
            plan.identity > 96,
            "an APLIC source's own number is its identity, and 96 are declared"
        );
        assert!(plan.identity != 1, "the firmware's IPI");
        assert!(plan.identity != 10, "the console's source");
        assert!(
            plan.identity < 254,
            "the self-test takes the last identity the file holds"
        );
        // Virtio reserves vector zero for configuration-change messages, so a
        // queue mapped onto it would have its completions counted as
        // configuration changes the kernel never asks for.
        assert!(plan.vector != 0);

        // Two devices sharing an identity share one pending bit, and two
        // sharing a vector have one table entry written twice.
        let mut other = index + 1;
        while other < DEVICE_MESSAGES.len() {
            assert!(
                plan.identity != DEVICE_MESSAGES[other].identity,
                "two devices cannot share a message identity"
            );
            other += 1;
        }
        index += 1;
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claimed_virtio_block_stays_claimed() {
        BOOT_VIRTIO_BLOCK_CLAIMED.store(false, Ordering::Release);
        assert!(!boot_virtio_block_claimed());
        claim_boot_virtio_block();
        assert!(boot_virtio_block_claimed());
        BOOT_VIRTIO_BLOCK_CLAIMED.store(false, Ordering::Release);
    }
}
