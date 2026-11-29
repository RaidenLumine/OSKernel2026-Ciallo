//! kernel/src/syscall/handlers/time.rs
//!
//! The clock and the random generator.
//!
//! One family of the calls `syscall::handlers` serves.  It sees the
//! module's imports because a child module may reach its parent's items.

use super::*;

/// The time, in the shape `abi::time` publishes.
///
/// Arguments: the clock, the record, its length, then three reserved slots that
/// must be zero.  Answers zero, with the record filled; a caller that asked for
/// a clock this build does not have gets `Unsupported` rather than a reading of
/// a clock nobody read.
///
/// The buffer is a borrow the entry path validated and filled in place, which
/// is why this handler does no pointer arithmetic: the same contract `stat`
/// keeps.
pub fn get_time_of_day(
    _table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let clock = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 3)?;

    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;
    if buffer.len() < time_abi::TIME_RECORD_SIZE {
        return Err(Error::InvalidArgument);
    }

    let reading = crate::time::now(clock)?;
    let record = time_abi::TimeRecord::new(reading.seconds, reading.nanoseconds);
    buffer[..8].copy_from_slice(&record.seconds.to_le_bytes());
    buffer[8..16].copy_from_slice(&record.nanoseconds.to_le_bytes());
    Ok(Dispatch::complete(0))
}

/// Fill the caller's buffer with bytes from this boot's generator.
///
/// Arguments: the buffer, its length, then four reserved slots that must be
/// zero.  Answers how many bytes were written, which is the length: this
/// generator always has more.
///
/// A zero length answers zero and writes nothing, which is a caller asking for
/// nothing rather than an error, the same reading `read` takes of a
/// zero-length request.
pub fn get_random(_table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let length = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 2)?;

    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;
    if buffer.len() < length {
        return Err(Error::InvalidArgument);
    }
    if length == 0 {
        return Ok(Dispatch::complete(0));
    }
    crate::random::fill(&mut buffer[..length])?;
    Ok(Dispatch::complete(length))
}
