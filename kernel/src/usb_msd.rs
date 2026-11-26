//! kernel/src/usb_msd.rs
//!
//! The USB mass-storage driver: the Bulk-Only Transport over the bulk
//! endpoints, and the SCSI commands a disk is asked with.
//!
//! This is the previous tree's usb_msd.rs, 545 lines, relocated with the
//! controller that carries the transport; what it publishes to is this tree's
//! device list, which `ListBlockDevices` answers from.
//!
//! USB Mass Storage class driver.
//! USB Mass Storage class driver -- Bulk-Only Transport (BOT) + SCSI +
//! BlockDevice.
//!
//! Implements the USB mass storage class (class 0x08, subclass 0x06 SCSI,
//! protocol 0x50 BOT) on top of the xHCI bulk endpoint support.

use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;

use alloc::sync::Arc;

use crate::xhci::with_controller;
use abi::Error;
use abi::Result;
use block::BlockDevice;
use block::DeviceHealth;
use spin::Mutex;

// USB class constants

/// USB mass storage class code.
pub const USB_CLASS_MSC: u8 = 0x08;
/// SCSI transparent command set subclass.
pub const USB_SUBCLASS_SCSI: u8 = 0x06;
/// Bulk-Only Transport protocol.
pub const USB_PROTOCOL_BOT: u8 = 0x50;

// BOT protocol constants

/// Bulk-Only Transport: Command Block Wrapper signature.
const CBW_SIGNATURE: u32 = 0x43425355; // "USBC"
/// Bulk-Only Transport: Command Status Wrapper signature.
const CSW_SIGNATURE: u32 = 0x53425355; // "USBS"

/// CBW flags: direction is device-to-host (IN).
const CBW_DIR_IN: u8 = 0x80;
/// CBW flags: direction is host-to-device (OUT).
const CBW_DIR_OUT: u8 = 0x00;

/// CSW status: command passed.
const CSW_STATUS_PASSED: u8 = 0;
/// CSW status: command failed.
const CSW_STATUS_FAILED: u8 = 1;
/// CSW status: phase error.
const CSW_STATUS_PHASE_ERROR: u8 = 2;

// SCSI command constants

const SCSI_INQUIRY: u8 = 0x12;
const SCSI_TEST_UNIT_READY: u8 = 0x00;
const SCSI_READ_CAPACITY_10: u8 = 0x25;
const SCSI_READ_10: u8 = 0x28;
const SCSI_WRITE_10: u8 = 0x2A;
const SCSI_REQUEST_SENSE: u8 = 0x03;

// CBW / CSW structures

/// Command Block Wrapper (31 bytes, little-endian).
#[repr(C, packed)]
struct Cbw {
    signature: u32,
    tag: u32,
    data_transfer_length: u32,
    flags: u8,
    lun: u8,
    command_length: u8,
    command: [u8; 16],
}

/// Command Status Wrapper (13 bytes, little-endian).
#[repr(C, packed)]
struct Csw {
    signature: u32,
    tag: u32,
    data_residue: u32,
    status: u8,
}

// SCSI command structures

/// SCSI READ CAPACITY(10) response (8 bytes).
#[repr(C, packed)]
struct ScsiReadCapacity10 {
    returned_lba: u32, // last logical block address
    block_length: u32, // bytes per block
}

/// SCSI READ(10) / WRITE(10) command descriptor block (10 bytes).
#[repr(C, packed)]
struct ScsiRw10Cdb {
    opcode: u8,
    flags: u8,
    lba: u32, // big-endian
    group: u8,
    length: u16, // transfer length in blocks, big-endian
    control: u8,
}

// Bulk endpoint info

/// Information about a USB mass storage device's bulk endpoints.
#[derive(Debug, Clone, Copy)]
pub struct MsdBulkEndpoints {
    pub slot_id: u8,
    pub ep_out_addr: u8, // bulk OUT endpoint address
    pub ep_in_addr: u8,  // bulk IN endpoint address
    pub max_packet_size: u16,
}

// MSD state (global singleton)

static MSD_DEVICE: Mutex<Option<MsdDevice>> = Mutex::new(None);

struct MsdDevice {
    endpoints: MsdBulkEndpoints,
    block_size: usize,
    block_count: u64,
    tag: u32, // CBW tag counter
}

// BlockDevice implementation

/// The name this device answers to: in the list a program asks for, and in the
/// removal that takes its row out when the stick is pulled.
///
/// One constant rather than three literals, because the removal matches on this
/// string and a drift between the spellings would be a row that never went
/// away, which is the defect the removal exists to fix.
pub const DEVICE_NAME: &str = "usb-msd";

/// The USB mass storage block device.
pub struct UsbMsdBlockDevice;

impl BlockDevice for UsbMsdBlockDevice {
    fn name(&self) -> &str {
        DEVICE_NAME
    }

    fn block_size(&self) -> usize {
        MSD_DEVICE
            .lock()
            .as_ref()
            .map(|d| d.block_size)
            .unwrap_or(BLOCK_SIZE)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn block_count(&self) -> u64 {
        MSD_DEVICE
            .lock()
            .as_ref()
            .map(|d| d.block_count)
            .unwrap_or(0)
    }

    fn read_blocks(&self, lba: u64, buffer: &mut [u8]) -> Result<()> {
        // Use the real READ CAPACITY block size, not the 512-byte fallback.
        let block_size = self.block_size();
        let nblocks = buffer.len() / block_size;
        let usable = nblocks * block_size;
        scsi_read_10(lba, &mut buffer[..usable])
    }

    fn write_blocks(&self, lba: u64, data: &[u8]) -> Result<()> {
        let block_size = self.block_size();
        let nblocks = data.len() / block_size;
        let usable = nblocks * block_size;
        scsi_write_10(lba, &data[..usable])
    }

    fn flush(&self) -> Result<()> {
        Ok(())
    }

    fn device_health(&self) -> DeviceHealth {
        DeviceHealth::Healthy
    }
}

/// Fallback block size (512 bytes) used before READ CAPACITY has run.
const BLOCK_SIZE: usize = 512;

/// Maximum number of blocks per READ(10)/WRITE(10) CDB.  The transfer-length
/// field is 16 bits, so a single command covers at most 65535 blocks.
const MAX_SCSI_BLOCKS_PER_CDB: usize = 65535;

/// Maximum bytes moved per BOT data-phase transfer.  The xHCI Normal TRB
/// transfer-length field is 17 bits (max 0x1FFFF), so a bulk data stage is
/// chunked below that ceiling.
const MAX_BOT_DATA_CHUNK: usize = 0xFF00;

/// The device's real block size (READ CAPACITY result), or the 512-byte
/// fallback before geometry has been queried.
fn device_block_size() -> usize {
    MSD_DEVICE
        .lock()
        .as_ref()
        .map(|d| d.block_size)
        .unwrap_or(BLOCK_SIZE)
}

// SCSI commands

fn scsi_read_10(lba: u64, buffer: &mut [u8]) -> Result<()> {
    let block_size = device_block_size();
    let total_blocks = buffer.len() / block_size;
    let mut done = 0usize;
    while done < total_blocks {
        // Chunk at the CDB block-count limit (u16 transfer length).
        let chunk = core::cmp::min(MAX_SCSI_BLOCKS_PER_CDB, total_blocks - done);
        let offset = done * block_size;
        let chunk_buf = &mut buffer[offset..offset + chunk * block_size];
        let cdb = ScsiRw10Cdb {
            opcode: SCSI_READ_10,
            flags: 0,
            lba: ((lba + done as u64) as u32).to_be(),
            group: 0,
            length: (chunk as u16).to_be(),
            control: 0,
        };
        // SAFETY: `ScsiRw10Cdb` is `repr(C, packed)` and ten bytes wide, so the
        // transmute to the wire form is the same ten bytes; the compiler checks
        // the sizes agree.
        let cdb_bytes = unsafe { core::mem::transmute::<ScsiRw10Cdb, [u8; 10]>(cdb) };
        bot_transfer(&cdb_bytes, Some(BotData::In(chunk_buf)))?;
        done += chunk;
    }
    Ok(())
}

fn scsi_write_10(lba: u64, data: &[u8]) -> Result<()> {
    let block_size = device_block_size();
    let total_blocks = data.len() / block_size;
    let mut done = 0usize;
    while done < total_blocks {
        let chunk = core::cmp::min(MAX_SCSI_BLOCKS_PER_CDB, total_blocks - done);
        let offset = done * block_size;
        let chunk_data = &data[offset..offset + chunk * block_size];
        let cdb = ScsiRw10Cdb {
            opcode: SCSI_WRITE_10,
            flags: 0,
            lba: ((lba + done as u64) as u32).to_be(),
            group: 0,
            length: (chunk as u16).to_be(),
            control: 0,
        };
        // SAFETY: as `scsi_read_10` -- the same ten-byte packed descriptor.
        let cdb_bytes = unsafe { core::mem::transmute::<ScsiRw10Cdb, [u8; 10]>(cdb) };
        bot_transfer(&cdb_bytes, Some(BotData::Out(chunk_data)))?;
        done += chunk;
    }
    Ok(())
}

fn scsi_test_unit_ready() -> Result<()> {
    // TEST UNIT READY has no data stage.  Asking for a byte here -- which this
    // did -- leaves the device reporting a residue of one for a transfer that
    // should not exist, and relies on the device tolerating the extra phase.
    // The command status wrapper is the whole answer.
    let cdb = [SCSI_TEST_UNIT_READY, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    bot_transfer(&cdb, None)
}

fn scsi_read_capacity() -> Result<(u64, usize)> {
    let cdb = [SCSI_READ_CAPACITY_10, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut resp = [0u8; 8];
    bot_transfer(&cdb, Some(BotData::In(&mut resp)))?;
    // Response is big-endian.
    // SAFETY: the device wrote the 8 bytes of a READ CAPACITY response into
    // `resp`, the buffer `bot_transfer` filled; the copy is what keeps the read
    // independent of the record's alignment.
    let cap = unsafe { core::ptr::read_unaligned(resp.as_ptr() as *const ScsiReadCapacity10) };
    let lba = u32::from_be(cap.returned_lba);
    let block_len = u32::from_be(cap.block_length);
    Ok((lba as u64 + 1, block_len as usize))
}

/// SCSI INQUIRY -- fetch the standard inquiry data (36 bytes).
///
/// Bytes 8..16 carry the vendor ID, 16..32 the product ID, 32..36 the
/// product revision.  Used during init for a one-line identity diagnostic.
fn scsi_inquiry() -> Result<[u8; 36]> {
    // The allocation length is the *two* bytes at 3..5 -- byte 3 its high half,
    // byte 4 its low half -- and byte 5 is the control byte.  This array used
    // to carry the 36 one byte too far right, so the device was asked for zero
    // bytes and answered with status PASSED and a residue of all thirty-six:
    // the thirty-six zeros that the identity line printed as an empty vendor.
    let cdb = [SCSI_INQUIRY, 0, 0, 0, 36, 0, 0, 0, 0, 0];
    let mut resp = [0u8; 36];
    bot_transfer(&cdb, Some(BotData::In(&mut resp)))?;
    Ok(resp)
}

/// SCSI REQUEST SENSE -- return the current sense key (lower 4 bits of
/// byte 2 in the fixed-format sense data).  Used to diagnose why a
/// TEST UNIT READY keeps failing.
fn scsi_request_sense() -> Result<u8> {
    // REQUEST SENSE's allocation length is the single byte 4 -- byte 3 is
    // reserved -- and it had the same one-byte error as INQUIRY above.
    let cdb = [SCSI_REQUEST_SENSE, 0, 0, 0, 18, 0, 0, 0, 0, 0];
    let mut resp = [0u8; 18];
    bot_transfer(&cdb, Some(BotData::In(&mut resp)))?;
    Ok(resp[2] & 0x0F)
}

// Boot-disk probe

/// Return the USB mass storage block device as a boot disk candidate.
///
/// `bring_up` enumerates the device before the driver
/// manager walks the boot-disk fallback chain, so this just checks whether
/// a USB mass storage device was initialised.
pub fn probe_boot_disk() -> Option<Arc<dyn BlockDevice>> {
    // Kick the deferred SCSI geometry probe now that the xHCI controller is
    // globally reachable.  Idempotent, so this is also the fallback trigger
    // for when probe_xhci's own trigger races ahead of it.
    probe_geometry();
    if MSD_DEVICE.lock().is_some() {
        Some(Arc::new(UsbMsdBlockDevice))
    } else {
        None
    }
}

// BOT protocol

/// Perform a BOT transfer: send CBW, transfer data, receive CSW.
///
/// The data stage's direction is carried by the value rather than by a separate
/// flag, so the CBW's direction byte and the transfer cannot disagree -- and an
/// OUT transfer never has to invent a mutable view of the block device's
/// immutable buffer.
enum BotData<'a> {
    /// The device writes into this buffer (CBW flags = IN).
    In(&'a mut [u8]),
    /// The device reads from this buffer (CBW flags = OUT).
    Out(&'a [u8]),
}

fn bot_transfer(cdb: &[u8], data: Option<BotData<'_>>) -> Result<()> {
    let mut device = MSD_DEVICE.lock();
    let dev = device.as_mut().ok_or(Error::InvalidArgument)?;
    let (data_len, direction) = match &data {
        Some(BotData::In(buf)) => (buf.len() as u32, CBW_DIR_IN),
        Some(BotData::Out(buf)) => (buf.len() as u32, CBW_DIR_OUT),
        None => (0, CBW_DIR_OUT),
    };

    dev.tag = dev.tag.wrapping_add(1);

    // Build CBW.
    let mut command = [0u8; 16];
    let cmd_len = cdb.len().min(16) as u8;
    command[..cmd_len as usize].copy_from_slice(&cdb[..cmd_len as usize]);
    let cbw = Cbw {
        signature: CBW_SIGNATURE.to_le(),
        tag: dev.tag,
        data_transfer_length: data_len,
        flags: direction,
        lun: 0, // LUN
        command_length: cmd_len,
        command,
    };
    // SAFETY: `Cbw` is `repr(C, packed)` with fixed byte fields, and the
    // compiler checks that its size is the 31 bytes the wire form needs.
    let cbw_bytes = unsafe { core::mem::transmute::<Cbw, [u8; 31]>(cbw) };

    // Send CBW on bulk OUT.
    let ep_out = dev.endpoints.ep_out_addr;
    // SAFETY: the endpoint belongs to a slot this controller configured, and
    // the CBW is a local array `bulk_send` copies into its own buffer.
    with_controller(|ctrl| unsafe { ctrl.bulk_send(ep_out, &cbw_bytes) })
        .ok_or(Error::DeviceError)??;

    // Transfer data if any, chunking so no single bulk transfer exceeds the
    // xHCI TRB transfer-length ceiling (17 bits).
    match data {
        Some(BotData::In(buf)) => {
            for chunk in buf.chunks_mut(MAX_BOT_DATA_CHUNK) {
                // SAFETY: the endpoint is one this controller's device
                // configured for bulk IN, and the chunk is part of the caller's
                // buffer, which outlives the transfer.
                with_controller(|ctrl| unsafe { ctrl.bulk_recv(dev.endpoints.ep_in_addr, chunk) })
                    .ok_or(Error::DeviceError)??;
            }
        }
        Some(BotData::Out(buf)) => {
            for chunk in buf.chunks(MAX_BOT_DATA_CHUNK) {
                // SAFETY: as above, on the OUT endpoint -- `bulk_send` copies
                // the chunk into its own DMA buffer and keeps no reference.
                with_controller(|ctrl| unsafe { ctrl.bulk_send(ep_out, chunk) })
                    .ok_or(Error::DeviceError)??;
            }
        }
        None => {}
    }

    // Receive CSW on bulk IN.
    let mut csw_bytes = [0u8; 13];
    // SAFETY: as above, on the IN endpoint -- the buffer is this function's own
    // and outlives the transfer.
    with_controller(|ctrl| unsafe { ctrl.bulk_recv(dev.endpoints.ep_in_addr, &mut csw_bytes) })
        .ok_or(Error::DeviceError)??;

    // SAFETY: the device wrote exactly the 13 bytes of a CSW into the buffer
    // `bulk_recv` filled, and the copy is what keeps the read independent of
    // the record's alignment.
    let csw = unsafe { core::ptr::read_unaligned(csw_bytes.as_ptr() as *const Csw) };
    if csw.signature.to_le() != CSW_SIGNATURE {
        return Err(Error::DeviceError);
    }
    if csw.status != CSW_STATUS_PASSED {
        crate::usb_log!(
            "[usbmsd] BOT command failed: status {} ({}), residue {}",
            csw.status,
            match csw.status {
                CSW_STATUS_FAILED => "FAILED",
                CSW_STATUS_PHASE_ERROR => "PHASE ERROR",
                _ => "UNKNOWN",
            },
            csw.data_residue.to_le(),
        );
        return Err(Error::DeviceError);
    }

    Ok(())
}

// Initialisation

/// Register a newly detected USB mass storage device at the given xHCI slot.
///
/// This only records the bulk endpoints and the geometry defaults (512-byte
/// blocks, unknown count); the SCSI geometry probe is deferred to
/// [`probe_geometry`] because it needs the xHCI controller to be published
/// in the global registry, which `probe_xhci` does only after its port scan
/// completes.
///
/// **The probe's guard is cleared here, and that is what makes a re-inserted
/// stick work.**  `probe_geometry` runs once per device, so the flag it keeps
/// has to be per-device too: a stick pulled out and plugged back arrives as a
/// new registration, and a flag left set from the first one would skip the
/// probe and leave the geometry at the defaults -- a disk that answers zero
/// blocks while the stick is right there.  Clearing it on registration makes
/// the flag mean "this registration has been probed", which is the fact it
/// exists for.
///
/// # Safety
///
/// Called from `probe_xhci` when a MSC BOT device is detected.
pub unsafe fn register_msd(endpoints: MsdBulkEndpoints) {
    GEOMETRY_PROBED.store(false, Ordering::Release);
    *MSD_DEVICE.lock() = Some(MsdDevice {
        endpoints,
        block_size: BLOCK_SIZE,
        block_count: 0,
        tag: 0,
    });
}

/// Whether [`probe_geometry`] has already run (idempotence guard).
static GEOMETRY_PROBED: AtomicBool = AtomicBool::new(false);

/// Run the SCSI geometry probe (INQUIRY, TEST UNIT READY, READ CAPACITY)
/// now that the xHCI controller is reachable through `with_controller`.
///
/// Deferred out of [`register_msd`] for that reason; safe to call
/// repeatedly.  No-ops when no USB mass storage device was registered.
pub fn probe_geometry() {
    if GEOMETRY_PROBED.swap(true, Ordering::AcqRel) {
        return;
    }
    if MSD_DEVICE.lock().is_none() {
        return;
    }

    // Query the device identity (INQUIRY) for a one-line diagnostic.
    if let Ok(inq) = scsi_inquiry() {
        let vendor = core::str::from_utf8(&inq[8..16]).unwrap_or("").trim();
        let product = core::str::from_utf8(&inq[16..32]).unwrap_or("").trim();
        crate::usb_log!(
            "[usbmsd] INQUIRY: vendor='{}' product='{}'",
            vendor,
            product
        );
    }

    // Wait for the device to become ready.
    let mut last_sense: Option<u8> = None;
    for _ in 0..100 {
        if scsi_test_unit_ready().is_ok() {
            break;
        }
        // Record the sense key for the diagnostic below.
        last_sense = scsi_request_sense().ok();
    }
    if let Some(sense) = last_sense {
        crate::usb_log!(
            "[usbmsd] device was slow to become ready (last sense key 0x{:x})",
            sense
        );
    }

    // Read capacity.
    let Ok((block_count, block_size)) = scsi_read_capacity() else {
        // Geometry probe failed; keep the 512-byte fallback and the zero
        // block count so the block device stays visible but unusable.
        return;
    };
    crate::usb_log!(
        "[usbmsd] USB mass storage: {} blocks x {} bytes = {} MiB",
        block_count,
        block_size,
        (block_count * block_size as u64) / (1024 * 1024)
    );

    // Read the first sector for a one-line identification: it is the read a
    // filesystem would do next, and it is the only thing in this driver that
    // shows a *block* came back rather than a capacity.
    let mut sector = [0u8; BLOCK_SIZE];
    match scsi_read_10(0, &mut sector) {
        Ok(()) => {
            crate::usb_log!("[usbmsd] sector 0: {:02x?}", &sector[..16]);
        }
        Err(_) => {
            crate::usb_log!("[usbmsd] sector 0: read failed");
        }
    }

    // Fill in the real geometry now that READ CAPACITY has completed.
    {
        let mut device = MSD_DEVICE.lock();
        if let Some(dev) = device.as_mut() {
            dev.block_size = block_size;
            dev.block_count = block_count;
        }
    }

    // Publish the device through the block layer.  Who consumes it is not this
    // driver's business -- the filesystem owns the device map and installs
    // itself as the sink at boot.
    let device: alloc::sync::Arc<dyn block::BlockDevice> = alloc::sync::Arc::new(UsbMsdBlockDevice);
    // Recorded in the list a program asks for, the way the boot's other
    // disks are: a disk the list does not name is a disk `ListBlockDevices`
    // cannot answer for.  The publish sink is not installed this boot -- the
    // mount table's volume is virtio's -- and a publish that returns false
    // here is the sink saying so, not a lost disk.
    let listed = crate::block_devices::record(
        DEVICE_NAME,
        device.block_size(),
        device.block_count(),
        device.is_read_only(),
    );
    if listed {
        crate::usb_log!(
            "[usbmsd] recorded as block device {}",
            crate::block_devices::count() - 1
        );
    }
    if !block::publish_device(DEVICE_NAME, device) {
        crate::usb_log!("[usbmsd] no block-device sink installed; 'usb-msd' was not published");
    }

    // The mount is not attempted here.
    //
    // `probe_geometry` runs from `xhci::bring_up`, which is step eleven of the
    // boot and **before** the namespace is built: a mount at this point has no
    // table to mount into.  So a stick present at boot is mounted by
    // [`mount_the_stick_the_boot_found`], which the boot calls once the
    // registry holds the namespace, and a stick that arrives later is mounted
    // by the same function from the probe's deferred context.
}

/// Mount the stick the boot found, once there is a namespace to mount into.
///
/// Called by the boot after `install_registry`, because that is the first
/// moment the table is reachable from anywhere but the local that built it.
/// A machine with no stick prints nothing, which is why this answers nothing.
///
/// The stick present at boot is the ordinary case for a machine whose USB
/// controller comes up before its filesystems, and it is the one a
/// "hotplug only" design would miss: the device is not new to the machine, but
/// it is new to the namespace.
pub fn mount_the_stick_the_boot_found() {
    if MSD_DEVICE.lock().is_none() {
        return;
    }
    mount_what_arrived();
}

/// Where a volume this driver found was mounted, and the device it came from.
///
/// One entry and not a registry, because the driver handles one stick: its
/// endpoints, its slot and its tag are all single, so a second mount would be a
/// second stick this code cannot drive anyway.  The pair is what the removal
/// needs -- the path to unmount, and the name to tell the mount table what
/// left.
static MOUNTED_AT: Mutex<Option<alloc::string::String>> = Mutex::new(None);

/// Where a volume that appeared after the boot is mounted.
///
/// `/dev/media`, and the number under it comes from
/// `MountTable::free_mount_point` rather than from a counter here, because the
/// namespace is what knows which numbers are taken.
///
/// ## Why it is under `/dev` and not a top-level `/media`
///
/// This kernel's namespace has seven subtrees, and removable media is not one
/// of them.  A stick is a **device**: it appears when a port reports it,
/// disappears when the port loses it, and what the machine knows about it is
/// what `devfs` already lists.  Where the volume inside it is mounted is a fact
/// about that device, so it belongs under the subtree that holds devices.
///
/// Linux has a top-level `/media` because its namespace is not partitioned by
/// who owns a path; this one is, and a username-readable `/media` beside
/// `/dev`, `/proc` and `/service` would be an eighth subtree whose owner is
/// neither the kernel nor the user's data.
///
/// The path still belongs to `Zone::Dev`, which is why a rule about `/dev`
/// reaches it and why `Zone::for_path("/dev/media/0")` answers `Some(Dev)`.
const MEDIA_ROOT: &str = "/dev/media";

/// Identify the volume that just arrived, open it, and mount it.
///
/// Runs after [`probe_geometry`] has filled in the block count and the block
/// size, which is why it is at the end of that probe and not at the end of
/// enumeration: a device with no geometry is a device whose superblock cannot
/// be read.
///
/// ## What it does not do
///
/// It does not halt on a volume it cannot use, and that is the difference
/// between this and the boot's own mount.  A stick is not the volume the
/// machine runs from: a format this tree does not read, or a signature that
/// matched and a body that is corrupt, is a stick the machine leaves alone and
/// says so once.
///
/// It does not replace a mount that is already there with this driver's,
/// except its own.  A second stick while the first is mounted is not a device
/// this driver can carry -- one slot, one set of endpoints -- so the mount
/// point is taken from the table and the first mount is left where it is.  A
/// mount **this driver** made is a different case: a re-enumeration of the same
/// stick mounts twice, and the first one is unmounted before the second goes
/// in, which is measured in `xtask hotplug`'s own header.
fn mount_what_arrived() {
    // The namespace the boot installed.  Before the registry takes it there is
    // nothing to mount into, which is the state a stick inserted during the
    // boot's first steps would find.
    let Some(namespace) = crate::syscall::table::mounted_table() else {
        crate::usb_log!("[usbmsd] no namespace yet; the volume arrived before there was one");
        return;
    };

    // The device as an interface `fs::volume::open` can take.
    // `UsbMsdBlockDevice` does one BOT transfer at a time, so a queued device
    // of depth one is what it already is; `SynchronousDevice` is that
    // statement, not a wrapper that changes the timing.
    let plain: Arc<dyn BlockDevice> = Arc::new(UsbMsdBlockDevice);
    let Some(format) = fs::identify::identify_device(plain.as_ref()) else {
        crate::usb_log!("[usbmsd] the volume carries no filesystem this tree reads");
        return;
    };

    let queued = block::SynchronousDevice::wrap(plain);
    let filesystem = match fs::volume::open(format, queued) {
        Ok(filesystem) => filesystem,
        Err(error) => {
            crate::usb_log!(
                "[usbmsd] {} was identified but would not open: {}",
                format.name(),
                error.as_str()
            );
            return;
        }
    };

    // A mount this driver already made is taken out **before** the number is
    // chosen, not after.
    //
    // Two enumerations of one stick is the recorded case: QEMU's `device_add`
    // produced it once, which is why `xtask hotplug` counts the mount lines
    // rather than assuming one per insertion.  Overwriting `MOUNTED_AT` would
    // leave the first mount in the table with nothing holding its name, so the
    // removal path would unmount the second and the first would outlive its
    // device.  And taking it out later would still be wrong: the number is
    // chosen from what the table holds, so the stale mount would push this one
    // to `/dev/media/1` and the free point would never be reused.
    if let Some(previous) = MOUNTED_AT.lock().take()
        && namespace.unmount(&previous).is_ok()
    {
        crate::usb_log!(
            "[usbmsd] the mount at {} went before this one arrived",
            previous.as_str()
        );
    }

    // The number comes from the table, so a stick unplugged and plugged back
    // in takes the name it had rather than the next one.
    let path = match namespace.free_mount_point(MEDIA_ROOT) {
        Ok(path) => path,
        Err(_) => {
            crate::usb_log!("[usbmsd] no free mount point under {}", MEDIA_ROOT);
            return;
        }
    };

    // The parent has to exist as a **real** directory in the root volume, and
    // not merely as a path a mount sits under.  `MountTable::read_dir` merges a
    // mount into its parent's listing, so a mount at `/dev/media/0` whose
    // parent does not exist is a mount no listing shows: the defect commit
    // 5e153af8 fixed one level up, at the level below it.
    //
    // The filesystem is asked for the path **under its own root**, which is
    // what `resolve` answers: `MEDIA_ROOT` is already absolute, and the root
    // volume's relative path for `/` is `/`, so the two spell the same path.
    // Resolving `/` rather than `MEDIA_ROOT` is deliberate: `resolve` fails for
    // a path nothing answers, and a `/media` that does not exist yet fails that
    // way.
    if namespace.lookup(MEDIA_ROOT).is_err()
        && let Ok((filesystem, _)) = namespace.resolve("/")
        && let Err(error) = filesystem.create_dir(MEDIA_ROOT)
    {
        crate::usb_log!(
            "[usbmsd] {} could not be made, so the volume has nowhere to show: {}",
            MEDIA_ROOT,
            error.as_str()
        );
        return;
    }

    match namespace.mount(&path, format.name(), DEVICE_NAME, filesystem) {
        Ok(_) => {
            *MOUNTED_AT.lock() = Some(path.clone());
            crate::usb_log!(
                "[usbmsd] {} volume mounted at {}",
                format.name(),
                path.as_str()
            );
            // A mount that resolves and cannot read is worse than one that
            // refused: it is a path every caller trusts and none can use.  The
            // read is the file the host put on the stick, whose name and bytes
            // this tree never chose, so an answer that matches came through the
            // mount table, the FAT32 driver, the BOT transport and the stick.
            read_the_sticks_file(&namespace, &path);
        }
        Err(error) => {
            crate::usb_log!("[usbmsd] mount at {} failed: {}", path, error.as_str());
        }
    }
}

/// The file `xtask` puts on the stick, and what it holds.
///
/// Two copies of one constant, here and in the host builder, for the reason
/// `iso_disc`'s content is two copies: a comparison against a string the
/// kernel also wrote would pass on a stick that was never read.  The host's
/// `mcopy` is what puts these bytes there, and the kernel never writes them.
const STICK_FILE: &str = "STICK.TXT";
const STICK_CONTENT: &[u8] = b"a volume that arrived after the boot";

/// Read the stick's file through the mount table and say whether it matched.
///
/// The line names the path and the verdict together, so a reader can tell a
/// read that answered from one that failed to find the file: a mount that
/// resolved and answered `NotFound` is a merged listing that disagrees with
/// the mount table, which is a different defect from a driver that cannot
/// read.
fn read_the_sticks_file(namespace: &fs::MountTable, mount_point: &str) {
    use core::fmt::Write as _;

    let mut path = alloc::string::String::from(mount_point);
    path.push('/');
    path.push_str(STICK_FILE);
    let mut verdict = alloc::string::String::new();
    match namespace.lookup(&path) {
        Ok(node) => {
            let mut buffer = [0u8; 64];
            match node.read(0, &mut buffer) {
                Ok(count) if count == STICK_CONTENT.len() && buffer[..count] == *STICK_CONTENT => {
                    verdict.push_str("reads back from the stick");
                }
                Ok(count) => {
                    let _ = write!(verdict, "read {count} byte(s) that are not the stick's");
                }
                Err(error) => {
                    verdict.push_str("FAILED to read: ");
                    verdict.push_str(error.as_str());
                }
            }
        }
        Err(_) => verdict.push_str("FAILED to find"),
    }
    crate::usb_log!("[usbmsd] {} {}", path.as_str(), verdict.as_str());
}

/// Unmount what this driver mounted, before the slot that carries it is freed.
///
/// Called from `release_slot`'s `msd_slot` arm, **before** the block-device row
/// goes.  The order is the point: between the slot's release and the row's
/// removal there is a window in which a path still resolves to a mount whose
/// device has no ring behind it, and a read through it reaches a driver that
/// cannot answer.  Taking the mount out of the table first closes that window,
/// because a path that is not in the table is `NotFound` rather than a
/// transfer to a freed endpoint.
///
/// Answers whether there was a mount to take out, which the caller logs: a
/// removal that reported an unmount it did not do would be evidence for a
/// mechanism that did not run.
pub fn unmount_what_left() -> Option<alloc::string::String> {
    let path = MOUNTED_AT.lock().take()?;
    match crate::syscall::table::mounted_table() {
        Some(namespace) => match namespace.unmount(&path) {
            Ok(()) => Some(path),
            Err(_) => None,
        },
        // No namespace means the mount could not still be there; the record is
        // dropped rather than kept for a table that will never exist.
        None => None,
    }
}
