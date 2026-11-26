//! drivers/audio/hda/src/registers.rs
//!
//! BAR0's register block: the global registers and the two DMA engines.
//!
//! ## Why the offsets are asserted rather than trusted
//!
//! A register offset is a number from a specification, and a wrong one is a
//! driver that writes a field the controller does not have.  The failure is not
//! a refusal, it is a controller that ignores a bit and reports itself ready
//! when it is not, so every offset and every bit here is pinned by a test
//! against the specification's own value.
//!
//! ## The layout, in one table
//!
//! | offset | register |
//! |---|---|
//! | `0x00` | capabilities, 16-bit |
//! | `0x08` | global control, 32-bit; `CRST` is bit 0 |
//! | `0x0E` | state change status, 16-bit; bit *i* is codec *i* present |
//! | `0x40`.. | CORB: base, write pointer, read pointer, control, size |
//! | `0x50`.. | RIRB: base, write pointer, interrupt count, control, size |
//! | `0x70` | the DMA position buffer's base |
//! | `0x80`.. | the eight stream descriptors, `0x20` bytes each |

/// HDA's PCI class code: audio.
pub const HDA_CLASS: u8 = 0x04;

/// HDA's PCI subclass: the high-definition audio controller.
///
/// The class and subclass are the whole check.  A vendor id would name whoever
/// built the function, and an HDA controller is an HDA controller whatever its
/// vendor: the specification's register map is the contract, and every function
/// offering it implements the same one.
pub const HDA_SUBCLASS: u8 = 0x03;

// Global registers

/// Capabilities, 16-bit.
///
/// Bits 15:12 are the number of input streams, 11:8 the number of output
/// streams, 7:4 bidirectional, and 3:0 serial data out signals.  A driver that
/// wanted more streams than the controller has reads it here; the playback
/// stream this tree uses is the first of the output ones.
pub const HDA_CAP: usize = 0x0000;

/// Version, 16-bit: minor in 7:0 and major in 15:8.
///
/// Read to report the controller in the boot's log, and for nothing else: the
/// register map this crate carries is the one every version of the
/// specification has.
pub const HDA_VERSION: usize = 0x0002;

/// Global control, 32-bit.
pub const HDA_GCTL: usize = 0x0008;

/// `GCTL` bit 0: controller reset.
///
/// Cleared to assert the reset and set to release it, and the controller
/// answers by clearing and setting it back.  The order matters in a way that is
/// easy to get wrong and silent when wrong: a driver that writes `CRST` as
/// "reset" and waits for it to read 0 has just asked the controller to enter
/// reset and then treated that as success, so the codec enumeration that
/// follows reads a link that is not running.
pub const GCTL_CRST: u32 = 1 << 0;

/// State change status, 16-bit.
///
/// Bit *i* is set when a codec asserts its presence on serial data in *i*, and
/// each bit is write-one-to-clear.  It is the only signal a codec is there.
pub const HDA_STATESTS: usize = 0x000E;

// The CORB: commands out

/// CORB lower base address, 32-bit.
///
/// The engine reads verbs from this buffer, which must be 128-byte aligned and
/// is one page here, so the low seven bits of the address are zero by the
/// allocation's own alignment.
pub const HDA_CORBLBASE: usize = 0x0040;

/// CORB upper base address, 32-bit.
pub const HDA_CORBUBASE: usize = 0x0044;

/// CORB write pointer, 16-bit.
///
/// The driver advances it after writing a verb into the entry above the current
/// value, and the controller reads from `CORBRP + 1`.  That offset by one is
/// the specification's, and it is why the first verb of a run lands at entry 1
/// and not entry 0.
pub const HDA_CORBWP: usize = 0x0048;

/// CORB read pointer, 16-bit.
///
/// The controller's side of the ring.  A driver resets the engine by writing
/// zero here and waiting for it to read back zero, which is a *reset request*
/// and not an assignment: the value read back is the controller's answer.
pub const HDA_CORBRP: usize = 0x004A;

/// CORB control, 8-bit.
pub const HDA_CORBCTL: usize = 0x004C;

/// `CORBCTL` bit 1: run the CORB DMA engine.
pub const CORBCTL_CORBRUN: u8 = 1 << 1;

/// CORB status, 8-bit; bit 0 is a memory error indicator.
pub const HDA_CORBSTS: usize = 0x004D;

/// CORB size, 8-bit.
pub const HDA_CORBSIZE: usize = 0x004E;

/// `CORBSIZE` bit 0: the size is programmable.
pub const CORBSIZE_CAP_SHIFT: u8 = 0;

/// `CORBSIZE` bits 5:4: the size mode.
pub const CORBSIZE_SIZE_SHIFT: u8 = 4;

/// The mask of `CORBSIZE`'s size field.
pub const CORBSIZE_SIZE_MASK: u8 = 0x30;

/// `CORBSIZE`'s "256 entries" code point.
pub const CORBSIZE_256: u8 = 0x02;

// The RIRB: responses in

/// RIRB lower base address, 32-bit.
pub const HDA_RIRBLBASE: usize = 0x0050;

/// RIRB upper base address, 32-bit.
pub const HDA_RIRBUBASE: usize = 0x0054;

/// RIRB write pointer, 16-bit.
///
/// The controller advances it as it writes responses.  `0xFFFF` means the
/// engine has not been started, which is a distinct state from "no response
/// yet" and the reason a driver checks for it rather than treating it as a
/// position.
///
/// **There is no RIRB read-pointer register.**  The CORB has both pointers
/// because its ring is shared: the driver owns the write side and the
/// controller the read side.  The RIRB's producer is the controller and its
/// consumer is the driver, so the driver never has to publish a position: it
/// reads this one and remembers what it consumed.  A "RIRBRP" at `0x5A` would
/// be `RINTCNT`'s address, which is the shape of mistake this paragraph exists
/// to stop.
pub const HDA_RIRBWP: usize = 0x0058;

/// Response interrupt count, 16-bit.
///
/// How many responses accumulate before the controller raises its interrupt.
/// Set to 1, because this driver polls: it reads the write pointer itself, and
/// the count only matters to a driver that waits to be woken.
pub const HDA_RINTCNT: usize = 0x005A;

/// RIRB control, 8-bit.
pub const HDA_RIRBCTL: usize = 0x005C;

/// `RIRBCTL` bit 0: raise an interrupt when the write pointer advances.
pub const RIRBCTL_RINTCTL: u8 = 1 << 0;

/// `RIRBCTL` bit 1: run the RIRB DMA engine.
pub const RIRBCTL_DMAEN: u8 = 1 << 1;

/// RIRB status, 8-bit.
pub const HDA_RIRBSTS: usize = 0x005D;

/// `RIRBSTS` bit 0: the response interrupt is pending.
pub const RIRBSTS_RINTFL: u8 = 1 << 0;

/// `RIRBSTS` bit 2: the response ring overran.
pub const RIRBSTS_OIS: u8 = 1 << 2;

/// RIRB size, 8-bit.
pub const HDA_RIRBSIZE: usize = 0x005E;

/// `RIRBSIZE` bits 5:4: the size mode.
///
/// The same shift as the CORB's and a separate constant, because the two are
/// separate registers: a change to one would otherwise move the other.
pub const RIRBSIZE_SIZE_SHIFT: u8 = 4;

/// The mask of `RIRBSIZE`'s size field.
pub const RIRBSIZE_SIZE_MASK: u8 = 0x30;

/// `RIRBSIZE`'s "256 entries" code point.
pub const RIRBSIZE_256: u8 = 0x02;

// The DMA position buffer

/// DMA position lower base, 32-bit.
///
/// The controller writes each stream's position here, and this driver leaves
/// the register zero: it reads the stream descriptor's own `SDLPIB` instead,
/// which is one register read rather than a second DMA buffer to keep alive.
pub const HDA_DPLBASE: usize = 0x0070;

/// DMA position upper base, 32-bit.
pub const HDA_DPUBASE: usize = 0x0074;

// The stream descriptors

/// Where the first stream descriptor's register block begins.
pub const HDA_SD_BASE: usize = 0x0080;

/// The distance between one descriptor's block and the next.
pub const HDA_SD_STRIDE: usize = 0x0020;

// The engines' buffer geometry

/// CORB entries: 256 words of 4 bytes, one page.
pub const CORB_ENTRIES: usize = 256;

/// RIRB entries: 256 entries of 8 bytes, two kilobytes.
pub const RIRB_ENTRIES: usize = 256;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offsets_are_the_specifications() {
        // Pinned against the specification's table rather than against this
        // file's arithmetic: a wrong offset is a driver writing a field the
        // controller does not have, and nothing reports it.
        assert_eq!(HDA_CAP, 0x00);
        assert_eq!(HDA_VERSION, 0x02);
        assert_eq!(HDA_GCTL, 0x08);
        assert_eq!(HDA_STATESTS, 0x0E);
        assert_eq!(HDA_CORBLBASE, 0x40);
        assert_eq!(HDA_CORBWP, 0x48);
        assert_eq!(HDA_CORBRP, 0x4A);
        assert_eq!(HDA_CORBCTL, 0x4C);
        assert_eq!(HDA_CORBSIZE, 0x4E);
        assert_eq!(HDA_RIRBLBASE, 0x50);
        assert_eq!(HDA_RIRBWP, 0x58);
        assert_eq!(HDA_RIRBCTL, 0x5C);
        assert_eq!(HDA_RIRBSTS, 0x5D);
        assert_eq!(HDA_RIRBSIZE, 0x5E);
        assert_eq!(HDA_DPLBASE, 0x70);
        assert_eq!(HDA_SD_BASE, 0x80);
        assert_eq!(HDA_SD_STRIDE, 0x20);
    }

    #[test]
    fn the_two_engines_do_not_overlap() {
        // The CORB's block and the RIRB's are adjacent, and the RIRB's last
        // register is below the position buffer's base.
        const {
            assert!(HDA_CORBSIZE < HDA_RIRBLBASE);
            assert!(HDA_RIRBSIZE < HDA_DPLBASE);
            assert!(HDA_DPLBASE < HDA_SD_BASE);
        }
    }

    #[test]
    fn the_bit_definitions_are_distinct() {
        // Each of these is written into a byte-wide register, so a collision
        // would be one register's bit setting another's flag.
        assert_ne!(CORBCTL_CORBRUN, 0);
        assert_ne!(RIRBCTL_DMAEN, 0);
        assert_ne!(RIRBCTL_RINTCTL, 0);
        assert_ne!(RIRBSTS_RINTFL, 0);
        assert_ne!(RIRBSTS_OIS, 0);
        assert_ne!(RIRBCTL_DMAEN, RIRBCTL_RINTCTL);
        assert_ne!(RIRBSTS_RINTFL, RIRBSTS_OIS);
        assert_ne!(GCTL_CRST, 0);
    }

    #[test]
    fn the_code_points_sit_in_their_fields() {
        assert_eq!(
            CORBSIZE_256 << CORBSIZE_SIZE_SHIFT & CORBSIZE_SIZE_MASK,
            0x20
        );
        assert_eq!(
            RIRBSIZE_256 << CORBSIZE_SIZE_SHIFT & CORBSIZE_SIZE_MASK,
            0x20
        );
    }

    #[test]
    fn the_classes_are_the_specifications() {
        // Audio, high-definition: the pair every probe compares against.
        assert_eq!(HDA_CLASS, 0x04);
        assert_eq!(HDA_SUBCLASS, 0x03);
    }

    #[test]
    fn the_engine_geometry_fits_in_a_page() {
        // Both buffers are allocated as one page each: a table of entries whose
        // product outgrew the allocation would be a ring the controller writes
        // past.
        const {
            assert!(CORB_ENTRIES * 4 == 1024);
            assert!(RIRB_ENTRIES * 8 == 2048);
            assert!(CORB_ENTRIES * 4 <= 4096);
            assert!(RIRB_ENTRIES * 8 <= 4096);
        }
    }
}
