//! kernel/src/net/probes/card.rs
//!
//! The two recording cards the probes hand to the stack.
//!
//! A probe drives the real path and then reads what reached the wire, which
//! needs a `LinkDevice` that keeps the frames rather than sending them.  Both
//! cards are here rather than beside their first user because three probes in
//! three different groups use them, and a copy in each group would be three
//! cards whose answers a reader has to compare.

use alloc::vec::Vec;
use netdev::LinkDevice;
use sync::Mutex;

/// A card that records the frames it was given, for the forwarding probe.
///
/// The question is not "did the call report a forward" but "what did the card
/// receive": a forwarding path that composed a frame and then lost it would
/// look like a forward from every counter the tables keep, and a frame with the
/// wrong hop count looks like a forward from a count alone.  So the probe reads
/// the bytes.
pub(super) struct RecordingCard {
    frames: Mutex<Vec<Vec<u8>>>,
}

impl RecordingCard {
    pub(super) fn new() -> Self {
        Self {
            frames: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn frames(&self) -> Vec<Vec<u8>> {
        self.frames.lock().clone()
    }
}

impl LinkDevice for RecordingCard {
    fn hardware_address(&self) -> [u8; 6] {
        [0x02; 6]
    }

    fn submit_frame(&self, frame: &[u8]) -> abi::Result<()> {
        self.frames.lock().push(Vec::from(frame));
        Ok(())
    }

    fn receive_frame(&self, _into: &mut [u8]) -> abi::Result<Option<usize>> {
        Ok(None)
    }

    fn maximum_frame_len(&self) -> usize {
        1514
    }
}

/// A card that records how many frames reached it, for the filter's outbound
/// half.
///
/// The question that half asks is not "did the call report a refusal" but "did
/// the frame reach the card", and the two are different: a send that submitted
/// the frame and then returned an error looks like a refusal from the caller's
/// side and is a packet on the wire.  So the probe needs a card whose only job
/// is to count.
pub(super) struct CountingCard {
    frames: core::sync::atomic::AtomicUsize,
}

impl CountingCard {
    pub(super) fn new() -> Self {
        Self {
            frames: core::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub(super) fn count(&self) -> usize {
        self.frames.load(core::sync::atomic::Ordering::Relaxed)
    }
}

impl LinkDevice for CountingCard {
    fn hardware_address(&self) -> [u8; 6] {
        [0x02; 6]
    }

    fn submit_frame(&self, _frame: &[u8]) -> abi::Result<()> {
        self.frames
            .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn receive_frame(&self, _into: &mut [u8]) -> abi::Result<Option<usize>> {
        Ok(None)
    }

    fn maximum_frame_len(&self) -> usize {
        1514
    }
}
