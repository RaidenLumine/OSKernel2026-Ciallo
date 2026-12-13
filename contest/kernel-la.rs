//! contest/kernel-la.rs
//!
//! LoongArch64 bring-up image for the contest build.
//!
//! This is a real ELF that boots on QEMU's LoongArch virt machine.  It writes
//! a serial handshake, walks PCI bus 0 through the ECAM window, brings up the
//! virtio block device on the bus, and reads the EXT4 superblock from the
//! runner's `fs.img`, printing its magic.  It is not yet a port of the shared
//! kernel: there is no guest ELF loading, no syscall path and no contest
//! marker here.  RFC 0027 records the path from this proof to a scored machine.
//!
//! Every machine constant below was measured on this machine, either from the
//! QEMU virt device tree in the official image (UART, PCIe ECAM) or from the
//! device's own configuration space (BAR size, capability offsets, notify
//! multiplier).  None is copied from another architecture.

#![no_std]
#![no_main]

// The ELF entry has no Rust stack.  Give it one from .bss before calling Rust,
// then park the machine if the Rust function ever returns.
core::arch::global_asm!(
    r#"
    .section .text
    .global _start
_start:
    la.local $sp, stack_top
    bl la_handshake
1:
    b 1b

    .section .bss
    .align 16
    .global la_stack
la_stack:
    .space 65536
    .global stack_top
stack_top:
"#
);

// Device-tree answers for QEMU's LoongArch virt machine in the runner image.
const SERIAL_BASE: usize = 0x1fe001e0;
const ECAM_BASE: usize = 0x20000000;
// The PCI memory window the same device tree maps at 0x40000000.  No firmware
// assigns the virtio BAR on this machine, so this image chooses an address in
// that window itself.
const PCI_MEM_BASE: u64 = 0x4000_0000;
// LoongArch's direct-mapping window: a physical address is reachable at
// DMW_BASE + physical.  The linker loads this ELF inside that window.
const DMW_BASE: usize = 0x9000_0000_0000_0000;

// The virtio block function found during the PCI walk: bus 0, device 2.
const BLK_DEVICE: u8 = 2;
// Config-space offsets used below.
const CFG_COMMAND_STATUS: usize = 0x04;
const CFG_BAR4: usize = 0x20;
const CFG_BAR5: usize = 0x24;
const CFG_CAP_POINTER: usize = 0x34;
// Virtio PCI capability structures the probe found in the device's cap list.
// All four live in BAR4; the notify capability sits at +0x3000 and its
// multiplier is the dword appended after the structure.
const VIRTIO_CAP_COMMON: u8 = 1;
const VIRTIO_CAP_NOTIFY: u8 = 2;
const VIRTIO_CAP_DEVICE: u8 = 4;
const COMMON_OFFSET: usize = 0x0000;
const NOTIFY_OFFSET: usize = 0x3000;
const DEVICE_OFFSET: usize = 0x2000;

// Common-configuration register offsets (virtio spec 4.1.4.3).
const DEVICE_FEATURE_SELECT: usize = 0x00;
const DEVICE_FEATURE: usize = 0x04;
const DRIVER_FEATURE_SELECT: usize = 0x08;
const DRIVER_FEATURE: usize = 0x0c;
const DEVICE_STATUS: usize = 0x14;
const QUEUE_SELECT: usize = 0x16;
const QUEUE_SIZE: usize = 0x18;
const QUEUE_ENABLE: usize = 0x1c;
const QUEUE_NOTIFY_OFF: usize = 0x1e;
const QUEUE_DESC: usize = 0x20;
const QUEUE_DRIVER: usize = 0x28;
const QUEUE_DEVICE: usize = 0x30;

// Feature bit 32: VIRTIO_F_VERSION_1, the only feature this bring-up accepts.
const VIRTIO_F_VERSION_1: u32 = 1;

// Status bits (virtio spec 2.1).
const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_FEATURES_OK: u8 = 8;
const STATUS_DRIVER_OK: u8 = 4;

// Queue memory.  Descriptors need 16-byte alignment, the rings need 2 and 4;
// a page-aligned buffer covers all three.  The device addresses are physical,
// so the same page is addressed through DMW_BASE from Rust.
#[repr(align(4096))]
#[allow(dead_code)] // the bytes are reached only through raw pointers
struct QueuePage([u8; 4096]);
static mut QUEUE: QueuePage = QueuePage([0; 4096]);
static mut REQUEST_HEADER: [u8; 16] = [0; 16];
static mut REQUEST_DATA: [u8; 512] = [0; 512];
static mut REQUEST_STATUS: [u8; 1] = [0];

const HEX: &[u8] = b"0123456789abcdef";

fn put(byte: u8) {
    unsafe { core::ptr::write_volatile(SERIAL_BASE as *mut u8, byte) }
}
fn put_str(bytes: &[u8]) {
    for &byte in bytes {
        put(byte)
    }
}
fn put_hex8(value: u8) {
    put(HEX[(value >> 4) as usize]);
    put(HEX[(value & 0xf) as usize]);
}
fn put_hex16(value: u16) {
    put_hex8((value >> 8) as u8);
    put_hex8(value as u8);
}
fn put_hex32(value: u32) {
    put_hex16((value >> 16) as u16);
    put_hex16(value as u16);
}
fn put_hex64(value: u64) {
    put_hex32((value >> 32) as u32);
    put_hex32(value as u32);
}

// ECAM configuration space is reached by writing the device's bus/device/
// function into the top bits of the window address.  Bus 0 and function 0 are
// implicit here: only device 2 is read.
fn cfg_dword(offset: usize) -> u32 {
    let at = ECAM_BASE + ((BLK_DEVICE as usize) << 15) + offset;
    unsafe { core::ptr::read_volatile(at as *const u32) }
}
fn cfg_write(offset: usize, value: u32) {
    let at = ECAM_BASE + ((BLK_DEVICE as usize) << 15) + offset;
    unsafe { core::ptr::write_volatile(at as *mut u32, value) }
}
fn cfg_byte(offset: usize) -> u8 {
    let at = ECAM_BASE + ((BLK_DEVICE as usize) << 15) + offset;
    unsafe { core::ptr::read_volatile(at as *const u8) }
}

fn read8(base: usize, offset: usize) -> u8 {
    unsafe { core::ptr::read_volatile((base + offset) as *const u8) }
}
fn read16(base: usize, offset: usize) -> u16 {
    unsafe { core::ptr::read_volatile((base + offset) as *const u16) }
}
fn read32(base: usize, offset: usize) -> u32 {
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}
fn write8(base: usize, offset: usize, value: u8) {
    unsafe { core::ptr::write_volatile((base + offset) as *mut u8, value) }
}
fn write16(base: usize, offset: usize, value: u16) {
    unsafe { core::ptr::write_volatile((base + offset) as *mut u16, value) }
}
fn write32(base: usize, offset: usize, value: u32) {
    unsafe { core::ptr::write_volatile((base + offset) as *mut u32, value) }
}
fn write64(base: usize, offset: usize, value: u64) {
    unsafe { core::ptr::write_volatile((base + offset) as *mut u64, value) }
}

// The DMW window turns a physical address into the virtual one Rust uses.
fn physical(address: usize) -> u64 {
    (address - DMW_BASE) as u64
}

/// Walk the capability list and report the three structures the transport
/// needs.  Each visit reads the type byte and the BAR/offset/length words that
/// follow it, all in configuration space.
fn find_capabilities() -> (u8, u8) {
    let mut pointer = cfg_byte(CFG_CAP_POINTER);
    let mut common_bar = 0;
    let mut notify_multiplier = 0;
    let mut found = 0u8;
    let mut walked = 0u8;
    while pointer != 0 && walked < 8 {
        let cfg_type = cfg_byte(pointer as usize + 3);
        let bar = cfg_byte(pointer as usize + 4);
        let region_offset = cfg_dword(pointer as usize + 8);
        if cfg_type == VIRTIO_CAP_COMMON && region_offset == COMMON_OFFSET as u32 {
            common_bar = bar;
            found |= 1;
        }
        if cfg_type == VIRTIO_CAP_NOTIFY {
            // The multiplier is the dword after the 16-byte notify structure.
            notify_multiplier = cfg_dword(pointer as usize + 16);
            found |= 2;
        }
        if cfg_type == VIRTIO_CAP_DEVICE {
            found |= 4;
        }
        pointer = cfg_byte(pointer as usize + 1);
        walked += 1;
    }
    put_str(b"virtio caps=");
    put_hex8(found);
    put_str(b" common_bar=");
    put_hex8(common_bar);
    put_str(b" notify_mult=");
    put_hex32(notify_multiplier);
    put(b'\n');
    (common_bar, notify_multiplier as u8)
}

/// Assign the transport BAR and enable the function.  A BAR is sized by
/// writing all ones and counting the low bits the device clears; the original
/// value is restored before the address is chosen.
fn assign_bar() {
    let original_low = cfg_dword(CFG_BAR4);
    let original_high = cfg_dword(CFG_BAR5);
    cfg_write(CFG_BAR4, u32::MAX);
    cfg_write(CFG_BAR5, u32::MAX);
    let mask = ((cfg_dword(CFG_BAR5) as u64) << 32) | cfg_dword(CFG_BAR4) as u64;
    let size = (!(mask & !0xf)) + 1;
    cfg_write(CFG_BAR4, original_low);
    cfg_write(CFG_BAR5, original_high);

    put_str(b"blk bar4 size=");
    put_hex64(size);
    put(b'\n');

    cfg_write(CFG_BAR4, (PCI_MEM_BASE as u32) | (original_low & 0xf));
    cfg_write(CFG_BAR5, (PCI_MEM_BASE >> 32) as u32);
    let command_status = cfg_dword(CFG_COMMAND_STATUS);
    // Command bits 1 and 2: memory space and bus master.  Keep the status
    // word, which holds the capability-list bit, untouched.
    cfg_write(CFG_COMMAND_STATUS, (command_status & 0xffff_0000) | 0x0006);
    put_str(b"blk bar4=");
    put_hex64(((cfg_dword(CFG_BAR5) as u64) << 32) | cfg_dword(CFG_BAR4) as u64);
    put_str(b" cmd=");
    put_hex32(cfg_dword(CFG_COMMAND_STATUS));
    put(b'\n');
}

/// Initialise the block device and read LBA 2, where the EXT4 superblock
/// starts.  Returns the two magic bytes on success.
fn read_superblock() -> (u8, u8) {
    let mmio = DMW_BASE + PCI_MEM_BASE as usize;
    let common = mmio + COMMON_OFFSET;
    let notify = mmio + NOTIFY_OFFSET;
    let device_config = mmio + DEVICE_OFFSET;
    let (_common_bar, notify_multiplier) = find_capabilities();

    // Reset, then acknowledge and announce the driver.
    write8(common, DEVICE_STATUS, 0);
    write8(common, DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);

    // Offer only VERSION_1.  The feature words are selected in two halves.
    write8(common, DEVICE_FEATURE_SELECT, 0);
    let features_low = read32(common, DEVICE_FEATURE);
    write8(common, DEVICE_FEATURE_SELECT, 1);
    let features_high = read32(common, DEVICE_FEATURE);
    put_str(b"blk features=");
    put_hex32(features_high);
    put_str(b":");
    put_hex32(features_low);
    put(b'\n');
    write8(common, DRIVER_FEATURE_SELECT, 0);
    write32(common, DRIVER_FEATURE, 0);
    write8(common, DRIVER_FEATURE_SELECT, 1);
    write32(common, DRIVER_FEATURE, VIRTIO_F_VERSION_1);
    write8(
        common,
        DEVICE_STATUS,
        STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK,
    );
    put_str(b"blk features_ok=");
    put_hex8(read8(common, DEVICE_STATUS));
    put(b'\n');

    // Capacity is the first two dwords of the device config, low word first.
    let capacity = (read32(device_config, 0) as u64) | ((read32(device_config, 4) as u64) << 32);
    put_str(b"blk sectors=");
    put_hex64(capacity);
    put(b'\n');

    // Queue 0: descriptor table, available ring and used ring live at three
    // fixed pages inside the aligned buffer.
    write16(common, QUEUE_SELECT, 0);
    let queue_size = read16(common, QUEUE_SIZE);
    let notify_offset = read16(common, QUEUE_NOTIFY_OFF);
    put_str(b"blk queue_size=");
    put_hex16(queue_size);
    put_str(b" notify_off=");
    put_hex16(notify_offset);
    put(b'\n');

    let queue = (&raw mut QUEUE) as usize;
    let descriptors = physical(queue);
    let available = physical(queue + 0x1000);
    let used = physical(queue + 0x2000);
    write64(common, QUEUE_DESC, descriptors);
    write64(common, QUEUE_DRIVER, available);
    write64(common, QUEUE_DEVICE, used);
    write16(common, QUEUE_ENABLE, 1);
    write8(
        common,
        DEVICE_STATUS,
        STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
    );

    // One read request: header (device reads), data (device writes), status
    // (device writes).  EXT4's superblock starts at byte 1024, LBA 2.
    let header = physical((&raw mut REQUEST_HEADER) as usize);
    let data = physical((&raw mut REQUEST_DATA) as usize);
    let status = physical((&raw mut REQUEST_STATUS) as usize);
    unsafe {
        core::ptr::write_bytes(&raw mut REQUEST_HEADER, 0, 1);
        let h = (&raw mut REQUEST_HEADER) as *mut u8;
        *h = 0; // VIRTIO_BLK_T_IN
        for i in 0..8 {
            *h.add(8 + i) = (2u64 >> (8 * i)) as u8;
        }
        *((&raw mut REQUEST_STATUS) as *mut u8) = 0xff;

        core::ptr::write_bytes(queue as *mut u8, 0, 4096);
        let d = queue as *mut u8;
        core::ptr::copy_nonoverlapping(header.to_le_bytes().as_ptr(), d.add(0), 8);
        core::ptr::copy_nonoverlapping(16u32.to_le_bytes().as_ptr(), d.add(8), 4);
        core::ptr::copy_nonoverlapping(1u16.to_le_bytes().as_ptr(), d.add(12), 2); // NEXT
        core::ptr::copy_nonoverlapping(1u16.to_le_bytes().as_ptr(), d.add(14), 2); // next = 1
        core::ptr::copy_nonoverlapping(data.to_le_bytes().as_ptr(), d.add(16), 8);
        core::ptr::copy_nonoverlapping(512u32.to_le_bytes().as_ptr(), d.add(24), 4);
        core::ptr::copy_nonoverlapping(3u16.to_le_bytes().as_ptr(), d.add(28), 2); // NEXT | WRITE
        core::ptr::copy_nonoverlapping(2u16.to_le_bytes().as_ptr(), d.add(30), 2); // next = 2
        core::ptr::copy_nonoverlapping(status.to_le_bytes().as_ptr(), d.add(32), 8);
        core::ptr::copy_nonoverlapping(1u32.to_le_bytes().as_ptr(), d.add(40), 4);
        core::ptr::copy_nonoverlapping(2u16.to_le_bytes().as_ptr(), d.add(44), 2); // WRITE

        let a = (queue + 0x1000) as *mut u8;
        core::ptr::copy_nonoverlapping(0u16.to_le_bytes().as_ptr(), a.add(4), 2); // ring[0] = 0
        core::ptr::copy_nonoverlapping(1u16.to_le_bytes().as_ptr(), a.add(2), 2); // idx = 1
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);

    // Ring the doorbell and wait for the used ring to advance.  A bounded
    // spin keeps a device that never answers from hanging the observation.
    write16(notify, notify_offset as usize * notify_multiplier as usize, 0);
    let used = queue + 0x2000;
    let mut completion = 0u16;
    let mut spins = 0u64;
    while completion == 0 && spins < 200_000_000 {
        completion = read16(used, 2);
        spins += 1;
    }
    put_str(b"blk used=");
    put_hex16(completion);
    put_str(b" spins=");
    put_hex64(spins);
    put_str(b" status=");
    put_hex8(unsafe { *((&raw const REQUEST_STATUS) as *const u8) });
    put(b'\n');

    // The superblock's magic is at bytes 0x38 and 0x39, little endian.
    (
        unsafe { *((&raw const REQUEST_DATA) as *const u8).add(0x38) },
        unsafe { *((&raw const REQUEST_DATA) as *const u8).add(0x39) },
    )
}

fn scan_pci() {
    put_str(b"PCI bus 0:");
    for device in 0..32u8 {
        let at = ECAM_BASE + ((device as usize) << 15);
        let id = unsafe { core::ptr::read_volatile(at as *const u32) };
        if id != u32::MAX && id != 0 {
            put_str(b" dev ");
            put_hex8(device);
            put_str(b" id ");
            put_hex32(id);
        }
    }
    put(b'\n');
}

#[unsafe(no_mangle)]
extern "C" fn la_handshake() {
    put_str(b"Ciallo LoongArch bring-up\n");
    scan_pci();
    assign_bar();
    let (low, high) = read_superblock();
    put_str(b"ext4 magic=");
    put_hex8(high);
    put_hex8(low);
    put(b'\n');
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
