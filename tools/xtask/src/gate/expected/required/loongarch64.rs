//! tools/xtask/src/gate/expected/required/loongarch64.rs
//!
//! What the LoongArch64 boot must print, as `required_lines` answers it.
//!
//! This machine boots the same shared image as the others, but its own
//! bring-up facts are different: it has one CPU, no external interrupt
//! controller and no audio device, so the rows that describe those things on
//! the other machines are not rows this gate can require.  The contest disk
//! is not part of this image either; the lines below are what the shared
//! kernel's own volume and native demo programs produce on QEMU's
//! `loongarch64 virt`.

/// The lines this machine's boot must print.
///
/// The boolean is whether the match must be exact (`true`) or may be a
/// prefix (`false`), which is the distinction `gate.rs` explains.
pub(crate) fn lines() -> &'static [(&'static str, bool)] {
    &[
        (
            concat!(
                "protofire ",
                env!("CARGO_PKG_VERSION"),
                ": entered via dtb, console up, stage 1"
            ),
            true,
        ),
        ("protofire: device tree v", false),
        (
            "protofire: page table built and installed, 4 KiB granule",
            true,
        ),
        (
            "protofire: frame pool 16384 frame(s), 16384 free, 0 in page tables, pool check ok",
            true,
        ),
        ("protofire: interrupt table installed, interrupts on", true),
        (
            "protofire: interrupt path not exercised (this machine has no controller to raise one)",
            true,
        ),
        ("protofire: heap at ", false),
        ("protofire: virtio-blk negotiated flush=", false),
        ("protofire: block device from virtio-blk on pci", true),
        ("protofire: virtio-blk wrote and read back sector ", false),
        ("protofire: heap checked after mount, carved ", false),
        (
            "protofire: syscall table installed, 99 number(s) served",
            true,
        ),
        ("protofire: mac policy enabled, ", false),
        ("protofire: no external interrupt controller", true),
        ("protofire: timer line enabled = 0", true),
        ("protofire: cpus online = 1", true),
        ("protofire: services installed = 2, frozen", true),
        (
            "protofire: /service lists 2 service(s), installed and frozen",
            true,
        ),
        ("protofire: /dev lists 2 device(s)", true),
        ("protofire: virtio-net up, address ", false),
        ("protofire: dhcp leased ", false),
        ("protofire: virtio-net arp reply ", false),
        ("protofire: slaac configured ", false),
        ("protofire: program 1 mapped at ", false),
        ("protofire: program 2 mapped at ", false),
        ("protofire: program 3 mapped at ", false),
        ("protofire: entering ring 3", true),
        ("protofire: every program exited, ", false),
        ("protofire: exit statuses 1 -> 0, 2 -> 0, 3 -> 0", true),
        ("protofire: task placings home ", false),
        ("protofire: address spaces reaped ", false),
    ]
}
