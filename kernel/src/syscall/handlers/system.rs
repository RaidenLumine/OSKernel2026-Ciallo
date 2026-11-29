//! kernel/src/syscall/handlers/system.rs
//!
//! What a program asks about the build and the machine.
//!
//! One family of the calls `syscall::handlers` serves.  It sees the
//! module's imports because a child module may reach its parent's items.

use super::*;

/// What the scheduler has been doing, as `abi::system` publishes it.
///
/// Arguments: the selector, the record, its length, then three reserved slots
/// that must be zero.  Answers zero, with the record filled.
///
/// The selector exists because the old tree had ten of them and this build has
/// one: a number a caller names is what lets a future build add a second
/// without moving the first, and a selector this build does not serve is
/// refused rather than answered with zeros that look like a quiet machine.
pub fn system_info(_table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let selector = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 3)?;
    if selector != system_abi::SYSTEM_INFO_SCHEDULER {
        return Err(Error::InvalidArgument);
    }

    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;
    if buffer.len() < system_abi::SYSTEM_INFO_SIZE {
        return Err(Error::InvalidArgument);
    }

    let (switches, exited, delivered_signals) = crate::scheduler::statistics();
    // A host has no frame pool, so both counts are genuinely zero there; a boot
    // takes them from the pool the address space manages.  Zero is the true
    // answer in both cases rather than a placeholder, which is why the host
    // branch is not an error.
    #[cfg(target_os = "none")]
    let (managed_frames, free_frames) = (
        crate::address_space::managed_frames(),
        crate::address_space::free_frames(),
    );
    #[cfg(not(target_os = "none"))]
    let (managed_frames, free_frames) = (0, 0);
    let record = system_abi::SystemInfo::new(
        switches,
        exited,
        crate::scheduler::blocked(),
        crate::scheduler::sleeping(),
        delivered_signals,
        crate::per_cpu::online_count(),
        managed_frames,
        free_frames,
    );
    write_system_info(buffer, &record);
    Ok(Dispatch::complete(0))
}

/// What this build's interface is.
///
/// Arguments: the record, its length, then four reserved slots that must be
/// zero.  Answers zero, with the record filled.
///
/// The three numbers are compiled in, not asked of the runtime: a version, the
/// number of slots the table has, and where the frozen range ends.  That makes
/// this the one call a program can make before it trusts any other, it names
/// what the build promises, and every promise is a constant.
pub fn abi_info(_table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    validate_zeroed_args(arguments.context, 2)?;

    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;
    if buffer.len() < system_abi::ABI_INFO_SIZE {
        return Err(Error::InvalidArgument);
    }

    let record = system_abi::AbiInfo::new(
        syscall::PUBLIC_SYSCALL_COUNT as usize,
        // The frozen boundary is the highest number that may never move, and
        // the ABI defines it as the count rather than as a constant of its own:
        // a number at or below it is frozen, and `120` is the line the document
        // draws.  Written as the expression so a reader sees whose number it
        // is.
        FROZEN_SYSCALL_COUNT,
    );
    write_abi_info(buffer, &record);
    Ok(Dispatch::complete(0))
}

/// List one of the block devices this boot found.
///
/// Arguments: the index, the record, its length, then three reserved slots that
/// must be zero.  Answers zero, with the ABI's
/// [`fs_abi::BlockDeviceInfoRecord`] filled.
///
/// The index is "which of the devices this boot found", in the order it found
/// them, and an index past the end answers `NotFound` rather than a zeroed
/// record: a record with no name and no blocks would be a device a program
/// prints as real.
///
/// This answers the **devices**, not the filesystems.  A disk nobody mounted
/// has a name and a size and no mount point, and it is exactly the disk a
/// program asking this question wants to learn about.
pub fn list_block_devices(
    _table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let index = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 3)?;

    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;
    if buffer.len() < fs_abi::BLOCK_DEVICE_INFO_RECORD_SIZE {
        return Err(Error::InvalidArgument);
    }

    let device = crate::block_devices::get(index).ok_or(Error::NotFound)?;

    // The record's arithmetic is the ABI's, taken from the type's own layout
    // rather than from the field order.  `#[repr(C)]` pads the three 64-bit
    // words to the name field's aligned end, which for a 63-byte name is offset
    // 64 and not 63: a handler that added 63 would put every word one byte
    // early, and no field would read as the number it was given.
    let name = &mut buffer[..fs_abi::BLOCK_DEVICE_NAME_MAX];
    name.copy_from_slice(&device.name);
    buffer[fs_abi::BLOCK_DEVICE_INFO_RECORD_BLOCK_SIZE_OFFSET
        ..fs_abi::BLOCK_DEVICE_INFO_RECORD_BLOCK_SIZE_OFFSET + 8]
        .copy_from_slice(&device.block_size.to_le_bytes());
    buffer[fs_abi::BLOCK_DEVICE_INFO_RECORD_BLOCK_COUNT_OFFSET
        ..fs_abi::BLOCK_DEVICE_INFO_RECORD_BLOCK_COUNT_OFFSET + 8]
        .copy_from_slice(&device.block_count.to_le_bytes());
    buffer[fs_abi::BLOCK_DEVICE_INFO_RECORD_READ_ONLY_OFFSET
        ..fs_abi::BLOCK_DEVICE_INFO_RECORD_READ_ONLY_OFFSET + 8]
        .copy_from_slice(&(device.read_only as u64).to_le_bytes());
    Ok(Dispatch::complete(0))
}

/// Write an `AbiInfo` record at the start of a validated buffer.
fn write_abi_info(buffer: &mut [u8], record: &system_abi::AbiInfo) {
    buffer[0..8].copy_from_slice(&record.syscall_count.to_le_bytes());
    buffer[8..16].copy_from_slice(&record.frozen_count.to_le_bytes());
}

/// Write a `SystemInfo` record at the start of a validated buffer.
fn write_system_info(buffer: &mut [u8], record: &system_abi::SystemInfo) {
    let words = [
        record.switches,
        record.exited,
        record.blocked,
        record.sleeping,
        record.delivered_signals,
        record.online_cpus,
        record.managed_frames,
        record.free_frames,
    ];
    for (index, word) in words.iter().enumerate() {
        let at = index * 8;
        buffer[at..at + 8].copy_from_slice(&word.to_le_bytes());
    }
}
