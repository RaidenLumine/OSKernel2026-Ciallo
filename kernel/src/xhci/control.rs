//! kernel/src/xhci/control.rs
//!
//! The EP0 path and the descriptors it reads.
//!
//! One `impl XhciController` block of several: Rust lets a type's
//! inherent methods be spread across a module tree, and this file is the
//! slice a reader opens when that is what they came for.  It sees the
//! controller's private fields because a child module may reach its
//! parent's items, which is why the split changed no visibility.

use super::*;

impl XhciController {
    /// Submit a control transfer on EP0 of the given slot.
    /// Returns the number of bytes transferred (data stage length).
    ///
    /// # Safety
    ///
    /// The slot must be addressed and its EP0 ring live; `buffer` must be the
    /// transfer's own staging buffer, since the device writes into it.
    pub unsafe fn control_transfer(
        &mut self,
        slot_id: u8,
        setup: &SetupPacket,
        data_buf: &mut [u8],
        direction_in: bool,
    ) -> Result<usize> {
        // SAFETY: as the commands above -- the transfer goes through this
        // controller's rings, and the slot's endpoint is one it configured.
        unsafe {
            let idx = slot_id as usize - 1;
            let ep0_ring = self.ep0_transfer_rings[idx]
                .as_mut()
                .ok_or(abi::Error::InvalidArgument)?;

            // Build the setup packet as bytes.
            let setup_bytes: &[u8; 8] = { core::mem::transmute(setup) };

            // We need a DMA buffer for data if direction is IN.
            let data_dma: Option<DmaBuffer> = if direction_in && !data_buf.is_empty() {
                let nframes = data_buf.len().div_ceil(4096);
                let buf = DmaBuffer::allocate(nframes).ok_or(abi::Error::OutOfMemory)?;
                Some(buf)
            } else {
                None
            };

            let data_phys = data_dma.as_ref().map(|b| b.phys_addr() as u64).unwrap_or(0);
            let data_len = data_buf.len() as u32;

            // Setup Stage TRB.  The 8-byte setup packet is carried in the
            // parameter field, so the IDT (Immediate Data) bit must be set --
            // QEMU 8.2.2's xhci_fire_ctl_transfer rejects the TD without it.
            // TRT (bits 17:16) tells the controller the data-stage direction;
            // QEMU instead derives it from bmRequestType.
            let trt: u32 = if data_len > 0 {
                if direction_in { 3 } else { 2 } // IN / OUT
            } else {
                0 // no data stage
            };

            // Append the TD to the persistent EP0 transfer ring.  The
            // controller tracks this endpoint's dequeue in its own state, so
            // clearing the ring between transfers strands a fresh TD behind a
            // dequeue pointer that has already moved on; the ring is
            // therefore written at its position, and the position carries the
            // cycle state that makes a wrapped lap readable.  The whole TD is
            // reserved in one lap first: a TD that crossed the Link TRB would
            // carry two cycle states and stop the controller between stages.
            let ring_phys = ep0_ring.phys_addr();
            let stages: u32 = 1 + u32::from(data_len > 0) + 1;
            let setup_trb = Trb {
                parameter: u64::from_le_bytes(*setup_bytes),
                status: 8, // 8 bytes to transfer
                control: trb_control(trb_type::SETUP_STAGE, 0) | TRB_IDT | (trt << 16),
            };

            // Data Stage TRB (only when there is a data stage).
            let data_trb = if data_len > 0 {
                let data_dir_flag: u32 = if direction_in { TRB_DIR_IN } else { 0 };
                Some(Trb {
                    parameter: data_phys,
                    status: data_len & TRB_TL_MASK,
                    control: trb_control(trb_type::DATA_STAGE, 0) | data_dir_flag,
                })
            } else {
                None
            };

            // Status Stage TRB (opposite direction from data).
            let status_dir: u32 = if direction_in { 0 } else { TRB_DIR_IN };
            let status_trb = Trb {
                parameter: 0,
                status: 0,
                control: trb_control(trb_type::STATUS_STAGE, 0) | status_dir | TRB_IOC,
            };

            // The transfer event names the TRB that carries Interrupt On
            // Completion, and that address is the completion's identity: the
            // status stage is the last TRB of the TD, so its slot is where
            // the position lands minus one.
            // The ring takes room for the whole TD and places its TRBs, so the
            // TD never straddles the Link TRB and never writes over a TRB the
            // controller has not read.
            ep0_ring.reserve(stages)?;
            ep0_ring.place(setup_trb);
            if let Some(data_trb) = data_trb {
                ep0_ring.place(data_trb);
            }
            ep0_ring.place(status_trb);
            // The event names the TRB carrying Interrupt On Completion, which
            // is the last of the TD -- the position the pushes left behind.
            let status_trb_phys = ring_phys + (ep0_ring.pos.index - 1) as u64 * TRB_SIZE as u64;

            // Ring doorbell for EP0 of this slot: doorbell array slot
            // `slot_id` (byte offset slot_id * 4), value = target endpoint
            // DCI (1 = EP0).  QEMU decodes reg >>= 2 as the slot and
            // `val & 0xff` as the endpoint.
            {
                write_volatile(
                    self.doorbell_base.add(slot_id as usize),
                    DOORBELL_TARGET_EP0,
                );
            }

            // Poll for Transfer Event on the event ring.  The event's length
            // field is the residual (bytes not transferred) of the reporting
            // TRB, so transferred = requested - residual.
            // Wait for this TD's completion, then hand its TRBs back to the
            // ring -- on either outcome, because a TD that timed out has no
            // completion left to key the release on.
            let outcome = self
                .poll_transfer_event(slot_id, DOORBELL_TARGET_EP0, status_trb_phys)
                .map_err(|_| abi::Error::TimedOut);
            if let Some(ring) = self.ep0_transfer_rings[idx].as_mut() {
                ring.release(stages);
            }
            let residual = outcome?;
            let transferred = data_len.saturating_sub(residual);

            // Copy data out if direction was IN.
            if let Some(ref dma) = data_dma {
                let src = dma.as_ptr();
                let len = data_buf.len().min(transferred as usize);
                {
                    core::ptr::copy_nonoverlapping(src, data_buf.as_mut_ptr(), len);
                }
            }

            Ok(transferred as usize)
        }
    }

    /// Poll the event ring for the Transfer Event that names `trb_phys`.
    ///
    /// A Transfer Event's parameter field is the address of the TRB that
    /// produced it, and that is the completion's identity: the slot and the
    /// endpoint say whose ring, and the address says *which* transfer.  A
    /// ring that is out of step therefore surfaces as a timeout rather than
    /// as a plausible-looking completion for a transfer that never finished.
    ///
    /// Transfer events belonging to a HID interrupt endpoint are delivered
    /// and re-armed rather than dropped, so a bulk or data transfer never
    /// steals a report from the shared event ring.
    pub(super) unsafe fn poll_transfer_event(
        &mut self,
        expected_slot: u8,
        expected_dci: u32,
        trb_phys: u64,
    ) -> Result<u32> {
        // SAFETY: the event ring is this controller's, and the dequeue index is
        // advanced in step with what the device wrote.
        unsafe {
            for _ in 0..10_000_000 {
                let Some(evt) = self.peek_event() else {
                    continue;
                };
                // Advance and acknowledge -- shared by all event types.
                self.advance_event_ring();

                if evt.trb_type() != trb_type::TRANSFER_EVENT {
                    continue;
                }
                if evt.slot_id() == expected_slot
                    && u32::from(evt.endpoint_id()) == expected_dci
                    && evt.parameter == trb_phys
                {
                    let cc = evt.completion_code();
                    if cc != cc::SUCCESS {
                        return Err(abi::Error::InvalidArgument);
                    }
                    // Transferred = requested - residual.
                    return Ok(evt.status & TRB_TL_MASK);
                }
                // Not ours: a HID endpoint's completed report is delivered
                // and re-armed here rather than dropped.
                self.dispatch_event(&evt);
            }
            Err(abi::Error::TimedOut)
        }
    }

    /// Read the device descriptor via control transfer on EP0.
    /// Uses the 8-byte setup packet + 18-byte data transfer.
    /// Note: For USB 3.0 ports, the device descriptor request is
    /// usually dispatched by the controller itself during Address Device
    /// when BSR=0.  This function is provided for explicit re-read.
    ///
    /// # Safety
    ///
    /// As [`Self::control_transfer`] -- the request goes through this
    /// controller's rings for a slot it enabled.
    pub unsafe fn get_device_descriptor(&mut self, slot_id: u8) -> Result<UsbDeviceDescriptor> {
        // SAFETY: the descriptor request goes through this controller's rings
        // for a slot it enabled.
        unsafe {
            let setup = SetupPacket::get_descriptor_device(18);
            let mut buf = [0u8; 18];
            self.control_transfer(slot_id, &setup, &mut buf, true)?;

            // Parse the descriptor.
            let desc: UsbDeviceDescriptor = { core::ptr::read_unaligned(buf.as_ptr() as *const _) };
            Ok(desc)
        }
    }

    /// Read the full configuration descriptor for a slot: the 9-byte
    /// header for `wTotalLength`, then the whole blob.
    pub(super) unsafe fn read_config_descriptor(
        &mut self,
        slot_id: u8,
    ) -> abi::Result<alloc::vec::Vec<u8>> {
        // SAFETY: as above -- reading the configuration descriptor reuses the
        // control transfer path.
        unsafe {
            let mut header_buf = [0u8; 9];
            let setup9 = SetupPacket::get_descriptor_configuration(9);
            self.control_transfer(slot_id, &setup9, &mut header_buf, true)?;
            let total_len = u16::from_le_bytes([header_buf[2], header_buf[3]]) as usize;
            if !(9..=4096).contains(&total_len) {
                crate::usb_log!("[xhci  ] invalid config descriptor length {}", total_len);
                return Err(abi::Error::InvalidArgument);
            }

            let mut config_buf = alloc::vec![0u8; total_len];
            let setup_full = SetupPacket::get_descriptor_configuration(total_len as u16);
            let n = self.control_transfer(slot_id, &setup_full, &mut config_buf, true)?;
            crate::usb_log!(
                "[xhci  ] slot {} config len={} got={} bytes={:02x?}",
                slot_id,
                total_len,
                n,
                &config_buf[..]
            );
            Ok(config_buf)
        }
    }
}
