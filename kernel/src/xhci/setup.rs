//! kernel/src/xhci/setup.rs
//!
//! Bringing a controller from reset to rings running.
//!
//! One `impl XhciController` block of several: Rust lets a type's
//! inherent methods be spread across a module tree, and this file is the
//! slice a reader opens when that is what they came for.  It sees the
//! controller's private fields because a child module may reach its
//! parent's items, which is why the split changed no visibility.

use super::*;

impl XhciController {
    /// Initialise a new xHCI controller given BAR0 physical address and
    /// size. Returns `None` if MMIO mapping fails or the controller
    /// is not usable.
    ///
    /// # Safety
    ///
    /// `bar0_phys` and `bar0_size` must describe the controller's BAR0 as PCI
    /// enumeration reported it, so that the range is live MMIO; the mapping
    /// this builds is what makes every later register access sound.
    pub unsafe fn new(bar0_phys: u64, _bar0_size: usize) -> Option<alloc::boxed::Box<Self>> {
        // SAFETY: the caller passes a BAR address PCI enumeration produced; the
        // mapping this block performs is what makes every later register access
        // sound.
        unsafe {
            // The region is BAR0 of a function the bus scan reported, and the
            // scan mapped it uncached: the physical address is this boot's
            // identity-mapped virtual one, so the registers are reached
            // through the address as it stands.  A second mapping of a window
            // already mapped is a call that answers false, and a driver that
            // treated that as "the controller is unusable" would skip a
            // controller it had already made usable -- which is the failure
            // the first bring-up printed.
            //
            // SAFETY: the caller's contract is that `bar0_phys` and
            // `bar0_size` describe this controller's BAR0 as the scan mapped
            // it, so the range is live MMIO; every register this body touches
            // is one the xHCI specification puts inside that window.
            let mmio_base = bar0_phys as *mut u8;

            // Read CAPLENGTH (byte 0 of BAR0).
            let caplen = read_volatile(mmio_base as *const u8) as usize;
            let op_base = mmio_base.add(caplen) as *mut u32;

            // Read capability registers.
            let cap = mmio_base as *const u32;
            let hcsparams1 = read_volatile(cap.add(XHCI_CAP_HCSPARAMS1 / 4));
            let hccparams1 = read_volatile(cap.add(XHCI_CAP_HCCPARAMS1 / 4));
            let dboff = read_volatile(cap.add(XHCI_CAP_DBOFF / 4)) as usize;
            let rtsoff = read_volatile(cap.add(XHCI_CAP_RTSOFF / 4)) as usize;

            let max_slots = (hcsparams1 & HCSPARAMS1_MAX_SLOTS_MASK) as u8;
            let max_ports =
                ((hcsparams1 & HCSPARAMS1_MAX_PORTS_MASK) >> HCSPARAMS1_MAX_PORTS_SHIFT) as u8;
            let context_size: u8 = if hccparams1 & HCCPARAMS1_CSZ != 0 {
                64
            } else {
                32
            };

            let doorbell_base = mmio_base.add(dboff) as *mut u32;
            let runtime_base = mmio_base.add(rtsoff) as *mut u32;

            // Read page size.
            let page_size = read_volatile(op_base.add(XHCI_OP_PAGESIZE / 4));

            // The scratchpad buffers a controller declares are the driver's to
            // allocate *before* the controller leaves the Halted state, and
            // DCBAA[0] is the array that names them.  QEMU's `qemu-xhci`
            // declares none and every machine this tree has ever booted read
            // zero here, which is exactly why this field went unread: on a
            // real controller the count is at least one, and a driver that
            // does not provide the array starts a controller that then reads
            // slot contexts out of an address the driver never wrote.  The
            // buffers are one controller page each -- PAGESIZE, in the 4 KiB
            // units the register states.
            let hcsparams2 = read_volatile(cap.add(XHCI_CAP_HCSPARAMS2 / 4));
            let scratchpad_count = hcsparams2_scratchpad_count(hcsparams2);
            // A controller that declares none needs no page size and no
            // buffers (QEMU's is one), so the page-size register is only
            // consulted for a controller that does.  A declared count whose
            // page size will not be read as one is named before this
            // controller is dropped: returning `None` here looks exactly like
            // "no controller on this machine", and a bring-up log has to be
            // able to tell those two apart.
            //
            // One controller page per buffer, and one 64-bit array entry per
            // buffer.  Both are byte counts a device stated, so they go
            // through `DmaBuffer::allocate_bytes`, which is where the frame
            // arithmetic lives: a driver that divided by the frame size would
            // be a driver that knows how memory is divided.
            let scratchpad_page_bytes = if scratchpad_count == 0 {
                None
            } else {
                let Some(bytes) = page_size_bytes(page_size) else {
                    crate::usb_log!(
                        "[xhci  ] the controller declares {} scratchpad buffer(s) but its page-size register reads {:#x}, which is not a page size -- skipping this controller",
                        scratchpad_count,
                        page_size
                    );
                    return None;
                };
                Some(bytes as usize)
            };
            let scratchpad_array = if scratchpad_count == 0 {
                None
            } else {
                let words = scratchpad_count as usize;
                let array_bytes = words * core::mem::size_of::<u64>();
                let Some(array) = DmaBuffer::allocate_bytes(array_bytes) else {
                    crate::usb_log!(
                        "[xhci  ] no room to allocate the scratchpad array ({} byte(s)) -- skipping this controller",
                        array_bytes
                    );
                    return None;
                };
                Some(array)
            };

            crate::usb_log!(
                "[xhci  ] hcsparams1={:#010x} max_slots={} max_ports={} ctx_size={} page_size={:#x}",
                hcsparams1,
                max_slots,
                max_ports,
                context_size,
                page_size
            );
            if let Some(bytes) = scratchpad_page_bytes {
                crate::usb_log!(
                    "[xhci  ] controller declares {} scratchpad buffer(s) of {} bytes",
                    scratchpad_count,
                    bytes
                );
            }

            // The controller is tens of kilobytes -- a context and three rings
            // per slot -- and the boot runs on a 64 KiB stack.  Returning it by
            // value costs that stack the value *twice* (the constructor's
            // literal and the caller's return slot), which a field as large as
            // a per-slot table pushes over the edge; a box costs one copy, in
            // the constructor, and the rest of it is heap.
            let mut ctrl = alloc::boxed::Box::new(Self {
                op_base,
                runtime_base,
                doorbell_base,
                max_slots,
                max_ports,
                context_size,
                page_size,
                // The command ring is a producer ring like any endpoint's:
                // its Link TRB is written when it is allocated, so the
                // controller has somewhere to stop before the first wrap.
                cmd_ring: TransferRing::allocate()?,
                event_ring: DmaBuffer::allocate(1)?, // 4 KiB for event ring
                erst_buf: DmaBuffer::allocate(1)?,   // 4 KiB for ERST (we only need 16 bytes)
                evt_dequeue: 0,
                evt_ccs: true,
                dcbaa: DmaBuffer::allocate(1)?, // 4 KiB for DCBAAP
                scratchpad_array,
                scratchpad_buffers: {
                    let mut buffers = alloc::vec::Vec::with_capacity(scratchpad_count as usize);
                    for _ in 0..scratchpad_count {
                        // A count above zero implies the page size above was
                        // read (a register that would not answer that
                        // question returned early), so the `?` cannot fail
                        // for the reason those checks exist.
                        let bytes = scratchpad_page_bytes?;
                        let Some(buffer) = DmaBuffer::allocate_bytes(bytes) else {
                            crate::usb_log!(
                                "[xhci  ] no room to allocate scratchpad buffer {} of {} ({} byte(s) each) -- skipping this controller",
                                buffers.len() + 1,
                                scratchpad_count,
                                bytes
                            );
                            return None;
                        };
                        buffers.push(buffer);
                    }
                    buffers
                },
                device_contexts: [const { None }; MAX_SLOTS],
                ep0_transfer_rings: [const { None }; MAX_SLOTS],
                int_transfer_rings: [const { None }; MAX_SLOTS],
                keyboard_slot: 0,
                keyboard_ep: None,
                keyboard_report_buf: None,
                mouse_slot: 0,
                mouse_ep: None,
                mouse_report_buf: None,
                bulk_out_rings: [const { None }; MAX_SLOTS],
                bulk_in_rings: [const { None }; MAX_SLOTS],
                hubs: alloc::vec::Vec::new(),
                port_change_pending: false,
                slot_routes: [(0, 0); MAX_SLOTS],
            });

            ctrl.reset().ok()?;
            ctrl.init_rings().ok()?;
            ctrl.start().ok()?;

            crate::usb_log!("[xhci  ] controller initialised and running");
            Some(ctrl)
        }
    }

    /// Reset the host controller.
    unsafe fn reset(&mut self) -> Result<()> {
        // SAFETY: the controller is constructed and its register base mapped;
        // reset touches only its own registers.
        unsafe {
            // Wait for CNR (Controller Not Ready) to clear.
            for _ in 0..100_000 {
                let usbsts = reg_read32(self.op_base, XHCI_OP_USBSTS);
                if usbsts & USBSTS_CNR == 0 {
                    break;
                }
            }
            if reg_read32(self.op_base, XHCI_OP_USBSTS) & USBSTS_CNR != 0 {
                return Err(abi::Error::TimedOut);
            }

            // Assert HCRST.
            let mut usbcmd = reg_read32(self.op_base, XHCI_OP_USBCMD);
            usbcmd |= USBCMD_HCRST;
            reg_write32(self.op_base, XHCI_OP_USBCMD, usbcmd);

            // Wait for HCRST to clear and HCH (Halted) to set.
            for _ in 0..100_000 {
                let usbcmd2 = reg_read32(self.op_base, XHCI_OP_USBCMD);
                let usbsts2 = reg_read32(self.op_base, XHCI_OP_USBSTS);
                if usbcmd2 & USBCMD_HCRST == 0 && usbsts2 & USBSTS_HCH != 0 {
                    return Ok(());
                }
            }
            Err(abi::Error::TimedOut)
        }
    }

    /// Allocate and program command ring, event ring, DCBAAP.
    unsafe fn init_rings(&mut self) -> Result<()> {
        // SAFETY: as `reset` -- the rings are allocated here and registered
        // with the controller's own registers.
        unsafe {
            // --- Command ring ---
            // The ring was allocated with its Link TRB already in place; all
            // that is left is to point the controller at it.  RCS = 1 starts
            // the controller's cycle state on the lap the ring opened.
            let cmd_ring_phys = self.cmd_ring.phys_addr();

            // Program CRCR (Command Ring Control Register).
            // Bits 63:4 = physical address of cmd ring (64-byte aligned, always
            // true for page-aligned) Bit 0 = RCS (Ring Cycle State), start with
            // 1.
            let crcr = cmd_ring_phys | CRCR_RCS;
            reg_write64_lo_hi(self.op_base, XHCI_OP_CRCR_LOW, XHCI_OP_CRCR_HIGH, crcr);

            // --- Event ring ---
            // The event ring is the controller's to produce and ours to
            // consume, so it has no Link TRB: the ERST segment size below is
            // where *both* wraps happen, and the controller flips its
            // producer cycle state there.  The whole segment is usable; a
            // Link TRB in the last entry would be a slot the controller
            // would write an event into.
            let evt_ring_phys = self.event_ring.phys_addr() as u64;

            // Build ERST entry.
            let erst_entry = ErstEntry::new(evt_ring_phys, RING_SEGMENT_TRBS as u16);
            let erst_ptr = self.erst_buf.as_ptr() as *mut ErstEntry;
            write_volatile(erst_ptr, erst_entry);

            // Program Interrupter 0 ERST.
            let ir_base = XHCI_RT_IR_BASE;
            let erst_phys = self.erst_buf.phys_addr() as u64;
            reg_write32(self.runtime_base, ir_base + XHCI_RT_ERSTSZ, 1); // one segment
            reg_write64_lo_hi(
                self.runtime_base,
                ir_base + XHCI_RT_ERSTBA_LOW,
                ir_base + XHCI_RT_ERSTBA_HIGH,
                erst_phys,
            );
            // Set ERDP to start of event ring with EHB clear.
            reg_write64_lo_hi(
                self.runtime_base,
                ir_base + XHCI_RT_ERDP_LOW,
                ir_base + XHCI_RT_ERDP_HIGH,
                evt_ring_phys | (1u64 << 3), // DCS=1
            );

            // --- DCBAAP ---
            let dcbaa_phys = self.dcbaa.phys_addr() as u64;
            // Zero all entries.
            let dcbaa_slice = self.dcbaa.as_mut_slice();
            dcbaa_slice.fill(0);

            // DCBAA[0] is not a device slot when the controller declared
            // scratchpad buffers: it is the physical address of the buffer
            // array, and the array's entries are the buffers'.  Written
            // before the DCBAAP register is programmed below, so the
            // controller never reads an array the driver filled late.  The
            // layout itself is `fill_scratchpad_dcbaa`, which the host tests
            // exercise on a machine whose controller declares none.
            if let Some(array) = &mut self.scratchpad_array {
                let array_phys = array.phys_addr() as u64;
                let buffers: alloc::vec::Vec<u64> = self
                    .scratchpad_buffers
                    .iter()
                    .map(|buffer| buffer.phys_addr() as u64)
                    .collect();
                let array_bytes = array.as_mut_slice();
                let words = buffers.len();
                // Both buffers were sized from the same count a few lines up,
                // so a `false` here is a driver bug rather than a machine's
                // answer -- and proceeding would hand the controller an array
                // that names fewer buffers than it asked for.  Failing with
                // the count named is what a bring-up log can attribute.
                if !fill_scratchpad_dcbaa(dcbaa_slice, array_bytes, array_phys, &buffers) {
                    crate::usb_log!(
                        "[xhci  ] the scratchpad array ({} bytes) has no room for {} buffer(s)",
                        array_bytes.len(),
                        words
                    );
                    return Err(abi::Error::InvalidArgument);
                }
                crate::usb_log!(
                    "[xhci  ] scratchpad array at {:#x} names {} buffer(s)",
                    array_phys,
                    words
                );
            }

            reg_write64_lo_hi(
                self.op_base,
                XHCI_OP_DCBAAP_LOW,
                XHCI_OP_DCBAAP_HIGH,
                dcbaa_phys,
            );

            // --- CONFIG register ---
            let max_slots_val = self.max_slots.min(MAX_SLOTS as u8) as u32;
            reg_write32(self.op_base, XHCI_OP_CONFIG, max_slots_val);

            // Let the interrupter raise a message when it posts an event, and
            // clear whatever pending bit bring-up left behind so the *next*
            // event is a 0→1 transition the controller will speak about.  The
            // message itself needs the function's MSI-X table programmed and
            // unmasked, which the platform does once the local APIC is up;
            // until then the pending bit stays set and the timer tick drains
            // the ring, which is what this driver did before.
            let iman = reg_read32(self.runtime_base, ir_base + XHCI_RT_IMAN);
            reg_write32(
                self.runtime_base,
                ir_base + XHCI_RT_IMAN,
                iman | IMAN_IE | IMAN_IP,
            );
            let usbcmd = reg_read32(self.op_base, XHCI_OP_USBCMD);
            reg_write32(self.op_base, XHCI_OP_USBCMD, usbcmd | USBCMD_INTE);

            Ok(())
        }
    }

    /// Start the host controller (set Run/Stop = 1).
    unsafe fn start(&mut self) -> Result<()> {
        // SAFETY: as `reset` -- starting the controller writes its own
        // operational registers.
        unsafe {
            let mut usbcmd = reg_read32(self.op_base, XHCI_OP_USBCMD);
            usbcmd |= USBCMD_RS;
            reg_write32(self.op_base, XHCI_OP_USBCMD, usbcmd);

            // Wait for HCH (Halted) to clear.
            for _ in 0..100_000 {
                let usbsts = reg_read32(self.op_base, XHCI_OP_USBSTS);
                if usbsts & USBSTS_HCH == 0 {
                    return Ok(());
                }
            }
            Err(abi::Error::TimedOut)
        }
    }
}
