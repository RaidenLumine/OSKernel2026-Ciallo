//! tools/xtask/src/gate/expected/required/mod.rs
//!
//! One machine's required lines per file.
//!
//! `gate.rs` asks whether a boot printed what it should, and the answer is a
//! property of one image rather than of the gate: the lists differ because the
//! machines differ, and an arm holding three of them was three thousand lines
//! with no boundary a reader could hold.  Each file here answers for one
//! machine, so "what must the aarch64 boot print" is one file to open.
//!
//! `riscv64.rs` serves both riscv64 images: the AIA variant boots the same
//! binary against a tree that names an IMSIC instead of a PLIC, and what
//! differs between them is the controller, which `controller_rows` holds.

pub(crate) mod aarch64;
pub(crate) mod loongarch64;
pub(crate) mod riscv64;
pub(crate) mod x86_64;
