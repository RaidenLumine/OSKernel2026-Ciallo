//! kernel/src/xhci/rings.rs
//!
//! The command ring and the event ring.
//!
//! One `impl XhciController` block of several: Rust lets a type's
//! inherent methods be spread across a module tree, and this file is the
//! slice a reader opens when that is what they came for.  It sees the
//! controller's private fields because a child module may reach its
//! parent's items, which is why the split changed no visibility.

use super::*;

impl XhciController {
    /// Send a command TRB and wait for its completion event.
    pub(super) unsafe fn send_command(&mut self, trb: Trb) -> Result<Trb> {
        // SAFETY: `send_command` operates on this controller's command and
        // event rings, both owned by `self`.
        unsafe {
            post_cmd_trb(self, trb)?;
            // The command's slot on the ring is given back once its completion
            // has been seen -- or once waiting for one has given up, because a
            // command that never completed holds nothing that a later one can
            // be keyed on either.
            let outcome = await_cmd_completion(self);
            self.cmd_ring.release(1);
            outcome
        }
    }

    /// The cycle bit the controller's event-ring producer is using at the
    /// consumer's current position.
    fn event_cycle(&self) -> u32 {
        if self.evt_ccs { TRB_CYCLE_BIT } else { 0 }
    }

    /// The event the controller has posted at the consumer's position, or
    /// `None` while that slot still belongs to the previous lap.
    ///
    /// The cycle bit is taken from the control word **first**, on its own.
    /// An event TRB is published in address order -- parameter, status, then
    /// the control word the cycle bit lives in -- so a control word that
    /// already reads as the expected cycle is a promise that the rest of the
    /// entry is in place; and the rest is read only after that promise, with
    /// the control word checked again so a slot rewritten underneath the read
    /// is refused rather than half-accepted.  A single read of the whole
    /// `Trb` is not one access -- the compiler emits two, and the controller
    /// can publish its event between them -- which is how this used to return
    /// an entry with a matching cycle bit and a zeroed parameter, and how a
    /// transfer that had completed came back as a timeout.
    ///
    /// # Safety
    ///
    /// The controller is the one this object was built for and its event
    /// ring is still mapped.
    pub(super) unsafe fn peek_event(&self) -> Option<Trb> {
        // SAFETY: the dequeue index stays inside the segment, which the
        // controller owns through this object; the four word reads are the
        // four words of the entry at that index.
        unsafe {
            let base = ring_trb_ptr(&self.event_ring, self.evt_dequeue) as *const u32;
            let control = read_volatile(base.add(3));
            if control & TRB_CYCLE_BIT != self.event_cycle() {
                return None;
            }
            let parameter =
                read_volatile(base) as u64 | (u64::from(read_volatile(base.add(1))) << 32);
            let status = read_volatile(base.add(2));
            if read_volatile(base.add(3)) != control {
                return None;
            }
            Some(Trb {
                parameter,
                status,
                control,
            })
        }
    }

    /// Consume the event at the consumer's position and move on.
    ///
    /// The wrap is the *segment size* the ERST states, because that is where
    /// the controller's producer wraps and flips its cycle state; the event
    /// ring carries no Link TRB.  ERDP is written with EHB set, which
    /// acknowledges the event and is the value the controller tests its
    /// event-ring-full condition against, so a consumer that stays in step is
    /// also what keeps the controller willing to post the next event.
    ///
    /// # Safety
    ///
    /// As [`Self::peek_event`].
    pub(super) unsafe fn advance_event_ring(&mut self) {
        self.evt_dequeue += 1;
        if self.evt_dequeue >= RING_SEGMENT_TRBS as u32 {
            self.evt_dequeue = 0;
            self.evt_ccs = !self.evt_ccs;
        }
        let erdp = self.event_ring.phys_addr() as u64 + self.evt_dequeue as u64 * TRB_SIZE as u64;
        // SAFETY: the runtime window belongs to this controller, and ERDP is
        // one of the interrupter's own registers.
        unsafe {
            reg_write64_lo_hi(
                self.runtime_base,
                XHCI_RT_IR_BASE + XHCI_RT_ERDP_LOW,
                XHCI_RT_IR_BASE + XHCI_RT_ERDP_HIGH,
                erdp | (1u64 << 3), // EHB: write 1 to clear
            );
        }
    }
}
