//! kernel/src/process/service.rs
//!
//! The service family: a handle to what the boot installed, and a submit
//! through it.
//!
//! ## What this family does not do
//!
//! It does not declare, start, or restart a service.  The kernel's table is
//! boot-written and frozen, and
//! [`docs/rfcs/0005`](../../docs/rfcs/
//! 0005-let-a-program-give-a-handle-to-another-process.md) confirms that rule
//! rather than reopening it: which services exist, in what order they start,
//! and when a crashed one is restarted is the supervisor's runbook, in user
//! space, where a restart is possible.  The two calls the ABI reserved for a
//! runtime declaration, `ServiceDeclare` and `ServiceStartAll`, stay refused
//! here, and this family is where that refusal now lives.

use abi::Error;
use syscall::SyscallNumber;

use async_io::CompletionStatus;
use async_io::Request;
use async_io::RequestId;

use arch::CallOutcome;

/// The most bytes a service's name may hold, which is the table's own bound.
///
/// The names the boot installs are its own `&'static str`s, the longest of
/// which is a handful of bytes; a bound a caller can exceed by accident is the
/// one that gets refused, and 32 is past every name this tree installs.
const SERVICE_NAME_MAX: usize = 32;

/// How many times a submit polls a service that left its request pending.
///
/// The clock answers in the call, so this is not spent today; it is the bound
/// a submit carries while the poll driver RFC 0005 names as open is still
/// open, and a service that is not done within it answers `TimedOut` rather
/// than parking a caller nothing would wake.
const SUBMIT_POLLS: usize = 8;

/// Serve the service family, or answer `None` for another number.
pub(crate) fn serve_service(
    call: arch::CallFrame,
    frame: &mut arch::Context,
    number: usize,
    caller: Option<u32>,
) -> Option<CallOutcome> {
    if number == SyscallNumber::ServiceOpen as usize {
        return Some(service_open(call, caller));
    }
    if number == SyscallNumber::ServiceSubmit as usize {
        return Some(service_submit(call, caller));
    }
    if number == SyscallNumber::SendHandle as usize {
        return Some(send_handle(call, caller));
    }
    if number == SyscallNumber::ReceiveHandle as usize {
        return receive_handle(frame, caller);
    }
    if number == SyscallNumber::ServiceDeclare as usize
        || number == SyscallNumber::ServiceStartAll as usize
    {
        // The table is boot-written and frozen, and the runbook is user
        // space's: a runtime declaration would reopen the rule the table's
        // own header argues, and a success here would tell a program the
        // kernel keeps a registry it does not keep.
        let _ = call;
        return Some(CallOutcome::Return(abi::syscall::encode_error(
            Error::NotImplemented,
        )));
    }
    None
}

/// Serve `ServiceOpen(name, length)`: a handle to the named service.
///
/// The name is read with the same user-range check every caller string takes,
/// and the table's own lookup answers the `Shared` the descriptor holds.  A
/// name nothing answers is `NotFound`, which is the honest answer for a table
/// the boot closed: the service does not exist, and no amount of retrying
/// makes the frozen table grow.
fn service_open(call: arch::CallFrame, caller: Option<u32>) -> CallOutcome {
    let address = call.arguments[0];
    let length = call.arguments[1];
    let Some(name) = super::app::read_string(address, length, SERVICE_NAME_MAX) else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    };
    let Some(service) = crate::service::table::lookup(&name) else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::NotFound));
    };
    let holder = caller.unwrap_or(crate::programs::BOOT_PROCESS);
    let Some(descriptor) = crate::syscall::table::attach_service(service, name.clone(), holder)
    else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::OutOfMemory));
    };
    arch::serial::write_str("protofire: service handle opened for \"");
    arch::serial::write_str(&name);
    arch::serial::write_str("\"\n");
    CallOutcome::Return(descriptor)
}

/// Serve `SendHandle(descriptor, peer)`: the handle moves.
///
/// The donor's slot is taken first, owner-checked, and the peer's mailbox is
/// where it lands.  Every failure hands the handle back, and the reinstall
/// may answer a different descriptor number than the one the donor named: a
/// successful send empties the slot the number held, so the donor's own
/// record of that number is stale after any send, success or failure.  A
/// send to the caller's own pid is refused: a move whose source and
/// destination are one slot is a `Dup` spelled strangely.
fn send_handle(call: arch::CallFrame, caller: Option<u32>) -> CallOutcome {
    let descriptor = call.arguments[0];
    let peer = call.arguments[1] as u32;
    let donor = caller.unwrap_or(crate::programs::BOOT_PROCESS);
    // A move whose source and destination are one process is a `Dup` spelled
    // strangely, and the refusal names it before anything is taken.
    if caller.is_some_and(|holder| holder == peer) {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    // The take and the move are two steps, and a failure in either hands the
    // handle back: the take's failure never moved anything, and the move's
    // carries it in the error.
    let taken = match crate::syscall::table::take_handle_from(descriptor, caller) {
        Ok(taken) => taken,
        Err(error) => return CallOutcome::Return(abi::syscall::encode_error(error)),
    };
    let (error, taken) = match crate::scheduler::send_handle(donor, peer, taken) {
        Ok(()) => {
            arch::serial::write_str("protofire: a handle moved to process ");
            arch::serial::write_u32(peer);
            arch::serial::write_str("\n");
            return CallOutcome::Return(0);
        }
        Err((error, taken)) => (error, taken),
    };
    let returned = crate::syscall::table::insert_unowned(taken, donor);
    arch::serial::write_str("protofire: a send refused, the handle is descriptor ");
    match returned {
        Some(number) => arch::serial::write_u32(number as u32),
        None => arch::serial::write_str("nowhere"),
    }
    arch::serial::write_str("\n");
    CallOutcome::Return(abi::syscall::encode_error(error))
}

/// Serve `ReceiveHandle()`: the oldest handle in the mailbox, installed.
///
/// The install re-owns the handle to this caller, which is the half the
/// transfer's move leaves to the receiver: between the send and the receive
/// the descriptor is nobody's, and the mailbox is where it waits.  An empty
/// mailbox parks the caller, the same rewinding park a signal's wait makes,
/// and the send's wake ends it.
fn receive_handle(frame: &mut arch::Context, caller: Option<u32>) -> Option<CallOutcome> {
    let Some((taken, donor)) = crate::scheduler::receive_handle(frame) else {
        // Parked.  The frame was saved and the call restarts on the wake;
        // answering with this task's own frame would describe a call that
        // never finished.
        return Some(crate::scheduler::switch_without_saving(frame));
    };
    let holder = caller.unwrap_or(crate::programs::BOOT_PROCESS);
    let Some(descriptor) = crate::syscall::table::insert_unowned(taken, holder) else {
        return Some(CallOutcome::Return(abi::syscall::encode_error(
            Error::OutOfMemory,
        )));
    };
    arch::serial::write_str("protofire: a handle received from process ");
    arch::serial::write_u32(donor);
    arch::serial::write_str("\n");
    Some(CallOutcome::Return(descriptor))
}

/// Serve `ServiceSubmit(descriptor, argument, length)`: one request through a
/// handle.
///
/// The two words are the request's own, and the answer is the completion's
/// value; the clock answers the machine's counter, so a program that submits
/// and reads the value has driven a real source of values from ring 3.  The
/// token the kernel puts on the request is the descriptor's own number, which
/// is the one handle a submit carries and the one a completion returns.
fn service_submit(call: arch::CallFrame, caller: Option<u32>) -> CallOutcome {
    let descriptor = call.arguments[0];
    let argument = call.arguments[1] as u64;
    let length = call.arguments[2];
    let Some((service, name)) = crate::syscall::table::service_at(descriptor, caller) else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    };
    let mut service = service.lock();
    let token = RequestId::new(descriptor as u64);
    let mut request = Request::pending(token);
    request.argument = argument;
    request.length = length;
    let completion = match service.submit(request) {
        Some(completion) => completion,
        None => {
            // A service that left the request pending: poll the bounded number
            // of times a call can afford, and answer `TimedOut` past it.  The
            // deadline-slot park RFC 0005 designs lands with the first
            // deferring service, whose poll driver is the open question that
            // document names; no service in this table defers today, so the
            // bound is never spent.
            let mut answered = None;
            for _ in 0..SUBMIT_POLLS {
                service.poll();
                if let Some(completion) = service.take_completion() {
                    answered = Some(completion);
                    break;
                }
            }
            let Some(completion) = answered else {
                arch::serial::write_str("protofire: service submit timed out for \"");
                arch::serial::write_str(&name);
                arch::serial::write_str("\"\n");
                return CallOutcome::Return(abi::syscall::encode_error(Error::TimedOut));
            };
            completion
        }
    };
    if completion.id != token {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    match completion.status {
        CompletionStatus::Ok(value) => CallOutcome::Return(value),
        CompletionStatus::Err(error) => CallOutcome::Return(abi::syscall::encode_error(error)),
    }
}
