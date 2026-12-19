//! kernel/src/process/linux_socket.rs
//!
//! Linux sockets, on this machine alone.
//!
//! Every connection a contest program makes is to itself: `iperf3`,
//! `netperf`, `hackbench` and the libc and LTP socket tests talk over
//! `127.0.0.1` or a `socketpair`.  So the sockets here are loopback only:
//!
//! * A **stream** socket, once connected, is the pair of pipes of a local
//!   connection ([`crate::local`]), named `inet:<port>` or `unix:<path>`. The
//!   pipes' handle counts are what make a close the peer's end of file, across
//!   `fork` and `dup`, with nothing kept here.
//! * A **datagram** socket is a queue keyed by its port.
//! * A socket that is not connected or listening yet is a placeholder
//!   descriptor, a signalfd whose mask carries the socket's id, the trick the
//!   `/dev/null` placeholder plays, so `fork` and `dup` copy it as they copy
//!   any descriptor.  Its state is in [`PENDING`] under that id.
//!
//! Waits park on the scheduler and are woken by the write, connect or close
//! that ends them; a datagram receive with a timeout polls.

use alloc::collections::BTreeMap;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::AtomicU32;
use core::sync::atomic::Ordering;

use super::linux_abi::NativeServe;
use super::linux_abi::linux_error;
use super::linux_calls::put;
use abi::SyscallNumber;
use abi::linux as l;
use arch::CallFrame;
use arch::CallOutcome;

const AF_UNSPEC: u16 = 0;
const AF_UNIX: u16 = 1;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 10;
const SOCK_STREAM: usize = 1;
const SOCK_DGRAM: usize = 2;
const SOCK_RAW: usize = 3;
const SOCK_SEQPACKET: usize = 5;
const SOCK_NONBLOCK: usize = 0o4000;
const SOCK_CLOEXEC: usize = 0o2_000_000;
const O_RDWR: usize = 2;
const O_NONBLOCK: usize = 0o4000;
const MSG_PEEK: usize = 0x2;
const MSG_TRUNC: usize = 0x20;
const MSG_DONTWAIT: usize = 0x40;
const FIONREAD: u32 = 0x541B;
const FIONBIO: u32 = 0x5421;

const ENOTSOCK: usize = 88;
const EDESTADDRREQ: usize = 89;
const EMSGSIZE: usize = 90;
const ENOPROTOOPT: usize = 92;
const EPROTONOSUPPORT: usize = 93;
const EOPNOTSUPP: usize = 95;
const EAFNOSUPPORT: usize = 97;
const EADDRINUSE: usize = 98;
const EADDRNOTAVAIL: usize = 99;
const EISCONN: usize = 106;
const ENOTCONN: usize = 107;
const ECONNREFUSED: usize = 111;

/// The mask bits that mark a socket placeholder; the id is below them.
const TAG: u32 = 0x0F00_0000;
const ID_BITS: u32 = 0x000F_FFFF;
/// Each direction of a stream: what a write can be ahead of its reader.
const STREAM_BYTES: usize = 64 << 10;
/// The largest datagram, Linux's for UDP over IPv4.
const DATAGRAM_MAX: usize = 65507;
/// The datagrams one port holds before the next is dropped.
const QUEUE_MAX: usize = 256;
const FIRST_EPHEMERAL: u32 = 32768;
const EPHEMERAL_SPAN: u32 = 28232;

/// Whether any socket was ever made, so a boot without one pays nothing on
/// its reads and writes.
static ANY: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_PORT: AtomicU32 = AtomicU32::new(0);

/// A socket that is not connected or listening: every datagram socket, and a
/// stream socket before its `connect` or `listen`.
#[derive(Clone)]
struct Pending {
    family: u16,
    kind: usize,
    nonblock: bool,
    address: [u8; 16],
    port: u16,
    path: Option<String>,
    peer: Option<([u8; 16], u16)>,
    timeout_us: u64,
}

/// One side of a connected stream, keyed by its reader pipe.
#[derive(Clone, Copy)]
struct Stream {
    family: u16,
    local: u16,
    peer: u16,
    nonblock: bool,
}

/// A listening stream socket, keyed by its local name.
#[derive(Clone, Copy)]
struct Listen {
    family: u16,
    port: u16,
    address: [u8; 16],
    nonblock: bool,
}

/// One datagram socket's port, the peer it connected to, and the datagrams
/// waiting for it.  Several sockets may share a port when they asked to
/// reuse it: iperf3's server connects one to its client and binds the next.
struct Queue {
    port: u16,
    peer: Option<u16>,
    items: VecDeque<(u16, Vec<u8>)>,
}

static PENDING: spin::Mutex<BTreeMap<u32, Pending>> = spin::Mutex::new(BTreeMap::new());
static STREAMS: spin::Mutex<BTreeMap<usize, Stream>> = spin::Mutex::new(BTreeMap::new());
static LISTENERS: spin::Mutex<BTreeMap<String, Listen>> = spin::Mutex::new(BTreeMap::new());
static QUEUES: spin::Mutex<BTreeMap<u32, Queue>> = spin::Mutex::new(BTreeMap::new());
static OPTIONS: spin::Mutex<BTreeMap<(u64, usize, usize), u32>> = spin::Mutex::new(BTreeMap::new());
/// A timed datagram receive's deadline, by thread.
static DEADLINES: spin::Mutex<BTreeMap<u32, u64>> = spin::Mutex::new(BTreeMap::new());

/// What a descriptor is, as a socket.
enum Socket {
    Pending(u32),
    Stream(crate::local::Halves),
    Listener(String),
}

/// An address a program named.
enum Address {
    Inet {
        family: u16,
        ip: [u8; 16],
        port: u16,
    },
    Unix(String),
    Unspec,
}

/// Serve `call` if it is a socket call, or a read, write, `fcntl` or `ioctl`
/// of a socket; `None` otherwise.
pub(super) fn serve(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
) -> Option<CallOutcome> {
    let a = call.arguments;
    match call.number {
        l::SOCKET => return Some(socket(call, frame, native, pid)),
        l::SOCKETPAIR => return Some(socketpair(call, frame, native, pid)),
        l::BIND
        | l::LISTEN
        | l::ACCEPT
        | l::ACCEPT4
        | l::CONNECT
        | l::GETSOCKNAME
        | l::GETPEERNAME
        | l::SENDTO
        | l::RECVFROM
        | l::SETSOCKOPT
        | l::GETSOCKOPT
        | l::SHUTDOWN
        | l::SENDMSG
        | l::RECVMSG => {}
        l::READ | l::WRITE | l::FCNTL | l::IOCTL if ANY.load(Ordering::Relaxed) => {}
        _ => return None,
    }
    let Some(socket) = socket_at(pid, a[0]) else {
        return match call.number {
            l::READ | l::WRITE | l::FCNTL | l::IOCTL => None,
            _ => Some(not_socket(pid, a[0])),
        };
    };
    Some(match call.number {
        l::BIND => bind(socket, a[1], a[2]),
        l::LISTEN => listen(pid, a[0], socket),
        l::ACCEPT => accept(call, frame, native, pid, socket, a[1], a[2], 0),
        l::ACCEPT4 => accept(call, frame, native, pid, socket, a[1], a[2], a[3]),
        l::CONNECT => connect(pid, a[0], socket, a[1], a[2]),
        l::GETSOCKNAME => name(socket, a[1], a[2], false),
        l::GETPEERNAME => name(socket, a[1], a[2], true),
        l::SENDTO => sendto(call, frame, socket, a[1], a[2], a[3], a[4], a[5]),
        l::WRITE => sendto(call, frame, socket, a[1], a[2], 0, 0, 0),
        l::RECVFROM => recvfrom(call, frame, native, socket, a[1], a[2], a[3], a[4], a[5]),
        l::READ => recvfrom(call, frame, native, socket, a[1], a[2], 0, 0, 0),
        l::SENDMSG => sendmsg(call, frame, socket, a[1], a[2]),
        l::RECVMSG => recvmsg(call, frame, native, socket, a[1], a[2]),
        l::SETSOCKOPT => setsockopt(socket, a[1], a[2], a[3], a[4]),
        l::GETSOCKOPT => getsockopt(socket, a[1], a[2], a[3], a[4]),
        l::SHUTDOWN => shutdown(socket, a[1]),
        l::FCNTL => return fcntl(socket, a[1], a[2]),
        l::IOCTL => return ioctl(socket, a[1], a[2]),
        _ => return None,
    })
}

/// Whether `fd` is a datagram or unconnected socket placeholder, and if so
/// whether it is readable and writable: `poll` and `select`'s answer for a
/// descriptor the table's own readiness cannot describe.
pub(super) fn ready(pid: u32, fd: usize) -> Option<(bool, bool)> {
    if !ANY.load(Ordering::Relaxed) {
        return None;
    }
    let id = placeholder_id(pid, fd)?;
    let pending = pending(id)?;
    if pending.kind != SOCK_DGRAM {
        return Some((false, true));
    }
    let readable = QUEUES
        .lock()
        .get(&id)
        .is_some_and(|queue| !queue.items.is_empty());
    Some((readable, true))
}

/// What a `close` is about to take, for [`closed`] to finish after it.
pub(super) enum Closing {
    Nothing,
    Pending(u32),
    Stream(crate::local::Halves),
    Listener(String),
}

/// Look at `fd` before its close.
pub(super) fn closing(pid: u32, fd: usize) -> Closing {
    if !ANY.load(Ordering::Relaxed) {
        return Closing::Nothing;
    }
    if let Some(id) = placeholder_id(pid, fd) {
        return Closing::Pending(id);
    }
    if let Some(halves) = crate::syscall::local_halves_for(fd, Some(pid)) {
        return Closing::Stream(halves);
    }
    crate::syscall::local_name_for(fd, Some(pid)).map_or(Closing::Nothing, Closing::Listener)
}

/// Finish a close [`closing`] looked at: forget a socket no descriptor holds
/// any more, and wake a peer waiting on a stream that may have ended.
pub(super) fn closed(what: Closing) {
    match what {
        Closing::Nothing => {}
        Closing::Stream(halves) => {
            wake(Some(halves.reader.pipe()));
            wake(Some(halves.writer.pipe()));
        }
        Closing::Pending(id) => forget(id),
        Closing::Listener(name) => {
            if !crate::syscall::table::local_name_in_use(&name) {
                crate::local::release(name.as_bytes());
                LISTENERS.lock().remove(&name);
            }
        }
    }
}

fn placeholder_id(pid: u32, fd: usize) -> Option<u32> {
    let mask = crate::syscall::table::signalfd_mask_at(fd, Some(pid))?;
    (mask & !ID_BITS == TAG).then_some(mask & ID_BITS)
}

fn socket_at(pid: u32, fd: usize) -> Option<Socket> {
    if let Some(mask) = crate::syscall::table::signalfd_mask_at(fd, Some(pid)) {
        return (mask & !ID_BITS == TAG).then_some(Socket::Pending(mask & ID_BITS));
    }
    if let Some(halves) = crate::syscall::local_halves_for(fd, Some(pid)) {
        return Some(Socket::Stream(halves));
    }
    crate::syscall::local_name_for(fd, Some(pid)).map(Socket::Listener)
}

fn not_socket(pid: u32, fd: usize) -> CallOutcome {
    linux_error(if crate::syscall::table::is_open_for(fd, pid) {
        ENOTSOCK
    } else {
        l::EBADF
    })
}

fn pending(id: u32) -> Option<Pending> {
    PENDING.lock().get(&id).cloned()
}

fn store(id: u32, socket: Pending) {
    PENDING.lock().insert(id, socket);
}

/// Drop a placeholder's state once no descriptor holds it, and the port it
/// bound with it.
fn forget(id: u32) {
    if crate::syscall::table::signal_mask_in_use(TAG | id) {
        return;
    }
    PENDING.lock().remove(&id);
    QUEUES.lock().remove(&id);
}

/// The key a stream side is kept under: its reader pipe.
fn stream_key(halves: &crate::local::Halves) -> usize {
    Arc::as_ptr(halves.reader.pipe()) as usize
}

fn stream(halves: &crate::local::Halves) -> Stream {
    STREAMS
        .lock()
        .get(&stream_key(halves))
        .copied()
        .unwrap_or(Stream {
            family: AF_UNIX,
            local: 0,
            peer: 0,
            nonblock: false,
        })
}

/// Wake every parked task, and the waiters on `pipe`, for a change a wait
/// may have been for.
fn wake(pipe: Option<&crate::pipe::Pipe>) {
    let mut woken = crate::scheduler::wake_blocked();
    if let Some(pipe) = pipe {
        woken += crate::epoll::notify(pipe.key());
    }
    if woken > 0 {
        // SAFETY: the boot's own IPI path, installed before any program ran.
        unsafe { arch::send_ipi_to_others() };
    }
}

/// Leave the running task parked: the wake re-runs its call.
fn park(frame: &mut arch::Context) -> CallOutcome {
    if !crate::scheduler::has_selectable() {
        crate::scheduler::idle_until_woken();
    }
    crate::scheduler::switch_without_saving(frame)
}

/// Park on a stream's pipe unless `ready` answers now; `Err` is the parked
/// outcome.
///
/// Keyed rather than in the blocked set: a write wakes the tasks waiting on
/// its own pipe, where the blocked set's broadcast woke every one of
/// hackbench's four hundred to find nothing and park again.  A write, a read,
/// a close and the owner's exit each notify the pipe's key.
fn wait_on_pipe(
    call: &CallFrame,
    frame: &mut arch::Context,
    pipe: &crate::pipe::Pipe,
    ready: impl FnOnce() -> bool,
) -> Result<(), CallOutcome> {
    arch::set_resume_address(frame, call.resume);
    // A caught signal ends the wait; see `post_linux_signal`.
    let _ = crate::scheduler::with_linux_signals(|state| state.interrupt_at = call.resume);
    match crate::scheduler::block_on_object(pipe.key(), None, frame, || ready().then_some(())) {
        Some(()) => Ok(()),
        None => Err(park(frame)),
    }
}

/// Park unless `ready` answers now; `Err` is the parked outcome.
fn wait_until(
    call: &CallFrame,
    frame: &mut arch::Context,
    ready: impl FnOnce() -> bool,
) -> Result<(), CallOutcome> {
    arch::set_resume_address(frame, call.resume);
    // A caught signal ends the wait with `EINTR`; see `post_linux_signal`.
    let _ = crate::scheduler::with_linux_signals(|state| state.interrupt_at = call.resume);
    match crate::scheduler::block_unless(frame, || ready().then_some(())) {
        Some(()) => Ok(()),
        None => Err(park(frame)),
    }
}

fn set_cloexec(call: &CallFrame, frame: &mut arch::Context, native: NativeServe, fd: usize) {
    let _ = native(
        CallFrame {
            number: SyscallNumber::Fcntl as usize,
            arguments: [fd, abi::fs::F_SETFD, abi::fs::FD_CLOEXEC, 0, 0, 0],
            resume: call.resume,
        },
        frame,
    );
}

fn read_user(address: usize, length: usize) -> Option<Vec<u8>> {
    if length == 0 {
        return Some(Vec::new());
    }
    if !crate::address_space::user_range(address, length, false) {
        return None;
    }
    let mut bytes = vec![0u8; length];
    // SAFETY: the range was admitted as readable memory of this task, and the
    // destination is a fresh buffer of the same length.
    unsafe { core::ptr::copy_nonoverlapping(address as *const u8, bytes.as_mut_ptr(), length) };
    Some(bytes)
}

fn word(bytes: &[u8], at: usize) -> usize {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[at..at + 8]);
    usize::from_le_bytes(raw)
}

fn now_us() -> u64 {
    crate::time::now(abi::time::CLOCK_MONOTONIC).map_or(0, |now| {
        now.seconds as u64 * 1_000_000 + now.nanoseconds as u64 / 1000
    })
}

fn inet_name(port: u16) -> String {
    format!("inet:{port}")
}

fn unix_name(path: &str) -> String {
    format!("unix:{path}")
}

/// Whether an IPv4 address is this machine's.
fn is_local_v4(ip: &[u8; 16]) -> bool {
    ip[..4] == [0, 0, 0, 0] || ip[0] == 127 || ip[..4] == [10, 0, 2, 15]
}

fn loopback(family: u16) -> [u8; 16] {
    let mut ip = [0u8; 16];
    if family == AF_INET6 {
        ip[15] = 1;
    } else {
        ip[..4].copy_from_slice(&[127, 0, 0, 1]);
    }
    ip
}

fn parse(address: usize, length: usize) -> Result<Address, usize> {
    if address == 0 {
        return Err(l::EFAULT);
    }
    if !(2..=128).contains(&length) {
        return Err(l::EINVAL);
    }
    let bytes = read_user(address, length).ok_or(l::EFAULT)?;
    let port = |bytes: &[u8]| u16::from_be_bytes([bytes[2], bytes[3]]);
    match u16::from_le_bytes([bytes[0], bytes[1]]) {
        AF_INET => {
            if length < 16 {
                return Err(l::EINVAL);
            }
            let mut ip = [0u8; 16];
            ip[..4].copy_from_slice(&bytes[4..8]);
            Ok(Address::Inet {
                family: AF_INET,
                ip,
                port: port(&bytes),
            })
        }
        AF_INET6 => {
            if length < 24 {
                return Err(l::EINVAL);
            }
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&bytes[8..24]);
            Ok(Address::Inet {
                family: AF_INET6,
                ip,
                port: port(&bytes),
            })
        }
        AF_UNIX => {
            let path = &bytes[2..];
            let name = match path.first() {
                // The abstract namespace: a leading zero, and every byte after
                // it is the name.
                Some(0) => {
                    let mut name = String::from("@");
                    name.push_str(&String::from_utf8_lossy(&path[1..]));
                    name
                }
                _ => {
                    let end = path
                        .iter()
                        .position(|byte| *byte == 0)
                        .unwrap_or(path.len());
                    String::from_utf8_lossy(&path[..end]).into_owned()
                }
            };
            if name.is_empty() {
                return Err(l::EINVAL);
            }
            Ok(Address::Unix(name))
        }
        AF_UNSPEC => Ok(Address::Unspec),
        _ => Err(EAFNOSUPPORT),
    }
}

/// A `sockaddr_in` or `sockaddr_in6`.
fn record(family: u16, ip: &[u8; 16], port: u16) -> Vec<u8> {
    let mut record = if family == AF_INET6 {
        vec![0u8; 28]
    } else {
        vec![0u8; 16]
    };
    record[..2].copy_from_slice(&family.to_le_bytes());
    record[2..4].copy_from_slice(&port.to_be_bytes());
    if family == AF_INET6 {
        record[8..24].copy_from_slice(ip);
    } else {
        record[4..8].copy_from_slice(&ip[..4]);
    }
    record
}

/// A `sockaddr_un`.
fn unix_record(path: &str) -> Vec<u8> {
    let mut record = Vec::from(AF_UNIX.to_le_bytes());
    match path.strip_prefix('@') {
        Some(name) => {
            record.push(0);
            record.extend_from_slice(name.as_bytes());
        }
        None => {
            record.extend_from_slice(path.as_bytes());
            record.push(0);
        }
    }
    record
}

/// Hand `record` back through a `(sockaddr *, socklen_t *)` pair.
fn give_address(address: usize, length: usize, record: &[u8]) -> Result<(), usize> {
    if address == 0 {
        return Ok(());
    }
    let given = read_user(length, 4).ok_or(l::EFAULT)?;
    let given = u32::from_le_bytes([given[0], given[1], given[2], given[3]]);
    if (given as i32) < 0 {
        return Err(l::EINVAL);
    }
    let count = (given as usize).min(record.len());
    if !put(address, &record[..count]) || !put(length, &(record.len() as u32).to_le_bytes()) {
        return Err(l::EFAULT);
    }
    Ok(())
}

fn answer(result: Result<(), usize>, value: usize) -> CallOutcome {
    match result {
        Ok(()) => CallOutcome::Return(value),
        Err(errno) => linux_error(errno),
    }
}

/// Whether `port` is held, reclaiming a datagram port whose socket is gone.
fn port_taken(kind: usize, port: u16) -> bool {
    if kind != SOCK_DGRAM {
        return crate::local::is_bound(inet_name(port).as_bytes());
    }
    let owners: Vec<u32> = QUEUES
        .lock()
        .iter()
        .filter(|(_, queue)| queue.port == port)
        .map(|(owner, _)| *owner)
        .collect();
    let mut taken = false;
    for owner in owners {
        if crate::syscall::table::signal_mask_in_use(TAG | owner) {
            taken = true;
        } else {
            QUEUES.lock().remove(&owner);
        }
    }
    taken
}

/// Whether socket `id` asked to share its port: `SO_REUSEADDR` or
/// `SO_REUSEPORT`.
fn reuses(id: u32) -> bool {
    let options = OPTIONS.lock();
    [2, 15].iter().any(|name| {
        options
            .get(&(1 << 40 | id as u64, 1, *name))
            .is_some_and(|on| *on != 0)
    })
}

/// Queue a datagram from `source` for the socket at `port` that connected
/// to that source, or else the newest one that connected to nothing.
fn deliver(port: u16, source: u16, bytes: Vec<u8>) {
    let mut queues = QUEUES.lock();
    let connected = queues
        .iter()
        .find(|(_, queue)| queue.port == port && queue.peer == Some(source))
        .map(|(id, _)| *id);
    let chosen = connected.or_else(|| {
        queues
            .iter()
            .rev()
            .find(|(_, queue)| queue.port == port && queue.peer.is_none())
            .map(|(id, _)| *id)
    });
    if let Some(queue) = chosen.and_then(|id| queues.get_mut(&id))
        && queue.items.len() < QUEUE_MAX
    {
        queue.items.push_back((source, bytes));
    }
}

fn ephemeral(kind: usize) -> u16 {
    for _ in 0..EPHEMERAL_SPAN {
        let port =
            (FIRST_EPHEMERAL + NEXT_PORT.fetch_add(1, Ordering::Relaxed) % EPHEMERAL_SPAN) as u16;
        if !port_taken(kind, port) {
            return port;
        }
    }
    0
}

/// Give a datagram socket a port of its own, as its first send or receive
/// does when nothing bound one.
fn bind_datagram(id: u32, socket: &mut Pending) -> Result<(), usize> {
    if socket.port != 0 {
        return Ok(());
    }
    let port = ephemeral(SOCK_DGRAM);
    if port == 0 {
        return Err(EADDRINUSE);
    }
    QUEUES.lock().insert(
        id,
        Queue {
            port,
            peer: None,
            items: VecDeque::new(),
        },
    );
    socket.port = port;
    store(id, socket.clone());
    Ok(())
}

fn socket(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
) -> CallOutcome {
    let [domain, kind, protocol, ..] = call.arguments;
    let family = domain as u16;
    if domain > u16::MAX as usize || !matches!(family, AF_UNIX | AF_INET | AF_INET6) {
        return linux_error(EAFNOSUPPORT);
    }
    let flags = kind & !0xf;
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return linux_error(l::EINVAL);
    }
    let supported = match kind & 0xf {
        SOCK_STREAM => protocol == 0 || (family != AF_UNIX && protocol == 6),
        SOCK_SEQPACKET => family == AF_UNIX && protocol == 0,
        SOCK_DGRAM => protocol == 0 || (family != AF_UNIX && protocol == 17),
        SOCK_RAW => false,
        _ => return linux_error(l::EINVAL),
    };
    if !supported {
        return linux_error(EPROTONOSUPPORT);
    }
    let kind = if kind & 0xf == SOCK_DGRAM {
        SOCK_DGRAM
    } else {
        SOCK_STREAM
    };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) & ID_BITS;
    let Some(fd) = crate::syscall::table::attach_signalfd(TAG | id, pid) else {
        return linux_error(l::EMFILE);
    };
    store(
        id,
        Pending {
            family,
            kind,
            nonblock: flags & SOCK_NONBLOCK != 0,
            address: [0; 16],
            port: 0,
            path: None,
            peer: None,
            timeout_us: 0,
        },
    );
    if flags & SOCK_CLOEXEC != 0 {
        set_cloexec(call, frame, native, fd);
    }
    ANY.store(true, Ordering::Relaxed);
    CallOutcome::Return(fd)
}

fn socketpair(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
) -> CallOutcome {
    let [domain, kind, protocol, pair, ..] = call.arguments;
    if domain != AF_UNIX as usize {
        return linux_error(if matches!(domain, 2 | 10) {
            EOPNOTSUPP
        } else {
            EAFNOSUPPORT
        });
    }
    let flags = kind & !0xf;
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0
        || !matches!(kind & 0xf, SOCK_STREAM | SOCK_DGRAM | SOCK_SEQPACKET)
    {
        return linux_error(l::EINVAL);
    }
    if protocol != 0 {
        return linux_error(EPROTONOSUPPORT);
    }
    let one = Arc::new(crate::pipe::Pipe::new(STREAM_BYTES));
    let two = Arc::new(crate::pipe::Pipe::new(STREAM_BYTES));
    let left = crate::local::Halves {
        reader: crate::pipe::End::reader(Arc::clone(&one)),
        writer: crate::pipe::End::writer(Arc::clone(&two)),
    };
    let right = crate::local::Halves {
        reader: crate::pipe::End::reader(two),
        writer: crate::pipe::End::writer(one),
    };
    let side = Stream {
        family: AF_UNIX,
        local: 0,
        peer: 0,
        nonblock: flags & SOCK_NONBLOCK != 0,
    };
    {
        let mut streams = STREAMS.lock();
        streams.insert(stream_key(&left), side);
        streams.insert(stream_key(&right), side);
    }
    let Some(first) = crate::syscall::attach_local(left, pid) else {
        return linux_error(l::EMFILE);
    };
    let Some(second) = crate::syscall::attach_local(right, pid) else {
        let _ = native(
            CallFrame {
                number: SyscallNumber::Close as usize,
                arguments: [first, 0, 0, 0, 0, 0],
                resume: call.resume,
            },
            frame,
        );
        return linux_error(l::EMFILE);
    };
    let mut both = [0u8; 8];
    both[..4].copy_from_slice(&(first as u32).to_le_bytes());
    both[4..].copy_from_slice(&(second as u32).to_le_bytes());
    if !put(pair, &both) {
        return linux_error(l::EFAULT);
    }
    if flags & SOCK_CLOEXEC != 0 {
        set_cloexec(call, frame, native, first);
        set_cloexec(call, frame, native, second);
    }
    ANY.store(true, Ordering::Relaxed);
    CallOutcome::Return(0)
}

fn bind(socket: Socket, address: usize, length: usize) -> CallOutcome {
    let Socket::Pending(id) = socket else {
        return linux_error(l::EINVAL);
    };
    let Some(mut socket) = pending(id) else {
        return linux_error(l::EBADF);
    };
    if socket.port != 0 || socket.path.is_some() {
        return linux_error(l::EINVAL);
    }
    let address = match parse(address, length) {
        Ok(address) => address,
        Err(errno) => return linux_error(errno),
    };
    match address {
        Address::Unix(path) => {
            if socket.family != AF_UNIX {
                return linux_error(l::EINVAL);
            }
            if socket.kind == SOCK_STREAM && crate::local::is_bound(unix_name(&path).as_bytes()) {
                return linux_error(EADDRINUSE);
            }
            socket.path = Some(path);
        }
        Address::Inet { family, ip, port } => {
            if socket.family == AF_UNIX || (socket.family == AF_INET6 && family != AF_INET6) {
                return linux_error(l::EINVAL);
            }
            if socket.family == AF_INET && family != AF_INET {
                return linux_error(EAFNOSUPPORT);
            }
            if socket.family == AF_INET && !is_local_v4(&ip) {
                return linux_error(EADDRNOTAVAIL);
            }
            let reuse = socket.kind == SOCK_DGRAM && reuses(id);
            let port = if port == 0 {
                ephemeral(socket.kind)
            } else if !reuse && port_taken(socket.kind, port) {
                0
            } else {
                port
            };
            if port == 0 {
                return linux_error(EADDRINUSE);
            }
            if socket.kind == SOCK_DGRAM {
                QUEUES.lock().insert(
                    id,
                    Queue {
                        port,
                        peer: None,
                        items: VecDeque::new(),
                    },
                );
            }
            socket.address = ip;
            socket.port = port;
        }
        Address::Unspec => return linux_error(EAFNOSUPPORT),
    }
    store(id, socket);
    CallOutcome::Return(0)
}

fn listen(pid: u32, fd: usize, socket: Socket) -> CallOutcome {
    let id = match socket {
        Socket::Listener(_) => return CallOutcome::Return(0),
        Socket::Stream(_) => return linux_error(l::EINVAL),
        Socket::Pending(id) => id,
    };
    let Some(mut socket) = pending(id) else {
        return linux_error(l::EBADF);
    };
    if socket.kind != SOCK_STREAM {
        return linux_error(EOPNOTSUPP);
    }
    let name = if socket.family == AF_UNIX {
        match &socket.path {
            Some(path) => unix_name(path),
            None => return linux_error(l::EINVAL),
        }
    } else {
        if socket.port == 0 {
            socket.port = ephemeral(SOCK_STREAM);
        }
        inet_name(socket.port)
    };
    match crate::local::bind(name.as_bytes()) {
        Ok(()) => {}
        Err(abi::Error::AlreadyExists) => return linux_error(EADDRINUSE),
        Err(_) => return linux_error(l::EINVAL),
    }
    if !crate::syscall::table::become_local_listener(fd, pid, name.clone()) {
        crate::local::release(name.as_bytes());
        return linux_error(l::EBADF);
    }
    LISTENERS.lock().insert(
        name,
        Listen {
            family: socket.family,
            port: socket.port,
            address: socket.address,
            nonblock: socket.nonblock,
        },
    );
    forget(id);
    CallOutcome::Return(0)
}

#[allow(clippy::too_many_arguments)]
fn accept(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
    socket: Socket,
    address: usize,
    length: usize,
    flags: usize,
) -> CallOutcome {
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return linux_error(l::EINVAL);
    }
    let name = match socket {
        Socket::Listener(name) => name,
        // A datagram socket has no connections to take.
        Socket::Pending(id) if pending(id).is_some_and(|socket| socket.kind == SOCK_DGRAM) => {
            return linux_error(EOPNOTSUPP);
        }
        _ => return linux_error(l::EINVAL),
    };
    let nonblock = LISTENERS
        .lock()
        .get(&name)
        .is_some_and(|listen| listen.nonblock);
    let halves = match crate::local::accept(name.as_bytes()) {
        Ok(Some(halves)) => halves,
        Ok(None) if nonblock => return linux_error(l::EAGAIN),
        Ok(None) => {
            arch::set_resume_address(frame, call.resume);
            let _ = crate::scheduler::with_linux_signals(|state| state.interrupt_at = call.resume);
            match crate::scheduler::block_unless(frame, || {
                match crate::local::accept(name.as_bytes()) {
                    Ok(None) => None,
                    other => Some(other),
                }
            }) {
                Some(Ok(Some(halves))) => halves,
                Some(_) => return linux_error(l::EINVAL),
                None => return park(frame),
            }
        }
        Err(_) => return linux_error(l::EINVAL),
    };
    let side = {
        let mut streams = STREAMS.lock();
        let side = streams.entry(stream_key(&halves)).or_insert(Stream {
            family: AF_INET,
            local: 0,
            peer: 0,
            nonblock: false,
        });
        side.nonblock = flags & SOCK_NONBLOCK != 0;
        *side
    };
    let Some(fd) = crate::syscall::attach_local(halves, pid) else {
        return linux_error(l::EMFILE);
    };
    if flags & SOCK_CLOEXEC != 0 {
        set_cloexec(call, frame, native, fd);
    }
    let peer = if side.family == AF_UNIX {
        unix_record("")
    } else {
        record(side.family, &loopback(side.family), side.peer)
    };
    answer(give_address(address, length, &peer), fd)
}

fn connect(pid: u32, fd: usize, socket: Socket, address: usize, length: usize) -> CallOutcome {
    let id = match socket {
        Socket::Pending(id) => id,
        Socket::Stream(_) => return linux_error(EISCONN),
        Socket::Listener(_) => return linux_error(l::EINVAL),
    };
    let Some(mut socket) = pending(id) else {
        return linux_error(l::EBADF);
    };
    let target = match parse(address, length) {
        Ok(target) => target,
        Err(errno) => return linux_error(errno),
    };
    if socket.kind == SOCK_DGRAM {
        match target {
            Address::Unspec => socket.peer = None,
            Address::Inet { ip, port, .. } => socket.peer = Some((ip, port)),
            Address::Unix(_) => return linux_error(EAFNOSUPPORT),
        }
        store(id, socket.clone());
        if socket.peer.is_some()
            && let Err(errno) = bind_datagram(id, &mut socket)
        {
            return linux_error(errno);
        }
        if let Some(queue) = QUEUES.lock().get_mut(&id) {
            queue.peer = socket.peer.map(|(_, port)| port);
        }
        return CallOutcome::Return(0);
    }
    let (name, peer) = match target {
        Address::Inet { port, .. } if socket.family != AF_UNIX => (inet_name(port), port),
        Address::Unix(path) if socket.family == AF_UNIX => (unix_name(&path), 0),
        _ => return linux_error(EAFNOSUPPORT),
    };
    if socket.family != AF_UNIX && socket.port == 0 {
        socket.port = ephemeral(SOCK_STREAM);
    }
    let halves = match crate::local::connect_sized(name.as_bytes(), STREAM_BYTES) {
        Ok(halves) => halves,
        Err(abi::Error::Busy) => return linux_error(l::EAGAIN),
        Err(_) => return linux_error(ECONNREFUSED),
    };
    {
        let mut streams = STREAMS.lock();
        streams.insert(
            stream_key(&halves),
            Stream {
                family: socket.family,
                local: socket.port,
                peer,
                nonblock: socket.nonblock,
            },
        );
        // The server's side reads what this side writes.
        streams.insert(
            Arc::as_ptr(halves.writer.pipe()) as usize,
            Stream {
                family: socket.family,
                local: peer,
                peer: socket.port,
                nonblock: false,
            },
        );
    }
    if !crate::syscall::table::become_local(fd, pid, halves) {
        return linux_error(l::EBADF);
    }
    forget(id);
    wake(None);
    CallOutcome::Return(0)
}

fn name(socket: Socket, address: usize, length: usize, peer: bool) -> CallOutcome {
    if address == 0 {
        return linux_error(l::EFAULT);
    }
    let record = match socket {
        Socket::Pending(id) => {
            let Some(socket) = pending(id) else {
                return linux_error(l::EBADF);
            };
            if peer {
                match socket.peer {
                    Some((ip, port)) => record(socket.family, &ip, port),
                    None => return linux_error(ENOTCONN),
                }
            } else if socket.family == AF_UNIX {
                unix_record(socket.path.as_deref().unwrap_or(""))
            } else {
                record(socket.family, &socket.address, socket.port)
            }
        }
        Socket::Stream(halves) => {
            let side = stream(&halves);
            if side.family == AF_UNIX {
                unix_record("")
            } else {
                record(
                    side.family,
                    &loopback(side.family),
                    if peer { side.peer } else { side.local },
                )
            }
        }
        Socket::Listener(name) => {
            if peer {
                return linux_error(ENOTCONN);
            }
            match name.strip_prefix("unix:") {
                Some(path) => unix_record(path),
                None => {
                    let listen = LISTENERS.lock().get(&name).copied().unwrap_or(Listen {
                        family: AF_INET,
                        port: 0,
                        address: [0; 16],
                        nonblock: false,
                    });
                    record(listen.family, &listen.address, listen.port)
                }
            }
        }
    };
    answer(give_address(address, length, &record), 0)
}

/// Write up to `length` bytes, which `fetch` reads from the program, to a
/// stream: all of them at once when they fit the pipe, parking for room.
fn send_stream(
    call: &CallFrame,
    frame: &mut arch::Context,
    halves: &crate::local::Halves,
    length: usize,
    nonblock: bool,
    fetch: impl FnOnce(usize) -> Option<Vec<u8>>,
) -> CallOutcome {
    let pipe = halves.writer.pipe().clone();
    if pipe.is_shut() || !pipe.has_readers() {
        return linux_error(l::EPIPE);
    }
    if length == 0 {
        return CallOutcome::Return(0);
    }
    let need = length.min(pipe.capacity());
    if pipe.remaining() < need {
        if nonblock {
            if pipe.remaining() == 0 {
                return linux_error(l::EAGAIN);
            }
        } else {
            if let Err(parked) = wait_on_pipe(call, frame, &pipe, || {
                pipe.remaining() >= need || !pipe.has_readers() || pipe.is_shut()
            }) {
                return parked;
            }
            if pipe.is_shut() || !pipe.has_readers() {
                return linux_error(l::EPIPE);
            }
        }
    }
    let Some(bytes) = fetch(length.min(pipe.remaining())) else {
        return linux_error(l::EFAULT);
    };
    let count = pipe.write_available(&bytes);
    wake(Some(&pipe));
    CallOutcome::Return(count)
}

/// Read up to `length` bytes off a stream, parking until there are some or
/// the peer has finished.
fn receive_stream(
    call: &CallFrame,
    frame: &mut arch::Context,
    halves: &crate::local::Halves,
    length: usize,
    nonblock: bool,
) -> Result<Vec<u8>, CallOutcome> {
    let pipe = halves.reader.pipe().clone();
    if length == 0 {
        return Ok(Vec::new());
    }
    loop {
        let waiting = pipe.available();
        if waiting > 0 {
            let mut bytes = vec![0u8; length.min(waiting)];
            let count = pipe.read_available(&mut bytes);
            bytes.truncate(count);
            wake(Some(&pipe));
            return Ok(bytes);
        }
        if !pipe.has_writers() {
            return Ok(Vec::new());
        }
        if nonblock {
            return Err(linux_error(l::EAGAIN));
        }
        wait_on_pipe(call, frame, &pipe, || {
            pipe.available() > 0 || !pipe.has_writers()
        })?;
    }
}

fn send_datagram(
    id: u32,
    length: usize,
    target: Option<([u8; 16], u16)>,
    fetch: impl FnOnce(usize) -> Option<Vec<u8>>,
) -> CallOutcome {
    let Some(mut socket) = pending(id) else {
        return linux_error(l::EBADF);
    };
    if socket.kind != SOCK_DGRAM {
        return linux_error(l::EPIPE);
    }
    let Some((_, port)) = target.or(socket.peer) else {
        return linux_error(EDESTADDRREQ);
    };
    if length > DATAGRAM_MAX {
        return linux_error(EMSGSIZE);
    }
    let Some(bytes) = fetch(length) else {
        return linux_error(l::EFAULT);
    };
    if let Err(errno) = bind_datagram(id, &mut socket) {
        return linux_error(errno);
    }
    deliver(port, socket.port, bytes);
    wake(None);
    CallOutcome::Return(length)
}

/// Take the next datagram at the socket's port: `(source port, bytes)`.
fn receive_datagram(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    id: u32,
    flags: usize,
) -> Result<(u16, u16, Vec<u8>), CallOutcome> {
    let Some(mut socket) = pending(id) else {
        return Err(linux_error(l::EBADF));
    };
    if socket.kind != SOCK_DGRAM {
        return Err(linux_error(ENOTCONN));
    }
    bind_datagram(id, &mut socket).map_err(linux_error)?;
    let tid = crate::scheduler::current_tid().unwrap_or(0);
    loop {
        let item = {
            let mut queues = QUEUES.lock();
            queues.get_mut(&id).and_then(|queue| {
                if flags & MSG_PEEK != 0 {
                    queue.items.front().cloned()
                } else {
                    queue.items.pop_front()
                }
            })
        };
        if let Some((source, bytes)) = item {
            DEADLINES.lock().remove(&tid);
            return Ok((socket.family, source, bytes));
        }
        if flags & MSG_DONTWAIT != 0 || socket.nonblock {
            return Err(linux_error(l::EAGAIN));
        }
        if socket.timeout_us != 0 {
            let now = now_us();
            let deadline = *DEADLINES
                .lock()
                .entry(tid)
                .or_insert(now + socket.timeout_us);
            if now >= deadline {
                DEADLINES.lock().remove(&tid);
                return Err(linux_error(l::EAGAIN));
            }
            return Err(super::linux_calls::wait_and_retry(call, frame, native, 0)
                .unwrap_or(CallOutcome::Exit));
        }
        wait_until(call, frame, || {
            QUEUES
                .lock()
                .get(&id)
                .is_some_and(|queue| !queue.items.is_empty())
        })?;
    }
}

#[allow(clippy::too_many_arguments)]
fn sendto(
    call: &CallFrame,
    frame: &mut arch::Context,
    socket: Socket,
    buffer: usize,
    length: usize,
    flags: usize,
    address: usize,
    address_length: usize,
) -> CallOutcome {
    match socket {
        Socket::Stream(halves) => {
            let nonblock = flags & MSG_DONTWAIT != 0 || stream(&halves).nonblock;
            send_stream(call, frame, &halves, length, nonblock, |count| {
                read_user(buffer, count)
            })
        }
        Socket::Pending(id) => {
            let target = if address == 0 {
                None
            } else {
                match parse(address, address_length) {
                    Ok(Address::Inet { ip, port, .. }) => Some((ip, port)),
                    Ok(_) => return linux_error(EAFNOSUPPORT),
                    Err(errno) => return linux_error(errno),
                }
            };
            send_datagram(id, length, target, |count| read_user(buffer, count))
        }
        Socket::Listener(_) => linux_error(ENOTCONN),
    }
}

/// Receive into a kernel buffer of at most `length` bytes: the bytes, the
/// sender's address record, and the datagram's whole length.
fn receive(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    socket: Socket,
    length: usize,
    flags: usize,
) -> Result<(Vec<u8>, Vec<u8>, usize), CallOutcome> {
    match socket {
        Socket::Stream(halves) => {
            let side = stream(&halves);
            let nonblock = flags & MSG_DONTWAIT != 0 || side.nonblock;
            let bytes = receive_stream(call, frame, &halves, length, nonblock)?;
            let from = if side.family == AF_UNIX {
                unix_record("")
            } else {
                record(side.family, &loopback(side.family), side.peer)
            };
            let whole = bytes.len();
            Ok((bytes, from, whole))
        }
        Socket::Pending(id) => {
            let (family, source, mut bytes) = receive_datagram(call, frame, native, id, flags)?;
            let whole = bytes.len();
            bytes.truncate(length);
            Ok((bytes, record(family, &loopback(family), source), whole))
        }
        Socket::Listener(_) => Err(linux_error(ENOTCONN)),
    }
}

#[allow(clippy::too_many_arguments)]
fn recvfrom(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    socket: Socket,
    buffer: usize,
    length: usize,
    flags: usize,
    address: usize,
    address_length: usize,
) -> CallOutcome {
    if length > 0 && !crate::address_space::user_range(buffer, length, true) {
        return linux_error(l::EFAULT);
    }
    let (bytes, from, whole) = match receive(call, frame, native, socket, length, flags) {
        Ok(received) => received,
        Err(outcome) => return outcome,
    };
    if !put(buffer, &bytes) {
        return linux_error(l::EFAULT);
    }
    let count = if flags & MSG_TRUNC != 0 {
        whole
    } else {
        bytes.len()
    };
    answer(give_address(address, address_length, &from), count)
}

/// A `msghdr`'s name, name length's address, and `iovec` list.
type Message = (usize, usize, Vec<(usize, usize)>);

/// Read the [`Message`] a `msghdr` at `header` describes.
fn message(header: usize) -> Result<Message, usize> {
    let bytes = read_user(header, 56).ok_or(l::EFAULT)?;
    let count = word(&bytes, 24);
    if count > 1024 {
        return Err(EMSGSIZE);
    }
    let raw = read_user(word(&bytes, 16), count * 16).ok_or(l::EFAULT)?;
    let list = (0..count)
        .map(|index| (word(&raw, index * 16), word(&raw, index * 16 + 8)))
        .collect();
    Ok((word(&bytes, 0), header + 8, list))
}

fn sendmsg(
    call: &CallFrame,
    frame: &mut arch::Context,
    socket: Socket,
    header: usize,
    flags: usize,
) -> CallOutcome {
    let (address, name_length, list) = match message(header) {
        Ok(parts) => parts,
        Err(errno) => return linux_error(errno),
    };
    let length: usize = list.iter().map(|(_, length)| *length).sum();
    let gather = |limit: usize| -> Option<Vec<u8>> {
        let mut bytes = Vec::with_capacity(limit);
        for (base, length) in &list {
            if bytes.len() >= limit {
                break;
            }
            bytes.extend(read_user(*base, (*length).min(limit - bytes.len()))?);
        }
        Some(bytes)
    };
    match socket {
        Socket::Stream(halves) => {
            let nonblock = flags & MSG_DONTWAIT != 0 || stream(&halves).nonblock;
            send_stream(call, frame, &halves, length, nonblock, gather)
        }
        Socket::Pending(id) => {
            let target = if address == 0 {
                None
            } else {
                let given = read_user(name_length, 4).map_or(0, |raw| {
                    u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
                });
                match parse(address, given as usize) {
                    Ok(Address::Inet { ip, port, .. }) => Some((ip, port)),
                    Ok(_) => return linux_error(EAFNOSUPPORT),
                    Err(errno) => return linux_error(errno),
                }
            };
            send_datagram(id, length, target, gather)
        }
        Socket::Listener(_) => linux_error(ENOTCONN),
    }
}

fn recvmsg(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    socket: Socket,
    header: usize,
    flags: usize,
) -> CallOutcome {
    let (address, name_length, list) = match message(header) {
        Ok(parts) => parts,
        Err(errno) => return linux_error(errno),
    };
    let length: usize = list.iter().map(|(_, length)| *length).sum();
    let (bytes, from, whole) = match receive(call, frame, native, socket, length, flags) {
        Ok(received) => received,
        Err(outcome) => return outcome,
    };
    let mut done = 0;
    for (base, length) in &list {
        if done >= bytes.len() {
            break;
        }
        let take = (*length).min(bytes.len() - done);
        if !put(*base, &bytes[done..done + take]) {
            return linux_error(l::EFAULT);
        }
        done += take;
    }
    if address != 0 {
        let given = read_user(name_length, 4).map_or(0, |raw| {
            u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
        });
        let count = (given as usize).min(from.len());
        if !put(address, &from[..count]) || !put(name_length, &(from.len() as u32).to_le_bytes()) {
            return linux_error(l::EFAULT);
        }
    }
    // No ancillary data, and no flags: `msg_controllen` and `msg_flags`.
    let truncated: u32 = if whole > bytes.len() {
        MSG_TRUNC as u32
    } else {
        0
    };
    if !put(header + 40, &0usize.to_le_bytes()) || !put(header + 48, &truncated.to_le_bytes()) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(if flags & MSG_TRUNC != 0 {
        whole
    } else {
        bytes.len()
    })
}

/// The key a socket's options are kept under.
fn option_key(socket: &Socket) -> u64 {
    match socket {
        Socket::Pending(id) => 1 << 40 | *id as u64,
        Socket::Stream(halves) => stream_key(halves) as u64,
        Socket::Listener(name) => {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in name.bytes() {
                hash = (hash ^ byte as u64).wrapping_mul(0x0100_0000_01b3);
            }
            1 << 41 | (hash & 0xffff_ffff)
        }
    }
}

/// `(type, family, listening)`.
fn describe(socket: &Socket) -> (usize, u16, bool) {
    match socket {
        Socket::Pending(id) => pending(*id).map_or((SOCK_STREAM, AF_INET, false), |socket| {
            (socket.kind, socket.family, false)
        }),
        Socket::Stream(halves) => (SOCK_STREAM, stream(halves).family, false),
        Socket::Listener(name) => (
            SOCK_STREAM,
            LISTENERS
                .lock()
                .get(name)
                .map_or(AF_INET, |listen| listen.family),
            true,
        ),
    }
}

fn known_level(level: usize) -> bool {
    matches!(level, 0 | 1 | 6 | 17 | 41)
}

fn setsockopt(
    socket: Socket,
    level: usize,
    name: usize,
    value: usize,
    length: usize,
) -> CallOutcome {
    if !known_level(level) {
        return linux_error(ENOPROTOOPT);
    }
    if (length as i32) < 0 {
        return linux_error(l::EINVAL);
    }
    // `SO_RCVTIMEO` and `SO_SNDTIMEO`: a `struct timeval`.
    if level == 1 && matches!(name, 20 | 21) {
        if length < 16 {
            return linux_error(l::EINVAL);
        }
        let Some(raw) = read_user(value, 16) else {
            return linux_error(l::EFAULT);
        };
        let seconds = word(&raw, 0) as i64;
        let micros = word(&raw, 8) as i64;
        if !(0..1_000_000).contains(&micros) || seconds < 0 {
            return linux_error(33);
        }
        let total = seconds as u64 * 1_000_000 + micros as u64;
        if name == 20
            && let Socket::Pending(id) = socket
            && let Some(mut pending) = pending(id)
        {
            pending.timeout_us = total;
            store(id, pending);
        }
        OPTIONS.lock().insert(
            (option_key(&socket), level, name),
            total.min(u32::MAX as u64) as u32,
        );
        return CallOutcome::Return(0);
    }
    if length < 4 {
        return linux_error(l::EINVAL);
    }
    let Some(raw) = read_user(value, 4) else {
        return linux_error(l::EFAULT);
    };
    OPTIONS.lock().insert(
        (option_key(&socket), level, name),
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
    );
    CallOutcome::Return(0)
}

fn getsockopt(
    socket: Socket,
    level: usize,
    name: usize,
    value: usize,
    length: usize,
) -> CallOutcome {
    let Some(raw) = read_user(length, 4) else {
        return linux_error(l::EFAULT);
    };
    let given = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    if (given as i32) < 0 {
        return linux_error(l::EINVAL);
    }
    if !known_level(level) {
        return linux_error(ENOPROTOOPT);
    }
    let (kind, family, listening) = describe(&socket);
    let stored = OPTIONS
        .lock()
        .get(&(option_key(&socket), level, name))
        .copied();
    let int = |value: u32| Vec::from(value.to_le_bytes());
    let bytes = match (level, name) {
        (1, 20) | (1, 21) => {
            let total = stored.unwrap_or(0) as usize;
            let mut timeval = Vec::from((total / 1_000_000).to_le_bytes());
            timeval.extend_from_slice(&(total % 1_000_000).to_le_bytes());
            timeval
        }
        (1, 13) => vec![0u8; 8],
        (1, 3) => int(kind as u32),
        (1, 4) => int(0),
        (1, 7) | (1, 8) => int(stored.map_or(212_992, |size| size.saturating_mul(2))),
        (1, 30) => int(u32::from(listening)),
        (1, 38) => int(match (family, kind) {
            (AF_UNIX, _) => 0,
            (_, SOCK_DGRAM) => 17,
            _ => 6,
        }),
        (1, 39) => int(u32::from(family)),
        (6, 2) => int(stored.unwrap_or(65_483)),
        _ => int(stored.unwrap_or(0)),
    };
    let count = (given as usize).min(bytes.len());
    if !put(value, &bytes[..count]) || !put(length, &(count as u32).to_le_bytes()) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(0)
}

fn shutdown(socket: Socket, how: usize) -> CallOutcome {
    if how > 2 {
        return linux_error(l::EINVAL);
    }
    let Socket::Stream(halves) = socket else {
        return linux_error(ENOTCONN);
    };
    if how != 0 {
        halves.writer.pipe().shut();
        wake(Some(halves.writer.pipe()));
    }
    if how != 1 {
        halves.reader.pipe().shut();
        wake(Some(halves.reader.pipe()));
    }
    CallOutcome::Return(0)
}

fn set_nonblock(socket: &Socket, on: bool) {
    match socket {
        Socket::Pending(id) => {
            if let Some(pending) = PENDING.lock().get_mut(id) {
                pending.nonblock = on;
            }
        }
        Socket::Stream(halves) => {
            let mut streams = STREAMS.lock();
            let side = streams.entry(stream_key(halves)).or_insert(Stream {
                family: AF_UNIX,
                local: 0,
                peer: 0,
                nonblock: false,
            });
            side.nonblock = on;
        }
        Socket::Listener(name) => {
            if let Some(listen) = LISTENERS.lock().get_mut(name) {
                listen.nonblock = on;
            }
        }
    }
}

fn is_nonblock(socket: &Socket) -> bool {
    match socket {
        Socket::Pending(id) => pending(*id).is_some_and(|pending| pending.nonblock),
        Socket::Stream(halves) => stream(halves).nonblock,
        Socket::Listener(name) => LISTENERS
            .lock()
            .get(name)
            .is_some_and(|listen| listen.nonblock),
    }
}

fn fcntl(socket: Socket, command: usize, argument: usize) -> Option<CallOutcome> {
    match command {
        abi::fs::F_GETFL => Some(CallOutcome::Return(
            O_RDWR | if is_nonblock(&socket) { O_NONBLOCK } else { 0 },
        )),
        abi::fs::F_SETFL => {
            set_nonblock(&socket, argument & O_NONBLOCK != 0);
            Some(CallOutcome::Return(0))
        }
        _ => None,
    }
}

fn ioctl(socket: Socket, request: usize, argument: usize) -> Option<CallOutcome> {
    match request as u32 {
        FIONBIO => {
            let Some(raw) = read_user(argument, 4) else {
                return Some(linux_error(l::EFAULT));
            };
            set_nonblock(&socket, raw != [0, 0, 0, 0]);
            Some(CallOutcome::Return(0))
        }
        FIONREAD => {
            let waiting = match &socket {
                Socket::Stream(halves) => halves.reader.pipe().available(),
                Socket::Pending(id) => QUEUES
                    .lock()
                    .get(id)
                    .and_then(|queue| queue.items.front().map(|(_, bytes)| bytes.len()))
                    .unwrap_or(0),
                Socket::Listener(_) => 0,
            };
            Some(if put(argument, &(waiting as u32).to_le_bytes()) {
                CallOutcome::Return(0)
            } else {
                linux_error(l::EFAULT)
            })
        }
        _ => None,
    }
}
