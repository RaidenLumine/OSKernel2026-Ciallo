//! la-kernel/src/main.rs
//!
//! LoongArch64 bring-up image.
//!
//! This image is the second step of RFC 0027: it boots QEMU's LoongArch virt
//! machine, drives the runner's virtio-blk PCI function, mounts its EXT4
//! volume through the tree's own filesystem crate, loads a native LoongArch
//! ELF from `/basic`, and runs it through a `syscall` trap handler.  The
//! machine code is entered in the same privilege level as the kernel (PLV0)
//! and the ELF is relocated into the cached direct-mapping window, because
//! the LoongArch paging root is not ported yet.  That is a bring-up boundary,
//! not a claim of user isolation or of a contest score.
//!
//! The host build is only a typecheck: cargo's workspace gate builds every
//! member on x86_64, where none of the machine code below may exist.

#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
use alloc::sync::Arc;
#[cfg(target_os = "none")]
use alloc::vec::Vec;
#[cfg(target_os = "none")]
use block::BlockDevice;
#[cfg(target_os = "none")]
use block::QueuedBlockDevice;
#[cfg(target_os = "none")]
use core::alloc::GlobalAlloc;
#[cfg(target_os = "none")]
use core::sync::atomic::AtomicU64;
#[cfg(target_os = "none")]
use core::sync::atomic::AtomicUsize;
#[cfg(target_os = "none")]
use core::sync::atomic::Ordering;
#[cfg(target_os = "none")]
use fs::NodeKind;
#[cfg(target_os = "none")]
use fs::VNode;
#[cfg(target_os = "none")]
use fs::ext4::Ext4Volume;
#[cfg(target_os = "none")]
use fs::filesystem::FileSystem;

// QEMU's device tree answers, measured on the runner image by earlier commits:
// a NS16550A at 0x1fe001e0, PCIe ECAM at 0x20000000, a PCI memory window at
// 0x40000000, and a cached direct-mapping window at DMW_BASE + physical.
#[cfg(target_os = "none")]
const SERIAL_BASE: usize = 0x1fe001e0;
#[cfg(target_os = "none")]
const ECAM_BASE: usize = 0x20000000;
#[cfg(target_os = "none")]
const PCI_MEM_BASE: u64 = 0x4000_0000;
#[cfg(target_os = "none")]
const DMW_BASE: usize = 0x9000_0000_0000_0000;

// The relocated image and its stack.  Both are below the 128 MiB the runner
// gives LoongArch, and above the kernel's own text, heap and queues.
#[cfg(target_os = "none")]
const USER_BASE: usize = 0x9000_0000_0100_0000;
#[cfg(target_os = "none")]
const USER_STACK_TOP: usize = 0x9000_0000_0200_0000;

#[cfg(target_os = "none")]
core::arch::global_asm!(
    r#"
    .section .text
    .global _start
_start:
    la.local $sp, stack_top
    bl la_main
1:
    b 1b

    .balign 512
    .global exception_vectors
exception_vectors:
    .rept 64
    b la_exception
    .fill 508, 1, 0
    .endr

    .global la_install_exception
la_install_exception:
    la.local $t0, exception_vectors
    csrwr $t0, 0xc
    li.w $t1, 0x70000
    csrwr $t1, 0x4
    jirl $zero, $ra, 0

    .global la_enter
la_enter:
    move $sp, $a1
    jirl $zero, $a0, 0

    .global la_exception
la_exception:
    la.local $t0, exception_frame
    st.d $t0, $t0, 96
    la.local $t0, exception_frame
    st.d $t1, $t0, 104
    st.d $r1, $t0, 8
    st.d $r2, $t0, 16
    st.d $r3, $t0, 24
    st.d $r4, $t0, 32
    st.d $r5, $t0, 40
    st.d $r6, $t0, 48
    st.d $r7, $t0, 56
    st.d $r8, $t0, 64
    st.d $r9, $t0, 72
    st.d $r10, $t0, 80
    st.d $r11, $t0, 88
    st.d $r14, $t0, 112
    st.d $r15, $t0, 120
    st.d $r16, $t0, 128
    st.d $r17, $t0, 136
    st.d $r18, $t0, 144
    st.d $r19, $t0, 152
    st.d $r20, $t0, 160
    st.d $r21, $t0, 168
    st.d $r22, $t0, 176
    st.d $r23, $t0, 184
    st.d $r24, $t0, 192
    st.d $r25, $t0, 200
    st.d $r26, $t0, 208
    st.d $r27, $t0, 216
    st.d $r28, $t0, 224
    st.d $r29, $t0, 232
    st.d $r30, $t0, 240
    st.d $r31, $t0, 248
    csrrd $t1, 0x6
    st.d $t1, $t0, 256
    csrrd $t1, 0x1
    st.d $t1, $t0, 264
    csrrd $t1, 0x5
    st.d $t1, $t0, 272
    move $a0, $t0
    bl handle_exception
    la.local $t0, exception_frame
    ld.d $r1, $t0, 8
    ld.d $r2, $t0, 16
    ld.d $r3, $t0, 24
    ld.d $r4, $t0, 32
    ld.d $r5, $t0, 40
    ld.d $r6, $t0, 48
    ld.d $r7, $t0, 56
    ld.d $r8, $t0, 64
    ld.d $r9, $t0, 72
    ld.d $r10, $t0, 80
    ld.d $r11, $t0, 88
    ld.d $t2, $t0, 256
    csrwr $t2, 0x6
    ld.d $r14, $t0, 112
    ld.d $r15, $t0, 120
    ld.d $r16, $t0, 128
    ld.d $r17, $t0, 136
    ld.d $r18, $t0, 144
    ld.d $r19, $t0, 152
    ld.d $r20, $t0, 160
    ld.d $r21, $t0, 168
    ld.d $r22, $t0, 176
    ld.d $r23, $t0, 184
    ld.d $r24, $t0, 192
    ld.d $r25, $t0, 200
    ld.d $r26, $t0, 208
    ld.d $r27, $t0, 216
    ld.d $r28, $t0, 224
    ld.d $r29, $t0, 232
    ld.d $r30, $t0, 240
    ld.d $r31, $t0, 248
    ld.d $t1, $t0, 104
    ld.d $t0, $t0, 96
    ertn

    .section .bss
    .align 16
    .global la_stack
la_stack:
    .space 65536
    .global stack_top
stack_top:
    .align 16
    .global exception_frame
exception_frame:
    .space 280
"#
);

#[cfg(target_os = "none")]
const HEAP_SIZE: usize = 8 * 1024 * 1024;

#[cfg(target_os = "none")]
#[repr(C, align(4096))]
struct Heap([u8; HEAP_SIZE]);

#[cfg(target_os = "none")]
static mut HEAP: Heap = Heap([0; HEAP_SIZE]);
#[cfg(target_os = "none")]
static HEAP_CURSOR: AtomicUsize = AtomicUsize::new(0);

#[cfg(target_os = "none")]
struct BumpAllocator;

#[cfg(target_os = "none")]
#[global_allocator]
static ALLOCATOR: BumpAllocator = BumpAllocator;

// SAFETY: a bump allocator returns distinct, page-aligned storage from one
// static heap until it is exhausted; it never hands a live block twice, which
// is the contract `GlobalAlloc` requires.
#[cfg(target_os = "none")]
unsafe impl GlobalAlloc for BumpAllocator {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // SAFETY: the heap is a static, page-aligned array and this is the
        // only cursor that carves it; failure is reported as a null pointer
        // rather than by wrapping past its end.
        let base = (&raw mut HEAP) as *mut u8 as usize;
        let mut cursor = HEAP_CURSOR.load(Ordering::Relaxed);
        loop {
            let start = (cursor + layout.align() - 1) & !(layout.align() - 1);
            let Some(end) = start.checked_add(layout.size()) else {
                return core::ptr::null_mut();
            };
            if end > HEAP_SIZE {
                return core::ptr::null_mut();
            }
            match HEAP_CURSOR.compare_exchange_weak(
                cursor,
                end,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return (base + start) as *mut u8,
                Err(current) => cursor = current,
            }
        }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: core::alloc::Layout) {
        // A single-shot bring-up heap never returns storage.  Refusing to
        // reuse a freed block is safer than handing the same bytes to two
        // live allocations when the Rust libraries free in an order this
        // image does not measure.
    }
}

#[cfg(target_os = "none")]
const HEX: &[u8] = b"0123456789abcdef";
#[cfg(target_os = "none")]
const BLK_DEVICE: u8 = 2;
#[cfg(target_os = "none")]
const CFG_COMMAND_STATUS: usize = 0x04;
#[cfg(target_os = "none")]
const CFG_BAR4: usize = 0x20;
#[cfg(target_os = "none")]
const CFG_BAR5: usize = 0x24;
#[cfg(target_os = "none")]
const CFG_CAP_POINTER: usize = 0x34;
#[cfg(target_os = "none")]
const VIRTIO_CAP_COMMON: u8 = 1;
#[cfg(target_os = "none")]
const VIRTIO_CAP_NOTIFY: u8 = 2;
#[cfg(target_os = "none")]
const VIRTIO_CAP_DEVICE: u8 = 4;
#[cfg(target_os = "none")]
const COMMON_OFFSET: usize = 0x0000;
#[cfg(target_os = "none")]
const NOTIFY_OFFSET: usize = 0x3000;
#[cfg(target_os = "none")]
const DEVICE_OFFSET: usize = 0x2000;
#[cfg(target_os = "none")]
const DEVICE_FEATURE_SELECT: usize = 0x00;
#[cfg(target_os = "none")]
const DRIVER_FEATURE_SELECT: usize = 0x08;
#[cfg(target_os = "none")]
const DRIVER_FEATURE: usize = 0x0c;
#[cfg(target_os = "none")]
const DEVICE_STATUS: usize = 0x14;
#[cfg(target_os = "none")]
const QUEUE_SELECT: usize = 0x16;
#[cfg(target_os = "none")]
const QUEUE_SIZE: usize = 0x18;
#[cfg(target_os = "none")]
const QUEUE_ENABLE: usize = 0x1c;
#[cfg(target_os = "none")]
const QUEUE_NOTIFY_OFF: usize = 0x1e;
#[cfg(target_os = "none")]
const QUEUE_DESC: usize = 0x20;
#[cfg(target_os = "none")]
const QUEUE_DRIVER: usize = 0x28;
#[cfg(target_os = "none")]
const QUEUE_DEVICE: usize = 0x30;
#[cfg(target_os = "none")]
const VIRTIO_F_VERSION_1: u32 = 1;
#[cfg(target_os = "none")]
const STATUS_ACKNOWLEDGE: u8 = 1;
#[cfg(target_os = "none")]
const STATUS_DRIVER: u8 = 2;
#[cfg(target_os = "none")]
const STATUS_FEATURES_OK: u8 = 8;
#[cfg(target_os = "none")]
const STATUS_DRIVER_OK: u8 = 4;

// Three page-aligned regions: descriptor table, available ring, used ring.
// A single-page buffer let the linker place another static at +0x1000, which
// the device then read as the available ring.
#[cfg(target_os = "none")]
const QUEUE_BYTES: usize = 3 * 4096;
#[cfg(target_os = "none")]
#[repr(C, align(4096))]
struct QueuePage([u8; QUEUE_BYTES]);
#[cfg(target_os = "none")]
static mut QUEUE: QueuePage = QueuePage([0; QUEUE_BYTES]);
#[cfg(target_os = "none")]
static mut REQUEST_HEADER: [u8; 16] = [0; 16];
#[cfg(target_os = "none")]
static mut REQUEST_DATA: [u8; 512] = [0; 512];
#[cfg(target_os = "none")]
static mut REQUEST_STATUS: [u8; 1] = [0];
#[cfg(target_os = "none")]
static CAPACITY: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "none")]
static NEXT_REQUEST: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);

#[cfg(target_os = "none")]
#[derive(Clone, Copy)]
struct Io {
    notify: usize,
    notify_multiplier: usize,
    notify_offset: usize,
}
#[cfg(target_os = "none")]
static mut IO: Io = Io {
    notify: 0,
    notify_multiplier: 0,
    notify_offset: 0,
};

#[cfg(target_os = "none")]
#[repr(C)]
struct Frame {
    regs: [u64; 32],
    era: u64,
    prmd: u64,
    estat: u64,
}

#[cfg(target_os = "none")]
unsafe extern "C" {
    fn la_install_exception();
    fn la_enter(entry: u64, stack: u64) -> !;
}

#[cfg(target_os = "none")]
fn put(byte: u8) {
    // SAFETY: this is the QEMU virt NS16550A data register measured in the
    // previous bring-up commit; one volatile byte is one write to it.
    unsafe { core::ptr::write_volatile(SERIAL_BASE as *mut u8, byte) }
}

#[cfg(target_os = "none")]
fn put_str(bytes: &[u8]) {
    for &byte in bytes {
        put(byte)
    }
}

#[cfg(target_os = "none")]
fn put_hex8(value: u8) {
    put(HEX[(value >> 4) as usize]);
    put(HEX[(value & 0xf) as usize]);
}

#[cfg(target_os = "none")]
fn put_hex16(value: u16) {
    put_hex8((value >> 8) as u8);
    put_hex8(value as u8);
}

#[cfg(target_os = "none")]
fn put_hex32(value: u32) {
    put_hex16((value >> 16) as u16);
    put_hex16(value as u16);
}

#[cfg(target_os = "none")]
fn put_hex64(value: u64) {
    put_hex32((value >> 32) as u32);
    put_hex32(value as u32);
}

#[cfg(target_os = "none")]
fn cfg_address(offset: usize) -> usize {
    ECAM_BASE + ((BLK_DEVICE as usize) << 15) + offset
}

#[cfg(target_os = "none")]
fn cfg_dword(offset: usize) -> u32 {
    // SAFETY: the ECAM window and device number were measured from the
    // runner's device tree and PCI walk; the offsets below stay in a
    // function's 4096-byte configuration space.
    unsafe { core::ptr::read_volatile(cfg_address(offset) as *const u32) }
}

#[cfg(target_os = "none")]
fn cfg_write(offset: usize, value: u32) {
    // SAFETY: as above, this is one aligned dword in the probed function's
    // configuration space.
    unsafe { core::ptr::write_volatile(cfg_address(offset) as *mut u32, value) }
}

#[cfg(target_os = "none")]
fn cfg_byte(offset: usize) -> u8 {
    // SAFETY: as above, one byte in the same configuration space.
    unsafe { core::ptr::read_volatile(cfg_address(offset) as *const u8) }
}

#[cfg(target_os = "none")]
fn read8(base: usize, offset: usize) -> u8 {
    // SAFETY: callers pass the BAR window and an in-window capability offset.
    unsafe { core::ptr::read_volatile((base + offset) as *const u8) }
}

#[cfg(target_os = "none")]
fn read16(base: usize, offset: usize) -> u16 {
    // SAFETY: callers pass aligned virtio register offsets inside the BAR.
    unsafe { core::ptr::read_volatile((base + offset) as *const u16) }
}

#[cfg(target_os = "none")]
fn read32(base: usize, offset: usize) -> u32 {
    // SAFETY: callers pass aligned virtio register offsets inside the BAR.
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}

#[cfg(target_os = "none")]
fn write8(base: usize, offset: usize, value: u8) {
    // SAFETY: callers pass the BAR window and an in-window capability offset.
    unsafe { core::ptr::write_volatile((base + offset) as *mut u8, value) }
}

#[cfg(target_os = "none")]
fn write16(base: usize, offset: usize, value: u16) {
    // SAFETY: callers pass aligned virtio register offsets inside the BAR.
    unsafe { core::ptr::write_volatile((base + offset) as *mut u16, value) }
}

#[cfg(target_os = "none")]
fn write32(base: usize, offset: usize, value: u32) {
    // SAFETY: callers pass aligned virtio register offsets inside the BAR.
    unsafe { core::ptr::write_volatile((base + offset) as *mut u32, value) }
}

#[cfg(target_os = "none")]
fn write64(base: usize, offset: usize, value: u64) {
    // SAFETY: callers pass aligned virtio register offsets inside the BAR.
    unsafe { core::ptr::write_volatile((base + offset) as *mut u64, value) }
}

/// Turn a direct-mapping virtual address back into the physical address the
/// virtio device expects in its descriptor table.
#[cfg(target_os = "none")]
fn physical(address: usize) -> u64 {
    (address - DMW_BASE) as u64
}

#[cfg(target_os = "none")]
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
    cfg_write(CFG_COMMAND_STATUS, (command_status & 0xffff_0000) | 0x0006);
}

/// Walk the capability list, assign the BAR, negotiate VERSION_1 and set up
/// queue 0.  Every offset printed here is read from the device.
#[cfg(target_os = "none")]
fn virtio_blk_init() -> Io {
    assign_bar();

    let mut pointer = cfg_byte(CFG_CAP_POINTER);
    let mut common_bar = 0u8;
    let mut notify_multiplier = 0u32;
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

    let mmio = DMW_BASE + PCI_MEM_BASE as usize;
    let common = mmio + COMMON_OFFSET;
    let device_config = mmio + DEVICE_OFFSET;
    write8(common, DEVICE_STATUS, 0);
    write8(common, DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);
    write8(common, DEVICE_FEATURE_SELECT, 0);
    write32(common, DRIVER_FEATURE_SELECT, 0);
    write32(common, DRIVER_FEATURE, 0);
    write8(common, DEVICE_FEATURE_SELECT, 1);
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

    let capacity = (read32(device_config, 0) as u64) | ((read32(device_config, 4) as u64) << 32);
    CAPACITY.store(capacity, Ordering::Relaxed);
    put_str(b"blk sectors=");
    put_hex64(capacity);
    put(b'\n');

    write16(common, QUEUE_SELECT, 0);
    let queue_size = read16(common, QUEUE_SIZE);
    let notify_offset = read16(common, QUEUE_NOTIFY_OFF) as usize;
    // SAFETY: the queue page is a static, page-aligned buffer and these are
    // the three physical addresses the device will be told to use.
    let queue = (&raw mut QUEUE) as *mut u8 as usize;
    write64(common, QUEUE_DESC, physical(queue));
    write64(common, QUEUE_DRIVER, physical(queue + 0x1000));
    write64(common, QUEUE_DEVICE, physical(queue + 0x2000));
    write16(common, QUEUE_ENABLE, 1);
    write8(
        common,
        DEVICE_STATUS,
        STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
    );
    put_str(b"blk queue_size=");
    put_hex16(queue_size);
    put_str(b" notify_off=");
    put_hex16(notify_offset as u16);
    put(b'\n');

    Io {
        notify: mmio + NOTIFY_OFFSET,
        notify_multiplier: notify_multiplier as usize,
        notify_offset,
    }
}

/// Read one 512-byte sector into `destination`.  The header, data and status
/// buffers are static so the device can write them after this call publishes
/// the descriptors.
#[cfg(target_os = "none")]
fn blk_read_one(io: Io, lba: u64, destination: *mut u8) -> abi::Result<()> {
    // SAFETY: the three buffers are statics of the sizes the virtio block
    // protocol fixes; this call is the only publisher of their descriptors.
    unsafe {
        let header = (&raw mut REQUEST_HEADER).cast::<u8>();
        core::ptr::write_bytes(header, 0, 16);
        *header = 0; // VIRTIO_BLK_T_IN
        for i in 0..8 {
            *header.add(8 + i) = (lba >> (8 * i)) as u8;
        }
        *(&raw mut REQUEST_STATUS).cast::<u8>() = 0xff;

        let queue = (&raw mut QUEUE) as *mut u8;
        core::ptr::write_bytes(queue, 0, 4096);
        let descriptors = queue;
        let header_addr = physical((&raw mut REQUEST_HEADER) as usize).to_le_bytes();
        let data_addr = physical((&raw mut REQUEST_DATA) as usize).to_le_bytes();
        let status_addr = physical((&raw mut REQUEST_STATUS) as usize).to_le_bytes();
        core::ptr::copy_nonoverlapping(header_addr.as_ptr(), descriptors.add(0), 8);
        core::ptr::copy_nonoverlapping(16u32.to_le_bytes().as_ptr(), descriptors.add(8), 4);
        core::ptr::copy_nonoverlapping(1u16.to_le_bytes().as_ptr(), descriptors.add(12), 2);
        core::ptr::copy_nonoverlapping(1u16.to_le_bytes().as_ptr(), descriptors.add(14), 2);
        core::ptr::copy_nonoverlapping(data_addr.as_ptr(), descriptors.add(16), 8);
        core::ptr::copy_nonoverlapping(512u32.to_le_bytes().as_ptr(), descriptors.add(24), 4);
        core::ptr::copy_nonoverlapping(3u16.to_le_bytes().as_ptr(), descriptors.add(28), 2);
        core::ptr::copy_nonoverlapping(2u16.to_le_bytes().as_ptr(), descriptors.add(30), 2);
        core::ptr::copy_nonoverlapping(status_addr.as_ptr(), descriptors.add(32), 8);
        core::ptr::copy_nonoverlapping(1u32.to_le_bytes().as_ptr(), descriptors.add(40), 4);
        core::ptr::copy_nonoverlapping(2u16.to_le_bytes().as_ptr(), descriptors.add(44), 2);
        let available = queue.add(0x1000);
        // Ring slots are descriptor 0, which this call rebuilds.  `idx` is the
        // count of published buffers, so it starts at one and advances on
        // every request or the device sees no new work.
        let next = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        core::ptr::copy_nonoverlapping(
            0u16.to_le_bytes().as_ptr(),
            available.add(4 + (next as usize % 256) * 2),
            2,
        );
        core::ptr::copy_nonoverlapping((next + 1).to_le_bytes().as_ptr(), available.add(2), 2);
    }
    let used = (&raw mut QUEUE) as *mut u8 as usize + 0x2000;
    let start_used = read16(used, 2);
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    write16(io.notify, io.notify_offset * io.notify_multiplier, 0);

    // The used ring's `idx` is cumulative: waiting for a nonzero value returns
    // immediately on every request after the first, reading the previous
    // request's status before the device wrote this one.  Wait for it to move.
    let mut completion = start_used;
    let mut spins = 0u64;
    while completion == start_used && spins < 200_000_000 {
        completion = read16(used, 2);
        spins += 1;
    }
    // SAFETY: the status byte is a static the device wrote before the used
    // ring advanced, and the caller owns `destination` for this call.
    unsafe {
        if completion == 0 || *(&raw const REQUEST_STATUS).cast::<u8>() != 0 {
            return Err(abi::Error::DeviceError);
        }
        core::ptr::copy_nonoverlapping((&raw const REQUEST_DATA).cast::<u8>(), destination, 512);
    }
    Ok(())
}

#[cfg(target_os = "none")]
struct LaBlockDevice;

#[cfg(target_os = "none")]
impl BlockDevice for LaBlockDevice {
    fn name(&self) -> &str {
        "virtio-blk-pci"
    }
    fn block_count(&self) -> u64 {
        CAPACITY.load(Ordering::Relaxed)
    }
    fn is_read_only(&self) -> bool {
        true
    }
    fn read_blocks(&self, lba: u64, buffer: &mut [u8]) -> abi::Result<()> {
        // SAFETY: the transport was initialised once before this device was
        // handed to the filesystem, and the single completion path reuses no
        // descriptor while a request is outstanding.
        let io = unsafe { IO };
        for (index, chunk) in buffer.chunks_mut(512).enumerate() {
            blk_read_one(io, lba + index as u64, chunk.as_mut_ptr())?;
        }
        Ok(())
    }
    fn write_blocks(&self, _lba: u64, _data: &[u8]) -> abi::Result<()> {
        Err(abi::Error::PermissionDenied)
    }
}

#[cfg(target_os = "none")]
impl QueuedBlockDevice for LaBlockDevice {
    fn as_block_device(&self) -> &dyn BlockDevice {
        self
    }
}

#[cfg(target_os = "none")]
fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

#[cfg(target_os = "none")]
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(target_os = "none")]
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// Relocate a native LoongArch ELF into the direct-mapping window and enter
/// it.  The linked base is removed by moving every `PT_LOAD` by the same page
/// delta, the same trick the RISC-V contest path uses for runner-supplied PIE.
#[cfg(target_os = "none")]
fn run_elf(bytes: &[u8], name: &str) {
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" {
        put_str(b"not an elf image\n");
        return;
    }
    if u16_at(bytes, 18) != Some(258) {
        put_str(b"elf built for another machine\n");
        return;
    }
    let Some(entry_offset) = u64_at(bytes, 24) else {
        return;
    };
    let Some(phoff) = u64_at(bytes, 32) else {
        return;
    };
    if u16_at(bytes, 54) != Some(56) {
        return;
    }
    let Some(phnum) = u16_at(bytes, 56) else {
        return;
    };
    let mut linked_base = usize::MAX;
    for index in 0..phnum as usize {
        let Some(at) = phoff.checked_add(index as u64 * 56).map(|at| at as usize) else {
            return;
        };
        if u32_at(bytes, at) != Some(1) {
            continue;
        }
        if let Some(vaddr) = u64_at(bytes, at + 16) {
            linked_base = linked_base.min(vaddr as usize);
        }
    }
    if linked_base == usize::MAX || linked_base > USER_BASE {
        return;
    }
    let delta = USER_BASE - linked_base;
    for index in 0..phnum as usize {
        let Some(at) = phoff.checked_add(index as u64 * 56).map(|at| at as usize) else {
            return;
        };
        if u32_at(bytes, at) != Some(1) {
            continue;
        }
        let (Some(offset), Some(vaddr), Some(filesz), Some(memsz)) = (
            u64_at(bytes, at + 8),
            u64_at(bytes, at + 16),
            u64_at(bytes, at + 32),
            u64_at(bytes, at + 40),
        ) else {
            return;
        };
        let (Some(offset), Some(filesz), Some(memsz)) = (
            usize::try_from(offset).ok(),
            usize::try_from(filesz).ok(),
            usize::try_from(memsz).ok(),
        ) else {
            return;
        };
        let Some(end) = offset.checked_add(filesz) else {
            return;
        };
        let Some(source) = bytes.get(offset..end) else {
            return;
        };
        let destination = (vaddr as usize).checked_add(delta).unwrap_or(0);
        if destination < DMW_BASE || memsz < filesz {
            return;
        }
        // SAFETY: the ELF is trusted contest-style input, the destination is
        // inside the direct-mapping window, and the loader is the only writer
        // before the program is entered.
        unsafe {
            core::ptr::copy_nonoverlapping(source.as_ptr(), destination as *mut u8, filesz);
            core::ptr::write_bytes((destination + filesz) as *mut u8, 0, memsz - filesz);
        }
    }
    // SAFETY: installed once before the first program is entered; the vector
    // table and its saved frame are static, aligned memory.
    unsafe { la_install_exception() };
    put_str(b"========== START ");
    put_str(name.as_bytes());
    put_str(b" ==========\n");
    // SAFETY: the ELF's entry and the reserved stack are inside QEMU's RAM;
    // this call never returns, and SYSCALL exits are handled by the vector
    // table installed above.
    unsafe {
        la_enter(
            (entry_offset as usize + delta) as u64,
            USER_STACK_TOP as u64,
        )
    };
}

/// Bytes of a 59-byte LoongArch program assembled by the official musl
/// cross-compiler.  It calls `write(1, ...)` then `exit(0)` and is used only
/// when the attached image has no native LoongArch ELF, so bring-up remains
/// observable on the local RISC-V-only `fs.img`.
#[cfg(target_os = "none")]
const SELFTEST_CODE: &[u8] = &[
    0x04, 0x04, 0x80, 0x03, 0x05, 0x00, 0x00, 0x1a, 0xa5, 0xa0, 0xc0, 0x02, 0x06, 0x4c, 0x80, 0x03,
    0x0b, 0x00, 0x81, 0x03, 0x00, 0x00, 0x2b, 0x00, 0x04, 0x00, 0x15, 0x00, 0x0b, 0x74, 0x81, 0x03,
    0x00, 0x00, 0x2b, 0x00, 0x00, 0x00, 0x00, 0x50, b'L', b'A', b' ', b'u', b's', b'e', b'r', b's',
    b'p', b'a', b'c', b'e', b' ', b'h', b'e', b'l', b'l', b'o', b'\n',
];

#[cfg(target_os = "none")]
fn selftest_elf() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(64 + 56 + SELFTEST_CODE.len());
    let code_offset = (64 + 56) as u64;
    bytes.extend_from_slice(b"\x7fELF");
    bytes.push(2); // ELFCLASS64
    bytes.push(1); // little endian
    bytes.push(1); // version
    bytes.push(0); // System V ABI
    bytes.extend_from_slice(&[0; 8]);
    bytes.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    bytes.extend_from_slice(&258u16.to_le_bytes()); // EM_LOONGARCH
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&(USER_BASE as u64).to_le_bytes()); // e_entry
    bytes.extend_from_slice(&64u64.to_le_bytes()); // e_phoff
    bytes.extend_from_slice(&0u64.to_le_bytes()); // e_shoff
    bytes.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    bytes.extend_from_slice(&64u16.to_le_bytes());
    bytes.extend_from_slice(&56u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    // One PT_LOAD for the code.  `p_offset` skips the header and program
    // header: the loader copies the segment to `e_entry`, and copying the ELF
    // header there made the CPU execute `\x7fELF` (EXCCODE_INE) instead.
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&5u32.to_le_bytes()); // R|X for this trusted image
    bytes.extend_from_slice(&code_offset.to_le_bytes());
    bytes.extend_from_slice(&(USER_BASE as u64).to_le_bytes());
    bytes.extend_from_slice(&(USER_BASE as u64).to_le_bytes());
    bytes.extend_from_slice(&(SELFTEST_CODE.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&(SELFTEST_CODE.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&4096u64.to_le_bytes());
    bytes.extend_from_slice(SELFTEST_CODE);
    bytes
}

#[cfg(target_os = "none")]
fn scan_basic(volume: &Arc<Ext4Volume>) {
    let mut names = Vec::new();
    for index in 0..64 {
        let Ok(entry) = volume.read_dir("/basic", index) else {
            break;
        };
        if entry.kind != NodeKind::File || entry.size < 1024 {
            continue;
        }
        put_str(b"basic/");
        put_str(entry.name.as_bytes());
        put_str(b" size=");
        put_hex32(entry.size as u32);
        put(b'\n');
        names.push(entry.name);
    }

    for name in &names {
        let path = alloc::format!("/basic/{}", name);
        let Ok(node) = volume.lookup(&path) else {
            continue;
        };
        let mut header = [0u8; 64];
        if node.read(0, &mut header).is_err() || &header[..4] != b"\x7fELF" {
            continue;
        }
        if u16_at(&header, 18) != Some(258) {
            continue;
        }
        let Ok(bytes) = read_whole(&*node, node.size()) else {
            continue;
        };
        put_str(b"running native elf /basic/");
        put_str(name.as_bytes());
        put(b'\n');
        run_elf(&bytes, name);
        return;
    }

    // The local fs.img carries RISC-V ELFs only.  Run the assembled native
    // program instead so this boot proves the ELF and syscall path anyway.
    put_str(b"no native loongarch elf on this disk; using assembled selftest\n");
    let bytes = selftest_elf();
    run_elf(&bytes, "la-selftest");
}

#[cfg(target_os = "none")]
fn read_whole(node: &dyn VNode, size: usize) -> abi::Result<Vec<u8>> {
    let mut bytes = alloc::vec![0; size];
    let mut at = 0;
    while at < size {
        let count = node.read(at as u64, &mut bytes[at..])?;
        if count == 0 {
            return Err(abi::Error::DeviceError);
        }
        at += count;
    }
    Ok(bytes)
}

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
extern "C" fn handle_exception(frame: *mut Frame) {
    // SAFETY: the assembly vector saves its registers into this frame and
    // passes its address as the only argument.
    let frame = unsafe { &mut *frame };
    let code = (frame.estat >> 16) & 0x3f;
    if code != 11 {
        put_str(b"la exception code=");
        put_hex8(code as u8);
        put(b'\n');
        loop {
            core::hint::spin_loop();
        }
    }
    match frame.regs[11] {
        // write(fd, buffer, len): this bring-up has one stdout and no files.
        64 => {
            if frame.regs[4] == 1 {
                // SAFETY: the running ELF handed this buffer and length, and
                // the only writer is the trusted program itself.
                unsafe {
                    let bytes = core::slice::from_raw_parts(
                        frame.regs[5] as *const u8,
                        frame.regs[6] as usize,
                    );
                    put_str(bytes);
                }
                frame.regs[4] = frame.regs[6];
            } else {
                frame.regs[4] = (-9i64) as u64; // -EBADF
            }
        }
        93 => {
            put_str(b"========== END loongarch ==========\n");
            loop {
                core::hint::spin_loop();
            }
        }
        _ => frame.regs[4] = (-38i64) as u64, // -ENOSYS
    }
    // LoongArch's ERA points at the SYSCALL instruction; Linux advances it by
    // four before returning to the caller.
    frame.era += 4;
}

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
extern "C" fn la_main() {
    put_str(b"Ciallo LoongArch ELF bring-up\n");
    let io = virtio_blk_init();
    // SAFETY: `IO` is only read by the one block device created below, after
    // this initialisation has returned.
    unsafe { IO = io };
    let device: Arc<dyn QueuedBlockDevice> = Arc::new(LaBlockDevice);
    let volume = match Ext4Volume::open(device) {
        Ok(volume) => volume,
        Err(error) => {
            put_str(b"ext4 open failed: ");
            put_str(error.as_str().as_bytes());
            put(b'\n');
            return;
        }
    };
    put_str(b"ext4 mounted at /contest\n");
    scan_basic(&volume);
}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    put_str(b"la-kernel panic: ");
    if let Some(message) = info.message().as_str() {
        put_str(message.as_bytes());
    }
    put(b'\n');
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(target_os = "none"))]
fn main() {
    // The host build is a typecheck; none of the machine code above exists
    // here, and the workspace gate only needs this package to compile.
}
