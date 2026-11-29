//! net/src/transport/tcp/options.rs
//!
//! The option bytes a segment carries.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// The options a program may read and change.
    pub fn options(&self) -> crate::options::Options {
        self.options
    }

    /// Set one option, answering the value's width.
    ///
    /// The value goes through [`crate::options::Options::set`], which is where
    /// the four options and their widths live; what this adds is the one thing
    /// only the connection can do, which is to apply a size to the state it
    /// governs.  `SO_RCVBUF` needs nothing applied, because
    /// [`Connection::advertised_window`] reads it every time a segment is
    /// built; `SO_SNDBUF` is applied here, and it shrinks the congestion
    /// window when it names something smaller than what slow start has already
    /// grown to.
    pub fn set_option(&mut self, level: u32, name: u32, value: &[u8]) -> abi::Result<()> {
        self.options.set(level, name, value)?;
        // A send buffer smaller than the window already open is a ceiling the
        // sender has already passed: the acknowledgement that grew it is
        // history, and the next write must respect the new number rather than
        // the one that was in force when it was sent.
        self.cwnd = self.cwnd.min(self.options.send_buffer());
        Ok(())
    }

    /// Read one option into `into`, answering how many bytes were written.
    pub fn get_option(&self, level: u32, name: u32, into: &mut [u8]) -> abi::Result<usize> {
        self.options.get(level, name, into)
    }
}
