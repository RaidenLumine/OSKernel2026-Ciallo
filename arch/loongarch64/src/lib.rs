//! arch/loongarch64/src/lib.rs
//!
//! The LoongArch64 machine, as far as the bring-up image can ask it anything.
//!
//! This crate is a sibling of `arch/x86_64`, `arch/aarch64` and
//! `arch/riscv64`.  RFC 0027 records why a fourth machine is a fourth crate:
//! a missing operation is then a build failure for the machine missing it,
//! not a `cfg` arm nobody compiled.  The first operation the bring-up image
//! needs is the interrupt flag, which `sync`'s spinlock closes around every
//! acquisition.  The rest of the machine's surface is added as the shared
//! kernel is ported, not stubbed here to make a build go green.
//!
//! ## No crate-level architecture gate
//!
//! A crate-level gate would empty the crate, and its host tests with it, on
//! every target but LoongArch64.  Each module keeps its own `cfg(target_os)`
//! arm: a host has no `CRMD` to read, so that arm is a no-op a test can run.

#![no_std]

pub mod interrupts;
