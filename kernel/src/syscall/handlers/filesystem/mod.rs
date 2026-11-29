//! kernel/src/syscall/handlers/filesystem/mod.rs
//!
//! The path calls: opening, reading, writing, and what a descriptor reports.
//!
//! One family of the calls `syscall::handlers` serves.  It sees the
//! module's imports because a child module may reach its parent's items.

pub(super) use super::*;

mod descriptor;
mod dir;
mod io;
mod metadata;
mod xattr;

pub use descriptor::*;
pub use dir::*;
pub use io::*;
pub use metadata::*;
pub use xattr::*;
