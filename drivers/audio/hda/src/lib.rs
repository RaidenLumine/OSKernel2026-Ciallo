//! drivers/audio/hda/src/lib.rs
//!
//! The Intel HDA register map and the codec protocol: BAR0's offsets, the verb
//! layout a codec answers, the format word, the BDL descriptor and the ring
//! arithmetic.
//!
//! ## Why the format is a crate of its own
//!
//! A verb is 32 bits wherever it is built, and BAR0's register offsets are the
//! same on every machine with a controller.  Those are facts about a
//! specification, not about a machine, so the whole of them compiles and is
//! tested on a host, and the half that needs a device -- mapping a BAR, running
//! the CORB and RIRB engines, programming a stream -- stays where the machine
//! is, in `kernel/src/hda.rs`.
//!
//! It is the same split `nvme`, `ahci` and `xhci` make, and the reason is the
//! same: a layout reachable only by booting is a layout nobody checks.  That is
//! not a hypothetical here.  The previous tree's HDA driver carried four
//! defects that every register read-back agreed with, because each one wrote a
//! field that exists and gave it the wrong value:
//!
//! - the stream descriptor's reset and run bits swapped, so "start" reset a
//!   stream that was never running;
//! - the stream number written into the *codec's* channel field instead of the
//!   descriptor's tag field, so the controller notified stream 0 and no sample
//!   reached the converter;
//! - playback on a descriptor the controller hands the codec as *capture*;
//! - and `SET_STREAM_FORMAT` sent through the one-byte verb form, which
//!   truncates the format word to a valid word for a **narrower** stream, so
//!   every tone came out an octave low while every register read back as
//!   written.
//!
//! The fourth is the one that says why this crate exists.  Bits 19:16 are the
//! verb's high nibble either way, so the codec finds the verb and answers
//! successfully; nothing in the controller's state records what the codec was
//! told.  A host test on [`hda_verb16`] is the only cheap place that argument
//! can be checked, and there is one.
//!
//! ## What the controller is, in one paragraph
//!
//! Two DMA engines move the commands and the answers: the CORB sends a 4-byte
//! verb to the codec tree, and the RIRB receives an 8-byte response, each
//! indexed by a write pointer the controller advances.  A codec is a tree of
//! nodes: the root names an audio function group, the group names the widgets,
//! and a widget whose capabilities say "audio output converter" is the thing a
//! playback stream is routed into.  A stream is one of the controller's eight
//! descriptors, programmed with a format word, a cyclic buffer length, and a
//! Buffer Descriptor List naming the ring the DMA plays from.

#![no_std]

// The ring's tests build a `BDL_TOTAL_LEN` buffer, which is 64 KiB and so a
// heap allocation rather than a stack array.  Nothing in the crate's own code
// allocates: a BDL and a ring are the caller's memory, which is what lets the
// kernel hand them to a device.
extern crate alloc;

pub mod codec;
pub mod registers;
pub mod stream;

pub use codec::AW_WCAP_TYPE_MASK;
pub use codec::AW_WCAP_TYPE_SHIFT;
pub use codec::AW_WID_AUDIO_OUTPUT;
pub use codec::FUNCTION_GROUP_AUDIO;
pub use codec::MAX_CODECS;
pub use codec::VERB_GET_PARAMETER;
pub use codec::VERB_SET_CONVERTER_STREAM_CHANNEL;
pub use codec::VERB_SET_POWER_STATE;
pub use codec::VERB_SET_STREAM_FORMAT;
pub use codec::get_param;
pub use codec::hda_verb;
pub use codec::hda_verb16;
pub use codec::param_id;
pub use registers::CORB_ENTRIES;
pub use registers::CORBCTL_CORBRUN;
pub use registers::CORBSIZE_256;
pub use registers::CORBSIZE_CAP_SHIFT;
pub use registers::CORBSIZE_SIZE_MASK;
pub use registers::CORBSIZE_SIZE_SHIFT;
pub use registers::GCTL_CRST;
pub use registers::HDA_CAP;
pub use registers::HDA_CLASS;
pub use registers::HDA_CORBCTL;
pub use registers::HDA_CORBLBASE;
pub use registers::HDA_CORBRP;
pub use registers::HDA_CORBSIZE;
pub use registers::HDA_CORBSTS;
pub use registers::HDA_CORBUBASE;
pub use registers::HDA_CORBWP;
pub use registers::HDA_DPLBASE;
pub use registers::HDA_DPUBASE;
pub use registers::HDA_GCTL;
pub use registers::HDA_RINTCNT;
pub use registers::HDA_RIRBCTL;
pub use registers::HDA_RIRBLBASE;
pub use registers::HDA_RIRBSIZE;
pub use registers::HDA_RIRBSTS;
pub use registers::HDA_RIRBUBASE;
pub use registers::HDA_RIRBWP;
pub use registers::HDA_SD_BASE;
pub use registers::HDA_SD_STRIDE;
pub use registers::HDA_STATESTS;
pub use registers::HDA_SUBCLASS;
pub use registers::HDA_VERSION;
pub use registers::RIRB_ENTRIES;
pub use registers::RIRBCTL_DMAEN;
pub use registers::RIRBCTL_RINTCTL;
pub use registers::RIRBSIZE_256;
pub use registers::RIRBSIZE_SIZE_MASK;
pub use registers::RIRBSIZE_SIZE_SHIFT;
pub use registers::RIRBSTS_OIS;
pub use registers::RIRBSTS_RINTFL;
pub use stream::BDL_ENTRIES;
pub use stream::BDL_ENTRY_BYTES;
pub use stream::BDL_ENTRY_LEN;
pub use stream::BDL_RESERVED_FRAME;
pub use stream::BDL_TOTAL_LEN;
pub use stream::BdlRingState;
pub use stream::HDA_PLAYBACK_STREAM;
pub use stream::HDA_SDBDPL;
pub use stream::HDA_SDBDPU;
pub use stream::HDA_SDCBL;
pub use stream::HDA_SDCTL;
pub use stream::HDA_SDFMT;
pub use stream::HDA_SDLPIB;
pub use stream::HDA_SDLVI;
pub use stream::HDA_SDSTS;
pub use stream::SDCTL_RUN;
pub use stream::SDCTL_SRST;
pub use stream::SDCTL_STRM_TAG_SHIFT;
pub use stream::SDSTS_BCIS;
pub use stream::SDSTS_FIFO_READY;
pub use stream::bdl_entry_bytes;
pub use stream::hda_format;
pub use stream::playback_stream_base;
pub use stream::populate_bdl;
