//! kernel/src/hda.rs
//!
//! The Intel HDA controller: the register-level half, on a machine that has
//! one.
//!
//! ## What this file is, and what it is not
//!
//! The register map, the verb layout, the format word and the BDL geometry are
//! `drivers/audio/hda`'s, because they are facts about a specification and a
//! host can check them.  What is here is what needs a device: mapping BAR0,
//! running the CORB and RIRB engines, walking a codec's tree, programming a
//! stream and feeding it PCM.
//!
//! ## The controller polls, and claims no interrupt
//!
//! This is a decision and it is worth stating where the code is.  The driver
//! asks the controller to signal -- `RIRBCTL_RINTCTL` is set -- but nothing in
//! this tree routes that line to a handler, and the waits that a wakeup would
//! shorten are already bounded: `send_verb` polls the response write pointer,
//! and `write_pcm` polls the stream's link position.  The previous tree
//! measured why the claim cannot take the usual shape: QEMU's `intel-hda`
//! offers classic MSI and **no MSI-X table**, and a claim is one identity per
//! named table entry, so a function with no table has nothing to name.  A
//! driver that "claimed" here would be one holding an identity it never
//! attached to a handler.
//!
//! So the question is not "HDA has not claimed yet" but "HDA cannot claim on
//! the controllers this tree boots", which is a property of hardware.  The
//! moment a controller with an MSI-X table appears, the standard claim works
//! unchanged and both waits can become parks; until then, polling is the path
//! that runs, and it is the path the gate proves.
//!
//! ## Why the register access is `unsafe` at every call
//!
//! A register read through a raw pointer is sound only while the mapping is
//! live and belongs to this controller.  The mapping comes from
//! [`crate::devices::find_hda`], which maps BAR0 of a function the bus
//! reported, and every access goes through `&self` of the one controller that
//! holds it.

use alloc::sync::Arc;
use core::alloc::Layout;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;

use hda::AW_WCAP_TYPE_MASK;
use hda::AW_WCAP_TYPE_SHIFT;
use hda::AW_WID_AUDIO_OUTPUT;
use hda::BDL_ENTRIES;
use hda::BDL_ENTRY_BYTES;
use hda::BDL_TOTAL_LEN;
use hda::BdlRingState;
use hda::CORB_ENTRIES;
use hda::CORBCTL_CORBRUN;
use hda::CORBSIZE_256;
use hda::CORBSIZE_SIZE_MASK;
use hda::CORBSIZE_SIZE_SHIFT;
use hda::FUNCTION_GROUP_AUDIO;
use hda::GCTL_CRST;
use hda::HDA_CORBCTL;
use hda::HDA_CORBLBASE;
use hda::HDA_CORBRP;
use hda::HDA_CORBSIZE;
use hda::HDA_CORBUBASE;
use hda::HDA_CORBWP;
use hda::HDA_GCTL;
use hda::HDA_RINTCNT;
use hda::HDA_RIRBCTL;
use hda::HDA_RIRBLBASE;
use hda::HDA_RIRBSIZE;
use hda::HDA_RIRBSTS;
use hda::HDA_RIRBUBASE;
use hda::HDA_RIRBWP;
use hda::HDA_SDBDPL;
use hda::HDA_SDBDPU;
use hda::HDA_SDCBL;
use hda::HDA_SDCTL;
use hda::HDA_SDFMT;
use hda::HDA_SDLPIB;
use hda::HDA_SDLVI;
use hda::HDA_SDSTS;
use hda::HDA_STATESTS;
use hda::MAX_CODECS;
use hda::RIRB_ENTRIES;
use hda::RIRBCTL_DMAEN;
use hda::RIRBCTL_RINTCTL;
use hda::RIRBSIZE_256;
use hda::RIRBSIZE_SIZE_MASK;
use hda::RIRBSIZE_SIZE_SHIFT;
use hda::RIRBSTS_OIS;
use hda::RIRBSTS_RINTFL;
use hda::SDCTL_RUN;
use hda::SDCTL_SRST;
use hda::SDCTL_STRM_TAG_SHIFT;
use hda::SDSTS_BCIS;
use hda::SDSTS_FIFO_READY;
use hda::VERB_SET_CONVERTER_STREAM_CHANNEL;
use hda::VERB_SET_POWER_STATE;
use hda::VERB_SET_STREAM_FORMAT;
use hda::get_param;
use hda::hda_format;
use hda::hda_verb;
use hda::hda_verb16;
use hda::param_id;
use hda::playback_stream_base;
use hda::populate_bdl;

/// The alignment every DMA structure is given.
///
/// The CORB must be 128-byte aligned and the RIRB 128-byte aligned, the BDL and
/// the data ring are read a page at a time.  One page satisfies all of them,
/// and a single alignment is one property for the allocator to honour instead
/// of four for the caller to pass.
const DMA_ALIGN: usize = 4096;

/// How long the controller's reset is waited for.
const RESET_SPINS: u32 = 100_000;

/// How long the link is given to report its codecs.
///
/// A codec asserts its presence shortly after the controller leaves reset, and
/// QEMU's does it on a timer rather than instantly, so a single read is a race
/// against the device rather than a detection.
const CODEC_WAIT_SPINS: u32 = 10_000_000;

/// How long a stream descriptor is given to latch its reset.
const STREAM_RESET_SPINS: u32 = 100_000;

/// How many times a verb's response is polled for.
const VERB_POLL_SPINS: u32 = 500_000;

/// How long the ring is allowed to stay full before the write gives up.
///
/// A codec that stops draining would otherwise wedge the caller for ever.  The
/// count is the tree's other bounded polls' order of magnitude.
const POSITION_SPINS: u32 = 50_000_000;

/// A run of page-aligned frames, freed when it is dropped.
///
/// The controller reads its engines' buffers and the stream's BDL from
/// physical memory at addresses the specification aligns, and a structure
/// handed over misaligned is one the controller reads from wherever the low
/// bits landed.  Every allocation here is page-aligned, which is inside every
/// bound.
///
/// This is the type `nvme.rs` and `ahci.rs` each define, for the same reason;
/// the three files do not share it because a shared DMA allocator is a design
/// decision no second driver has forced, and inventing one now is how a
/// framework becomes a constraint.
struct AlignedFrames {
    pointer: *mut u8,
    layout: Layout,
}

impl AlignedFrames {
    /// Allocate `bytes` zeroed at page alignment.
    fn new(bytes: usize) -> Option<Self> {
        let layout = Layout::from_size_align(bytes, DMA_ALIGN).ok()?;
        // SAFETY: `layout` has a non-zero size, which is the one requirement
        // `alloc_zeroed`'s contract places on the caller, and the allocation
        // handed back is freed by the `Drop` below with the same layout.
        let pointer = unsafe { alloc::alloc::alloc_zeroed(layout) };
        if pointer.is_null() {
            return None;
        }
        Some(Self { pointer, layout })
    }

    /// The address the controller reads from.
    ///
    /// The boot runs identity-mapped, so the pointer is the physical address;
    /// [`crate::devices::physical_address`] is where that becomes a claim
    /// rather than an assumption, which is why it is called and not skipped.
    fn address(&self) -> u64 {
        crate::devices::physical_address(self.pointer as u64) as u64
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: the region is `layout.size()` bytes this type owns, and the
        // borrow is tied to `&self` so nothing frees it underneath.
        unsafe { core::slice::from_raw_parts(self.pointer, self.layout.size()) }
    }

    fn as_slice_mut(&mut self) -> &mut [u8] {
        // SAFETY: as `as_slice`, and `&mut self` makes the borrow exclusive.
        unsafe { core::slice::from_raw_parts_mut(self.pointer, self.layout.size()) }
    }
}

impl Drop for AlignedFrames {
    fn drop(&mut self) {
        // SAFETY: `pointer` came from `alloc_zeroed` with exactly this layout,
        // and `Drop` runs once.
        unsafe { alloc::alloc::dealloc(self.pointer, self.layout) }
    }
}

// SAFETY: the type owns its allocation exclusively -- the pointer came from
// `alloc_zeroed`, every access goes through `&self` or `&mut self` of the
// owner, and `Drop` frees it exactly once with the layout it was given.
unsafe impl Send for AlignedFrames {}

/// BAR0, read and written at the width each register has.
struct Registers {
    base: usize,
    length: usize,
}

impl Registers {
    fn read32(&self, offset: usize) -> u32 {
        assert!(offset + 4 <= self.length, "read past BAR0");
        // SAFETY: `offset` is inside the window the bus reported, and a
        // volatile read is what MMIO needs: the compiler must not fold two
        // reads of a register the controller may have changed.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }

    fn write32(&self, offset: usize, value: u32) {
        assert!(offset + 4 <= self.length, "write past BAR0");
        // SAFETY: as `read32`.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, value) }
    }

    fn read16(&self, offset: usize) -> u16 {
        assert!(offset + 2 <= self.length, "read past BAR0");
        // SAFETY: as `read32`, for a sixteen-bit register.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u16) }
    }

    fn write16(&self, offset: usize, value: u16) {
        assert!(offset + 2 <= self.length, "write past BAR0");
        // SAFETY: as `read32`, for a sixteen-bit register.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u16, value) }
    }

    fn read8(&self, offset: usize) -> u8 {
        assert!(offset < self.length, "read past BAR0");
        // SAFETY: as `read32`, for a byte-wide register.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u8) }
    }

    fn write8(&self, offset: usize, value: u8) {
        assert!(offset < self.length, "write past BAR0");
        // SAFETY: as `read32`, for a byte-wide register.
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u8, value) }
    }
}

/// The controller, with its two engines and the playback stream's buffers.
pub struct Hda {
    registers: Registers,
    /// The command ring: verbs go out from here.
    corb: AlignedFrames,
    /// The response ring: answers come back here.
    rirb: AlignedFrames,
    /// The CORB's write position, cached so a verb is one register write.
    corb_write: u16,
    /// The RIRB position this driver has consumed.
    rirb_read: u16,
    /// The BDL the playback stream reads.
    bdl: AlignedFrames,
    /// The PCM ring the DMA plays from.
    data: AlignedFrames,
    /// Where the producer has written and the DMA has played.
    ring: BdlRingState,
    /// The output converter a playback stream is routed into, or 0.
    converter: u8,
    /// The stream tag this stream runs under.
    stream_tag: u8,
    /// The sample rate the stream is programmed for, 0 when stopped.
    active_rate: u32,
    /// The codec's vendor and device, as it reports them.
    codec_vendor: u32,
}

impl Hda {
    /// Bring a controller up over its mapped BAR0 and find its output
    /// converter.
    ///
    /// `None` when the controller does not answer its own reset or when no
    /// codec on the link has an output converter, which are different states
    /// and both reported before this returns.
    fn bring_up(base: usize, length: usize) -> Option<Self> {
        let registers = Registers { base, length };
        let mut hda = Self {
            registers,
            corb: AlignedFrames::new(4096)?,
            rirb: AlignedFrames::new(4096)?,
            corb_write: 0,
            rirb_read: 0xFFFF,
            bdl: AlignedFrames::new(BDL_ENTRIES * BDL_ENTRY_BYTES)?,
            data: AlignedFrames::new(BDL_TOTAL_LEN as usize)?,
            ring: BdlRingState::new(),
            converter: 0,
            stream_tag: 1,
            active_rate: 0,
            codec_vendor: 0,
        };

        // The codec tree is only reachable once both engines run, and both
        // engines are only programmable once the controller has left reset.
        hda.reset()?;
        hda.start_corb()?;
        hda.start_rirb()?;

        if !hda.detect_codecs() {
            arch::serial::write_str("protofire: hda has no codec on its link\n");
            return None;
        }

        match hda.read_codec_param(0, 0, param_id::VENDOR_ID) {
            Some(vendor) => {
                hda.codec_vendor = vendor;
                arch::serial::write_str("protofire: hda codec 0 vendor ");
                arch::serial::write_hex(u64::from(vendor >> 16));
                arch::serial::write_str(" device ");
                arch::serial::write_hex(u64::from(vendor & 0xFFFF));
                arch::serial::write_str("\n");
            }
            None => arch::serial::write_str("protofire: hda codec 0 did not answer\n"),
        }

        let converter = hda.find_output_converter(0)?;
        hda.converter = converter;
        hda.fill_bdl();
        arch::serial::write_str("protofire: hda playback: output converter nid=");
        arch::serial::write_u32(u32::from(converter));
        arch::serial::write_str(" stream_tag=");
        arch::serial::write_u32(u32::from(hda.stream_tag));
        arch::serial::write_str("\n");
        Some(hda)
    }

    /// Reset the controller and wait for it to say it left reset.
    ///
    /// `STATESTS` is cleared first.  The codec re-asserts its presence on the
    /// edge out of reset, so a clear *after* would swallow the edge that says
    /// the codec is there -- and the enumeration that follows would find a link
    /// with nothing on it.
    fn reset(&mut self) -> Option<()> {
        let statests = self.registers.read16(HDA_STATESTS);
        if statests != 0 {
            // Write-one-to-clear.
            self.registers.write16(HDA_STATESTS, statests);
        }

        // Assert reset: clear CRST and wait for the controller to agree.  The
        // two waits are the specification's order, and a driver that skipped
        // the first would release a reset it never asserted.
        self.registers.write32(HDA_GCTL, 0);
        let mut cleared = false;
        for _ in 0..RESET_SPINS {
            if self.registers.read32(HDA_GCTL) & GCTL_CRST == 0 {
                cleared = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !cleared {
            arch::serial::write_str("protofire: hda did not enter reset\n");
            return None;
        }

        // Release it, and wait for the read-back the specification asks for.
        self.registers.write32(HDA_GCTL, GCTL_CRST);
        let mut released = false;
        for _ in 0..RESET_SPINS {
            if self.registers.read32(HDA_GCTL) & GCTL_CRST != 0 {
                released = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !released {
            arch::serial::write_str("protofire: hda did not leave reset\n");
            return None;
        }

        // The link needs a moment before a codec's presence is readable.
        for _ in 0..10_000 {
            core::hint::spin_loop();
        }
        Some(())
    }

    /// Program the CORB's base, size and write pointer, and start it.
    fn start_corb(&mut self) -> Option<()> {
        // Reset the engine by writing zero to the read pointer and waiting for
        // the controller to read back zero: the write is a request, and the
        // read-back is the answer.
        self.registers.write16(HDA_CORBRP, 0);
        for _ in 0..RESET_SPINS {
            if self.registers.read16(HDA_CORBRP) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        if self.registers.read16(HDA_CORBRP) != 0 {
            arch::serial::write_str("protofire: hda CORB would not reset\n");
            return None;
        }

        // Ask for 256 entries when the size is programmable.
        let size = self.registers.read8(HDA_CORBSIZE);
        if size & (1 << hda::CORBSIZE_CAP_SHIFT) != 0 {
            let field = (CORBSIZE_256 << CORBSIZE_SIZE_SHIFT) & CORBSIZE_SIZE_MASK;
            self.registers
                .write8(HDA_CORBSIZE, (size & !CORBSIZE_SIZE_MASK) | field);
        }

        let base = self.corb.address();
        self.registers.write32(HDA_CORBLBASE, base as u32);
        self.registers.write32(HDA_CORBUBASE, (base >> 32) as u32);

        // The pointer resets with the base programmed, for the same reason.
        self.registers.write16(HDA_CORBRP, 0);
        for _ in 0..RESET_SPINS {
            if self.registers.read16(HDA_CORBRP) == 0 {
                break;
            }
            core::hint::spin_loop();
        }

        self.registers.write8(HDA_CORBCTL, CORBCTL_CORBRUN);
        if self.registers.read8(HDA_CORBCTL) & CORBCTL_CORBRUN == 0 {
            arch::serial::write_str("protofire: hda CORB would not run\n");
            return None;
        }
        self.registers.write16(HDA_CORBWP, 0);
        self.corb_write = 0;
        Some(())
    }

    /// Program the RIRB's base, size and interrupt count, and start it.
    fn start_rirb(&mut self) -> Option<()> {
        let size = self.registers.read8(HDA_RIRBSIZE);
        if size & 1 != 0 {
            let field = (RIRBSIZE_256 << RIRBSIZE_SIZE_SHIFT) & RIRBSIZE_SIZE_MASK;
            self.registers
                .write8(HDA_RIRBSIZE, (size & !RIRBSIZE_SIZE_MASK) | field);
        }

        let base = self.rirb.address();
        self.registers.write32(HDA_RIRBLBASE, base as u32);
        self.registers.write32(HDA_RIRBUBASE, (base >> 32) as u32);

        // One response is enough to raise the flag, for a driver that ever
        // waits on it.  This one polls the write pointer and clears the flag
        // as it goes.
        self.registers.write16(HDA_RINTCNT, 1);

        self.registers
            .write8(HDA_RIRBCTL, RIRBCTL_DMAEN | RIRBCTL_RINTCTL);
        if self.registers.read8(HDA_RIRBCTL) & RIRBCTL_DMAEN == 0 {
            arch::serial::write_str("protofire: hda RIRB would not run\n");
            return None;
        }
        self.rirb_read = self.registers.read16(HDA_RIRBWP);
        Some(())
    }

    /// Wait for the link to report a codec, and name each one.
    fn detect_codecs(&self) -> bool {
        for _ in 0..CODEC_WAIT_SPINS {
            let statests = self.registers.read16(HDA_STATESTS);
            if statests != 0 {
                for codec in 0..MAX_CODECS {
                    if statests & (1u16 << codec) != 0 {
                        arch::serial::write_str("protofire: hda codec ");
                        arch::serial::write_u32(codec as u32);
                        arch::serial::write_str(" present\n");
                    }
                }
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Send one verb and take its answer.
    ///
    /// The verb goes into the entry above the current write pointer, and the
    /// pointer is advanced to it; the controller reads from `CORBRP + 1`, so
    /// the first verb of a run lands at entry 1 and never at entry 0.
    ///
    /// `None` on a controller that never answers, which is the honest outcome
    /// of a bounded poll and not a codec refusing.
    fn send_verb(&mut self, verb: u32) -> Option<u32> {
        let index = (usize::from(self.corb_write) + 1) % CORB_ENTRIES;
        // SAFETY: the CORB is this controller's, `index` is inside its
        // `CORB_ENTRIES` entries, and the write is the one thing the ring is
        // for.  The bounce is a page the controller reads by physical
        // address, so the store has to be volatile: the compiler must not
        // keep the verb in a register the device cannot see.
        unsafe {
            let entry = self.corb.as_slice_mut().as_mut_ptr().add(index * 4) as *mut u32;
            core::ptr::write_volatile(entry, verb);
        }
        let write = index as u16;
        self.registers.write16(HDA_CORBWP, write);
        self.corb_write = write;

        let consumed = self.rirb_read;
        for _ in 0..VERB_POLL_SPINS {
            let write = self.registers.read16(HDA_RIRBWP);
            // `0xFFFF` is an engine that has not started, and a pointer equal
            // to the one already consumed is no new answer.
            if write == 0xFFFF || write == consumed {
                core::hint::spin_loop();
                continue;
            }
            let index = usize::from(write) % RIRB_ENTRIES;
            // SAFETY: an RIRB entry is eight bytes, `index` is inside the
            // ring, and the controller wrote this entry before advancing the
            // pointer this read observed.  Both words are volatile for the
            // reason the verb's store is.
            let (low, _flags) = unsafe {
                let entry = self.rirb.as_slice().as_ptr().add(index * 8) as *const u32;
                (
                    core::ptr::read_volatile(entry),
                    core::ptr::read_volatile(entry.add(1)),
                )
            };
            self.rirb_read = write;
            // Clear the flags this response set.  Write-one-to-clear, so
            // writing them back is what clears them.
            self.registers
                .write8(HDA_RIRBSTS, RIRBSTS_RINTFL | RIRBSTS_OIS);
            return Some(low);
        }
        None
    }

    /// Read one parameter from a codec's node.
    fn read_codec_param(&mut self, codec: u8, node: u8, param: u8) -> Option<u32> {
        let verb = get_param(codec, node, param);
        self.send_verb(verb)
    }

    /// The first child of a node and how many siblings follow it.
    fn subordinate_count(&mut self, codec: u8, node: u8) -> Option<(u8, u8)> {
        let answer = self.read_codec_param(codec, node, param_id::SUBORDINATE_NODE_COUNT)?;
        let start = (answer & 0xFF) as u8;
        let count = ((answer >> 16) & 0xFF) as u8;
        Some((start, count))
    }

    /// Walk the codec's tree and find an audio output converter.
    ///
    /// The root names the audio function groups, and a group names its
    /// widgets.  The type is read from each widget's capabilities: a pin is
    /// type 4 and a mixer type 2, and "the first widget the group lists" is a
    /// pin in every codec on this link, which is why the type is checked and
    /// not the position.
    fn find_output_converter(&mut self, codec: u8) -> Option<u8> {
        let (group, _groups) = self.subordinate_count(codec, 0)?;
        let group_type = self.read_codec_param(codec, group, param_id::FUNCTION_GROUP_TYPE)?;
        if group_type & 0xFF != FUNCTION_GROUP_AUDIO {
            arch::serial::write_str("protofire: hda node 0 is not an audio function group\n");
            return None;
        }
        let (start, count) = self.subordinate_count(codec, group)?;
        for offset in 0..count {
            let node = start.wrapping_add(offset);
            let Some(capabilities) = self.read_codec_param(codec, node, param_id::AW_CAPABILITIES)
            else {
                continue;
            };
            if (capabilities & AW_WCAP_TYPE_MASK) >> AW_WCAP_TYPE_SHIFT == AW_WID_AUDIO_OUTPUT {
                return Some(node);
            }
        }
        arch::serial::write_str("protofire: hda found no output converter\n");
        None
    }

    /// Write the BDL's descriptors for the data ring this controller owns.
    fn fill_bdl(&mut self) {
        let data = self.data.address();
        let filled = populate_bdl(self.bdl.as_slice_mut(), data);
        debug_assert!(filled.is_some(), "the BDL is allocated at its own size");
    }

    /// Read how many bytes the stream's DMA has played, modulo the ring.
    fn link_position(&self) -> u32 {
        self.registers.read32(playback_stream_base() + HDA_SDLPIB)
    }

    /// Stop the stream and put its descriptor back in reset.
    ///
    /// `RUN` is cleared before `SRST` is set, and `SRST` is waited for and then
    /// cleared.  Writing the two the other way round is the previous tree's
    /// first defect: the "start" writes the reset bit, the descriptor is
    /// programmable afterwards, and nothing reports that the stream never ran.
    fn stop_stream(&mut self) {
        let base = playback_stream_base();
        let control = self.registers.read32(base + HDA_SDCTL);
        if control & SDCTL_RUN != 0 {
            self.registers
                .write32(base + HDA_SDCTL, control & !SDCTL_RUN);
        }
        // Read before writing, so the format and tag fields survive.
        let control = self.registers.read32(base + HDA_SDCTL);
        self.registers
            .write32(base + HDA_SDCTL, control | SDCTL_SRST);
        for _ in 0..STREAM_RESET_SPINS {
            if self.registers.read32(base + HDA_SDCTL) & SDCTL_SRST != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let control = self.registers.read32(base + HDA_SDCTL);
        self.registers
            .write32(base + HDA_SDCTL, control & !SDCTL_SRST);
    }

    /// Program the stream descriptor for playback at `format` and start it.
    fn start_stream(&mut self, format: u16) -> Option<()> {
        let base = playback_stream_base();
        self.stop_stream();
        // Stale status is write-one-to-clear, and a leftover FIFO-ready bit
        // would say the engine is ready when it has just been reset.
        self.registers
            .write8(base + HDA_SDSTS, SDSTS_BCIS | SDSTS_FIFO_READY);

        self.registers.write16(base + HDA_SDFMT, format);
        self.registers.write32(base + HDA_SDCBL, BDL_TOTAL_LEN);
        // The last valid index is `entries - 1`, not 0: the controller
        // derives the descriptor count as `lvi + 1`, and real silicon will not
        // run the DMA with a zero here.
        self.registers
            .write16(base + HDA_SDLVI, (BDL_ENTRIES - 1) as u16);
        let bdl = self.bdl.address();
        self.registers.write32(base + HDA_SDBDPL, bdl as u32);
        self.registers
            .write32(base + HDA_SDBDPU, (bdl >> 32) as u32);

        // The tag is the descriptor's own field, bits 23:20 of SDCTL, and the
        // direction is the descriptor's too: this one is one of the four
        // playback descriptors, which is why no direction bit is written.
        let control = (u32::from(self.stream_tag & 0x0F) << SDCTL_STRM_TAG_SHIFT) | SDCTL_RUN;
        self.registers.write32(base + HDA_SDCTL, control);
        Some(())
    }

    /// Route the stream into the converter and power it up.
    ///
    /// The format word is what tells the converter the stream's *shape*, and
    /// the channel verb tells it only which tag to listen for.  Sending the tag
    /// as if it were the format is the previous tree's fourth defect: the codec
    /// decoded a truncated word as one channel and every tone came out an
    /// octave low.
    fn route_converter(&mut self, codec: u8, format: u16) -> Option<()> {
        let converter = self.converter;
        if converter == 0 {
            return None;
        }
        // D0 first: a widget in a lower state accepts every verb and plays
        // nothing.
        self.send_verb(hda_verb(codec, converter, VERB_SET_POWER_STATE, 0))?;
        self.send_verb(hda_verb16(codec, converter, VERB_SET_STREAM_FORMAT, format))?;
        self.send_verb(hda_verb(
            codec,
            converter,
            VERB_SET_CONVERTER_STREAM_CHANNEL,
            hda::codec::stream_channel_payload(self.stream_tag),
        ))?;
        Some(())
    }

    /// Play interleaved 16-bit stereo PCM at `rate`, blocking while the ring is
    /// full.
    ///
    /// The stream is reprogrammed only when the rate changes, because a
    /// reprogram stops the DMA and discards the ring: a player that sent the
    /// rate with every write would be restarting the stream per write.
    ///
    /// `None` when the ring does not drain within `POSITION_SPINS`, which is
    /// a codec that stopped, and the caller reports it rather than waiting for
    /// ever.
    pub fn play_pcm(&mut self, rate: u32, samples: &[u8]) -> Option<()> {
        if self.converter == 0 || rate == 0 {
            return None;
        }

        if self.active_rate != rate {
            self.stop_stream();
            let format = hda_format(rate, 2, 16);
            self.start_stream(format)?;
            self.route_converter(0, format)?;
            self.ring = BdlRingState::new();
            self.active_rate = rate;
        }

        let mut written = 0usize;
        let mut spins = 0u32;
        while written < samples.len() {
            self.ring.sync_read_from_link(self.link_position());
            if self.ring.free_space() == 0 {
                spins += 1;
                if spins >= POSITION_SPINS {
                    arch::serial::write_str("protofire: hda stream stopped draining\n");
                    return None;
                }
                core::hint::spin_loop();
                continue;
            }
            let copied = self
                .ring
                .copy_into(self.data.as_slice_mut(), &samples[written..]);
            written += copied;
            spins = 0;
        }
        Some(())
    }

    /// The codec's vendor id, as the link reported it.
    pub fn codec_vendor(&self) -> u32 {
        self.codec_vendor
    }

    /// The converter a playback stream is routed into.
    pub fn converter(&self) -> u8 {
        self.converter
    }
}

/// The controller this boot brought up.
static DEVICE: spin::Mutex<Option<Arc<spin::Mutex<Hda>>>> = spin::Mutex::new(None);

/// Whether a probe has run.
static PROBED: AtomicBool = AtomicBool::new(false);

/// How many samples the boot's exercise played, for its log line.
static PLAYED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Find and bring up the controller, if this machine has one.
///
/// `true` when a controller was found, brought up, and its codec's output
/// converter located.  `false` on a machine with none, and on one whose
/// controller did not answer, which the log distinguishes.
pub fn bring_up() -> bool {
    if PROBED.swap(true, Ordering::Acquire) {
        return DEVICE.lock().is_some();
    }
    let Some(found) = crate::devices::find_hda() else {
        return false;
    };
    let Some(hda) = Hda::bring_up(found.bar0, found.bar0_length) else {
        return false;
    };
    arch::serial::write_str("protofire: hda controller ready, ");
    arch::serial::write_u32(found.bar0_length as u32);
    arch::serial::write_str(" byte(s) of registers\n");
    *DEVICE.lock() = Some(Arc::new(spin::Mutex::new(hda)));
    true
}

/// The controller this boot brought up.
pub fn device() -> Option<Arc<spin::Mutex<Hda>>> {
    DEVICE.lock().clone()
}

/// Play a tone and report it, so the boot has a line for the whole path.
///
/// This is the exercise, not the interface: a program cannot reach a device in
/// this tree yet, because `/dev` is a read-only facts view and the service
/// table's byte path is the block device's.  What a program would call is a
/// later change; what this proves is that the driver, the codec and the DMA
/// engine work, which is what a program would be riding on.
///
/// The wave is a square at `amplitude`, `frequency_hz` periods a second, which
/// is the simplest thing whose *frequency* a reader of the host's WAV file can
/// measure.  A tone that played at the wrong rate, or one whose channel count
/// was halved, is audible there and invisible in the controller's registers.
pub fn exercise(frequency_hz: u32, milliseconds: u32) -> bool {
    /// The rate the tone is generated at, which the codec resamples as needed.
    const RATE: u32 = 48_000;
    /// Peak amplitude, well inside the 16-bit range.
    const AMPLITUDE: i16 = 8000;
    /// Frames per write: small enough to be one stack buffer, large enough that
    /// a whole tone is not a thousand calls.
    const FRAMES_PER_WRITE: usize = 128;
    /// The longest tone the boot will play, so a stray argument cannot add
    /// seconds to every run.
    const MAX_MS: u32 = 2_000;

    let Some(device) = device() else {
        return false;
    };
    let milliseconds = core::cmp::min(milliseconds, MAX_MS);

    // Frames per period, counted rather than divided: the divisor would be a
    // runtime value and a division carries the panic machinery into a path
    // that has no business panicking.
    let mut frames_per_period = 0u32;
    let mut accumulated = 0u32;
    while accumulated < RATE {
        accumulated = accumulated.wrapping_add(frequency_hz.max(1));
        frames_per_period = frames_per_period.wrapping_add(1);
    }
    let half_period = core::cmp::max(1, frames_per_period / 2);
    let total_frames = (RATE / 1000).wrapping_mul(milliseconds);

    // Interleaved 16-bit stereo: two equal samples per frame, four bytes.
    let mut buffer = [0u8; FRAMES_PER_WRITE * 4];
    let mut value: i16 = AMPLITUDE;
    let mut until_flip = half_period;
    let mut frame = 0u32;
    let mut played = 0usize;

    let mut hda = device.lock();
    while frame < total_frames {
        let count = core::cmp::min(FRAMES_PER_WRITE as u32, total_frames - frame) as usize;
        for index in 0..count {
            let bytes = value.to_le_bytes();
            buffer[index * 4] = bytes[0];
            buffer[index * 4 + 1] = bytes[1];
            buffer[index * 4 + 2] = bytes[0];
            buffer[index * 4 + 3] = bytes[1];
            until_flip -= 1;
            if until_flip == 0 {
                value = value.wrapping_neg();
                until_flip = half_period;
            }
        }
        if hda.play_pcm(RATE, &buffer[..count * 4]).is_none() {
            return false;
        }
        played += count * 4;
        frame += count as u32;
    }
    PLAYED.fetch_add(played, Ordering::Relaxed);

    arch::serial::write_str("protofire: hda played ");
    arch::serial::write_u32(played as u32);
    arch::serial::write_str(" byte(s) of ");
    arch::serial::write_u32(frequency_hz);
    arch::serial::write_str(" Hz through the codec\n");
    true
}

/// How many bytes the boot's exercise has played.
pub fn played_bytes() -> usize {
    PLAYED.load(Ordering::Relaxed)
}
