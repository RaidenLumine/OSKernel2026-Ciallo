//! drivers/audio/hda/src/stream.rs
//!
//! One stream descriptor, the Buffer Descriptor List it plays from, and the
//! format word that tells the codec what the stream means.
//!
//! ## The descriptor's registers
//!
//! Each of the eight streams is a `0x20`-byte block starting at
//! [`HDA_SD_BASE`]. Control is the one that resets and runs it, the link
//! position is how far the DMA has played, and the format, cyclic buffer
//! length, last valid index and BDL pointer describe the ring.
//!
//! ## Direction is the descriptor's, and the eight are not interchangeable
//!
//! The first four descriptors are capture and the last four playback.  A
//! controller told to play on a capture descriptor resets it instead of routing
//! it to the output converter, which is the previous tree's third defect: the
//! driver wrote every sample, the stream ran, and no sample reached the voice.
//! [`HDA_PLAYBACK_STREAM`] is the first of the playback four, and it is a named
//! constant so a call site cannot pick a number that happens to compile.
//!
//! ## The two low bits of control
//!
//! `SRST` is reset and `RUN` is run, and they are separate bits with a required
//! order: clear `RUN`, set `SRST`, wait for it to read back set, clear it.  A
//! driver that swaps them writes "start" as a reset of a stream that was never
//! running, which is silent -- the descriptor is programmable afterwards and
//! nothing reports that the start never happened.  That was the previous tree's
//! first defect.

use crate::registers::HDA_SD_BASE;
use crate::registers::HDA_SD_STRIDE;

// Stream descriptor registers, relative to the descriptor's own base

/// Stream descriptor control, 32-bit.
pub const HDA_SDCTL: usize = 0x00;

/// Stream descriptor status, 8-bit.
pub const HDA_SDSTS: usize = 0x03;

/// Link position in buffer, 32-bit.
///
/// How many bytes the DMA has played, modulo the cyclic buffer length.  This is
/// the consumer position the ring's producer is paced against, and this driver
/// reads it rather than the controller's separate DMA position buffer.
pub const HDA_SDLPIB: usize = 0x04;

/// Cyclic buffer length, 32-bit: the ring's total size.
pub const HDA_SDCBL: usize = 0x08;

/// Last valid index, 16-bit.
///
/// The highest BDL entry the engine traverses.  It must be `entries - 1`, and a
/// zero here is not "the first entry": QEMU's controller derives the descriptor
/// count as `lvi + 1`, so zero means one entry, and real silicon will not run
/// the DMA at all.
pub const HDA_SDLVI: usize = 0x0C;

/// Stream format, 16-bit: the same word the codec is told.
pub const HDA_SDFMT: usize = 0x12;

/// BDL pointer, low 32 bits.
pub const HDA_SDBDPL: usize = 0x18;

/// BDL pointer, high 32 bits.
pub const HDA_SDBDPU: usize = 0x1C;

/// `SDCTL` bit 0: stream reset.
///
/// Written 1, waited for, written 0.  The wait is the whole point: clearing it
/// before the controller latches it leaves a descriptor that is not in a
/// defined state, and the next program's format write is accepted and ignored.
pub const SDCTL_SRST: u32 = 1 << 0;

/// `SDCTL` bit 1: stream run.
pub const SDCTL_RUN: u32 = 1 << 1;

/// Where the stream tag lives in `SDCTL`: bits 23:20.
///
/// **Not bits 7:4.**  That is the field of the codec's
/// `SET_CONVERTER_STREAM_CHANNEL` payload, and confusing the two is the
/// previous tree's second defect: the codec was told stream 0 while the
/// descriptor ran as stream 1, so the controller moved samples into a stream
/// the converter was not listening to and nothing played.
pub const SDCTL_STRM_TAG_SHIFT: u32 = 20;

/// `SDSTS` bit 0: the buffer completed, write-one-to-clear.
pub const SDSTS_BCIS: u8 = 1 << 0;

/// `SDSTS` bit 3: the FIFO is ready.  Write-one-to-clear, and stale at start.
pub const SDSTS_FIFO_READY: u8 = 1 << 3;

/// The playback stream this tree uses: the first of the four output
/// descriptors.
pub const HDA_PLAYBACK_STREAM: usize = 4;

/// The base of the playback descriptor's registers.
pub const fn playback_stream_base() -> usize {
    HDA_SD_BASE + HDA_PLAYBACK_STREAM * HDA_SD_STRIDE
}

// BDL geometry

/// BDL entries in the playback ring.
pub const BDL_ENTRIES: usize = 16;

/// A BDL entry's size on the wire.
pub const BDL_ENTRY_BYTES: usize = 16;

/// The byte length each entry describes: one page frame.
pub const BDL_ENTRY_LEN: u32 = 4096;

/// The ring's total length, which is also `SDCBL`.
pub const BDL_TOTAL_LEN: u32 = (BDL_ENTRIES as u32) * BDL_ENTRY_LEN;

/// One interleaved stereo 16-bit frame, reserved at the ring's tail.
///
/// The reserve keeps a full ring distinguishable from an empty one: without it
/// `write_pos == read_pos` would be both, and the producer could overwrite the
/// frame the DMA is playing.
pub const BDL_RESERVED_FRAME: u32 = 4;

/// The BDL entry's interrupt-on-completion bit, in its last dword.
pub const BDL_IOC_BIT: u32 = 1 << 0;

/// Stream type PCM, in the format word's bit 15.
pub const HDA_STREAM_TYPE_PCM: u16 = 0;

// The format word

/// Encode a PCM stream into the format word `SDFMT` and `SET_STREAM_FORMAT`
/// both carry.
///
/// | bits | field |
/// |---|---|
/// | 3:0 | channels - 1 |
/// | 6:4 | sample depth: 0 = 8, 1 = 16, 2 = 20, 3 = 24, 4 = 32 |
/// | 10:8 | base rate divisor, minus one |
/// | 13:11 | base rate multiplier, minus one |
/// | 14 | base rate: 0 = 48 kHz, 1 = 44.1 kHz |
/// | 15 | stream type: 0 = PCM |
///
/// A rate is not a code point.  It is one of two base rates times a multiplier
/// and over a divisor, which is why 32 kHz is 48 kHz × 2 / 3 and 22.05 kHz is
/// 44.1 kHz ÷ 2.  A rate with no such encoding falls back to 48 kHz at 1×, and
/// an unknown depth to 16 bits; a caller is expected to have read its codec's
/// supported rates first.
///
/// **The channel count lives here.**  A codec told zero channels reads it as
/// one, plays a stereo stream's two interleaved samples in sequence, and every
/// tone comes out an octave low with every register reading back as written.
/// That is the previous tree's fourth defect, and this field is its subject.
pub const fn hda_format(rate_hz: u32, channels: u8, bits_per_sample: u8) -> u16 {
    // (base 44.1 kHz?, multiplier minus one, divisor minus one).
    let (base44, mult, div): (u16, u16, u16) = match rate_hz {
        48000 => (0, 0, 0),
        44100 => (1, 0, 0),
        32000 => (0, 1, 2),  // 48 kHz * 2 / 3
        22050 => (1, 0, 1),  // 44.1 kHz / 2
        16000 => (0, 0, 2),  // 48 kHz / 3
        11025 => (1, 0, 3),  // 44.1 kHz / 4
        8000 => (0, 0, 5),   // 48 kHz / 6
        96000 => (0, 1, 0),  // 48 kHz * 2
        192000 => (0, 3, 0), // 48 kHz * 4
        _ => (0, 0, 0),
    };
    let bits: u16 = match bits_per_sample {
        8 => 0,
        16 => 1,
        20 => 2,
        24 => 3,
        32 => 4,
        _ => 1,
    };
    let channels = (channels.saturating_sub(1) as u16) & 0x0F;
    channels
        | ((bits & 0x07) << 4)
        | ((div & 0x07) << 8)
        | ((mult & 0x07) << 11)
        | (base44 << 14)
        | HDA_STREAM_TYPE_PCM
}

// The BDL

/// Serialise one BDL entry into its sixteen bytes.
///
/// The layout is a little-endian 64-bit buffer address, a 32-bit length, and a
/// 32-bit flags word whose bit 0 is interrupt-on-completion.
pub const fn bdl_entry_bytes(address: u64, length: u32, ioc: bool) -> [u8; BDL_ENTRY_BYTES] {
    let mut out = [0u8; BDL_ENTRY_BYTES];
    out[0] = (address & 0xFF) as u8;
    out[1] = ((address >> 8) & 0xFF) as u8;
    out[2] = ((address >> 16) & 0xFF) as u8;
    out[3] = ((address >> 24) & 0xFF) as u8;
    out[4] = ((address >> 32) & 0xFF) as u8;
    out[5] = ((address >> 40) & 0xFF) as u8;
    out[6] = ((address >> 48) & 0xFF) as u8;
    out[7] = ((address >> 56) & 0xFF) as u8;
    out[8] = (length & 0xFF) as u8;
    out[9] = ((length >> 8) & 0xFF) as u8;
    out[10] = ((length >> 16) & 0xFF) as u8;
    out[11] = ((length >> 24) & 0xFF) as u8;
    if ioc {
        out[12] = BDL_IOC_BIT as u8;
    }
    out
}

/// Fill a BDL with entries covering a `BDL_TOTAL_LEN` ring at `data_phys`.
///
/// Each entry advances by one buffer length, and interrupt-on-completion is
/// raised only on the last, so a fully consumed ring is a single flag if a
/// future change ever waits on it rather than polling the link position.
///
/// `None` when the slice is too small, rather than a partial fill: a BDL the
/// engine reads past its own end is a node reading whatever follows it as an
/// address.
pub fn populate_bdl(bdl: &mut [u8], data_phys: u64) -> Option<()> {
    if bdl.len() < BDL_ENTRIES * BDL_ENTRY_BYTES {
        return None;
    }
    for index in 0..BDL_ENTRIES {
        let address = data_phys.wrapping_add((index as u64) * BDL_ENTRY_LEN as u64);
        let ioc = index == BDL_ENTRIES - 1;
        let entry = bdl_entry_bytes(address, BDL_ENTRY_LEN, ioc);
        let offset = index * BDL_ENTRY_BYTES;
        bdl[offset..offset + BDL_ENTRY_BYTES].copy_from_slice(&entry);
    }
    Some(())
}

// The producer/consumer ring

/// Where the producer has written and where the DMA has played.
///
/// Both positions are byte offsets modulo [`BDL_TOTAL_LEN`], so a full wrap is
/// a no-op and the two can be compared without a third counter.  The DMA's
/// position is re-synced from the descriptor's link position between writes,
/// because it is the device that knows how far it has played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BdlRingState {
    /// Bytes the producer has written, modulo the ring length.
    pub write_pos: u32,
    /// Bytes the DMA has played, modulo the ring length.
    pub read_pos: u32,
}

impl BdlRingState {
    /// An empty ring.
    pub const fn new() -> Self {
        Self {
            write_pos: 0,
            read_pos: 0,
        }
    }

    /// Bytes written and not yet played.
    pub fn available(&self) -> u32 {
        (self.write_pos + BDL_TOTAL_LEN - self.read_pos) % BDL_TOTAL_LEN
    }

    /// Bytes the producer may still write before it would catch the consumer.
    ///
    /// One stereo frame stays reserved, so a copy can never land on the frames
    /// the DMA is about to play.
    pub fn free_space(&self) -> u32 {
        let used = self.available() + BDL_RESERVED_FRAME;
        BDL_TOTAL_LEN - core::cmp::min(used, BDL_TOTAL_LEN)
    }

    /// Re-sync the consumer position from the descriptor's link position.
    ///
    /// The register counts bytes played modulo the cyclic buffer length, which
    /// is the same space these positions live in.
    pub fn sync_read_from_link(&mut self, link_pos: u32) {
        self.read_pos = link_pos % BDL_TOTAL_LEN;
    }

    /// Copy as much of `src` as fits, wrapping at the ring's end.
    ///
    /// `ring` must be exactly [`BDL_TOTAL_LEN`] bytes.  The answer is how many
    /// bytes were copied, which is less than `src.len()` only when the ring is
    /// full.
    pub fn copy_into(&mut self, ring: &mut [u8], src: &[u8]) -> usize {
        debug_assert!(ring.len() as u32 == BDL_TOTAL_LEN);
        let count = core::cmp::min(src.len(), self.free_space() as usize);
        let position = (self.write_pos as usize) % ring.len();
        let first = core::cmp::min(count, ring.len() - position);
        ring[position..position + first].copy_from_slice(&src[..first]);
        if first < count {
            ring[..count - first].copy_from_slice(&src[first..count]);
        }
        self.write_pos = ((self.write_pos as usize + count) % ring.len()) as u32;
        count
    }
}

impl Default for BdlRingState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn the_descriptor_offsets_are_the_specifications() {
        assert_eq!(HDA_SDCTL, 0x00);
        assert_eq!(HDA_SDSTS, 0x03);
        assert_eq!(HDA_SDLPIB, 0x04);
        assert_eq!(HDA_SDCBL, 0x08);
        assert_eq!(HDA_SDLVI, 0x0C);
        assert_eq!(HDA_SDFMT, 0x12);
        assert_eq!(HDA_SDBDPL, 0x18);
        assert_eq!(HDA_SDBDPU, 0x1C);
        // Every field lies inside the `0x20`-byte stride, so a descriptor's
        // block never runs into the next one's.
        const {
            assert!(HDA_SDBDPU + 4 <= HDA_SD_STRIDE);
        }
    }

    #[test]
    fn the_playback_stream_is_an_output_descriptor() {
        // The first four are capture and the last four playback: a number
        // below four is a descriptor the controller hands the codec as
        // capture, which is the previous tree's third defect.
        assert_eq!(HDA_PLAYBACK_STREAM, 4);
        assert_eq!(playback_stream_base(), HDA_SD_BASE + 4 * HDA_SD_STRIDE);
        // And the descriptor is inside the register block's eight.
        assert!(playback_stream_base() + HDA_SD_STRIDE <= HDA_SD_BASE + 8 * HDA_SD_STRIDE);
    }

    #[test]
    fn reset_and_run_are_distinct_bits() {
        // Swapping them is the previous tree's first defect: "start" writes the
        // reset bit and the descriptor is programmable but never runs.
        assert_ne!(SDCTL_SRST, SDCTL_RUN);
        assert_eq!(SDCTL_SRST, 1);
        assert_eq!(SDCTL_RUN, 2);
        // And the tag field does not overlap either.
        const {
            assert!((0x0Fu32 << SDCTL_STRM_TAG_SHIFT) > SDCTL_RUN);
        }
    }

    #[test]
    fn the_stream_tag_field_is_not_the_codecs_channel_field() {
        // The descriptor's tag field is bits 23:20 of SDCTL; the codec's is
        // bits 7:4 of a verb payload.  One shift each, and they must not be
        // the same number.
        assert_eq!(SDCTL_STRM_TAG_SHIFT, 20);
        assert_ne!(SDCTL_STRM_TAG_SHIFT, 4);
        // A tag of 1 in the descriptor's field.
        let control = (1u32 << SDCTL_STRM_TAG_SHIFT) | SDCTL_RUN;
        assert_eq!((control >> SDCTL_STRM_TAG_SHIFT) & 0xF, 1);
        assert_eq!(control & SDCTL_RUN, SDCTL_RUN);
    }

    #[test]
    fn stereo_sixteen_bit_at_48k_is_the_words_the_codec_resets_to() {
        // 48 kHz / 16-bit / 2 channels is 0x0011: channels-1 = 1 in bits 3:0,
        // the 16-bit code 1 in bits 6:4, and no multiplier or divisor.  It is
        // also, byte for byte, the format QEMU's own codec resets its
        // converters to, which makes this checkable against something other
        // than this file's arithmetic.
        assert_eq!(hda_format(48000, 2, 16), 0x0011);
    }

    #[test]
    fn each_rate_uses_its_base_multiplier_and_divisor() {
        let rate_field = |rate: u32| hda_format(rate, 2, 16) & 0x7F00;
        assert_eq!(rate_field(48000), 0x0000);
        assert_eq!(rate_field(44100), 0x4000);
        assert_eq!(rate_field(32000), 0x0A00); // 48 kHz * 2 / 3
        assert_eq!(rate_field(22050), 0x4100); // 44.1 kHz / 2
        assert_eq!(rate_field(16000), 0x0200); // 48 kHz / 3
        assert_eq!(rate_field(11025), 0x4300); // 44.1 kHz / 4
        assert_eq!(rate_field(8000), 0x0500); // 48 kHz / 6
        assert_eq!(rate_field(96000), 0x0800); // 48 kHz * 2
        assert_eq!(rate_field(192000), 0x1800); // 48 kHz * 4
    }

    #[test]
    fn the_base_rate_is_one_bit() {
        assert_eq!(hda_format(44100, 2, 16) & 0x4000, 0x4000);
        assert_eq!(hda_format(48000, 2, 16) & 0x4000, 0x0000);
    }

    #[test]
    fn the_channel_count_is_one_less_than_the_channels() {
        // The field whose zero value turns a stereo stream into an octave-low
        // mono one.
        assert_eq!(hda_format(48000, 1, 16) & 0x000F, 0x0000);
        assert_eq!(hda_format(48000, 2, 16) & 0x000F, 0x0001);
        assert_eq!(hda_format(48000, 6, 16) & 0x000F, 0x0005);
    }

    #[test]
    fn each_depth_has_its_code() {
        assert_eq!(hda_format(48000, 2, 8) & 0x0070, 0x0000);
        assert_eq!(hda_format(48000, 2, 16) & 0x0070, 0x0010);
        assert_eq!(hda_format(48000, 2, 20) & 0x0070, 0x0020);
        assert_eq!(hda_format(48000, 2, 24) & 0x0070, 0x0030);
        assert_eq!(hda_format(48000, 2, 32) & 0x0070, 0x0040);
    }

    #[test]
    fn an_unencodable_rate_and_depth_fall_back() {
        // 48 kHz / 16-bit, which is a valid request for a different one.
        assert_eq!(hda_format(12345, 2, 7), 0x0011);
        // A zero channel count still yields a valid PCM word, and that is the
        // hazard: it is valid for a one-channel stream.
        assert_eq!(hda_format(48000, 0, 16) & 0x000F, 0x0000);
    }

    #[test]
    fn the_format_word_is_never_a_non_pcm_stream_type() {
        // Bit 15 is the stream type and PCM is zero there.
        assert_eq!(hda_format(48000, 2, 16) & 0x8000, 0x0000);
    }

    #[test]
    fn a_bdl_entry_serialises_little_endian() {
        let entry = bdl_entry_bytes(0x1234_5678_9ABC_0DEF, 4096, false);
        assert_eq!(
            entry[0..8],
            [0xEF, 0x0D, 0xBC, 0x9A, 0x78, 0x56, 0x34, 0x12]
        );
        assert_eq!(entry[8..12], [0x00, 0x10, 0x00, 0x00]);
        assert_eq!(entry[12], 0x00);
        assert_eq!(entry[13..16], [0x00, 0x00, 0x00]);
    }

    #[test]
    fn only_the_last_entry_raises_ioc() {
        assert_eq!(bdl_entry_bytes(0, 4096, true)[12], BDL_IOC_BIT as u8);
        assert_eq!(bdl_entry_bytes(0, 4096, false)[12], 0);
    }

    #[test]
    fn the_bdl_walks_the_ring_and_ends_with_ioc() {
        let mut bdl = vec![0u8; BDL_ENTRIES * BDL_ENTRY_BYTES];
        let base = 0x1_0000u64;
        assert_eq!(populate_bdl(&mut bdl, base), Some(()));
        assert_eq!(
            &bdl[0..BDL_ENTRY_BYTES],
            &bdl_entry_bytes(base, BDL_ENTRY_LEN, false)[..]
        );
        // Each entry advances by exactly one buffer length.
        let mid = base + 7 * BDL_ENTRY_LEN as u64;
        assert_eq!(
            &bdl[7 * BDL_ENTRY_BYTES..8 * BDL_ENTRY_BYTES],
            &bdl_entry_bytes(mid, BDL_ENTRY_LEN, false)[..]
        );
        // The final entry points at the last buffer and raises IOC.
        let last_base = base + (BDL_ENTRIES as u64 - 1) * BDL_ENTRY_LEN as u64;
        let last = &bdl[BDL_ENTRY_BYTES * (BDL_ENTRIES - 1)..BDL_ENTRY_BYTES * BDL_ENTRIES];
        assert_eq!(last, &bdl_entry_bytes(last_base, BDL_ENTRY_LEN, true)[..]);
    }

    #[test]
    fn a_short_bdl_is_refused_rather_than_partly_filled() {
        let mut bdl = [0u8; 8];
        assert_eq!(populate_bdl(&mut bdl, 0x1000), None);
        // And nothing was written into it.
        assert_eq!(bdl, [0u8; 8]);
    }

    #[test]
    fn the_ring_starts_empty_with_a_frame_reserved() {
        let ring = BdlRingState::new();
        assert_eq!(ring.available(), 0);
        assert_eq!(ring.free_space(), BDL_TOTAL_LEN - BDL_RESERVED_FRAME);
    }

    #[test]
    fn a_copy_advances_the_producer() {
        let mut buffer = vec![0u8; BDL_TOTAL_LEN as usize];
        let mut ring = BdlRingState::new();
        let source = [1u8, 2, 3, 4];
        assert_eq!(ring.copy_into(&mut buffer, &source), 4);
        assert_eq!(ring.write_pos, 4);
        assert_eq!(ring.available(), 4);
        assert_eq!(&buffer[..4], &source);
    }

    #[test]
    fn available_and_free_are_complements_with_the_reserve() {
        let mut ring = BdlRingState::new();
        ring.write_pos = 100;
        ring.read_pos = 40;
        assert_eq!(ring.available(), 60);
        assert_eq!(ring.free_space(), BDL_TOTAL_LEN - BDL_RESERVED_FRAME - 60);
    }

    #[test]
    fn the_link_position_is_taken_modulo_the_ring() {
        let mut ring = BdlRingState::new();
        ring.write_pos = 0x2000;
        ring.sync_read_from_link(BDL_TOTAL_LEN + 0x100);
        assert_eq!(ring.read_pos, 0x100);
        assert_eq!(ring.available(), 0x1F00);
    }

    #[test]
    fn a_copy_clamps_to_the_free_space() {
        let mut buffer = vec![0u8; BDL_TOTAL_LEN as usize];
        let mut ring = BdlRingState::new();
        // Near the reserve boundary only sixteen bytes fit before the ring is
        // full.
        ring.write_pos = BDL_TOTAL_LEN - 20;
        assert_eq!(ring.free_space(), 16);
        let source = [7u8; 32];
        assert_eq!(ring.copy_into(&mut buffer, &source), 16);
        assert_eq!(ring.write_pos, BDL_TOTAL_LEN - 4);
        let start = (BDL_TOTAL_LEN - 20) as usize;
        let end = (BDL_TOTAL_LEN - 4) as usize;
        assert_eq!(&buffer[start..end], &[7u8; 16]);
    }

    #[test]
    fn the_reserve_stops_the_producer_catching_the_consumer() {
        let mut buffer = vec![0u8; BDL_TOTAL_LEN as usize];
        let mut ring = BdlRingState::new();
        let space = ring.free_space() as usize;
        assert_eq!(space, (BDL_TOTAL_LEN - BDL_RESERVED_FRAME) as usize);
        assert_eq!(ring.copy_into(&mut buffer, &vec![0xA5u8; space]), space);
        // Full: one more copy writes nothing rather than lapping the DMA.
        assert_eq!(ring.copy_into(&mut buffer, &[1u8, 2, 3, 4]), 0);
        assert_eq!(ring.free_space(), 0);
        // Draining one frame opens exactly one frame.
        ring.sync_read_from_link(BDL_RESERVED_FRAME);
        assert_eq!(ring.free_space(), BDL_RESERVED_FRAME);
    }

    #[test]
    fn the_producer_position_wraps_cleanly() {
        let mut buffer = vec![0u8; BDL_TOTAL_LEN as usize];
        let mut ring = BdlRingState::new();
        // Fill to the reserve boundary, drain one frame, top up: the producer
        // must cycle round without meeting the consumer.
        let first = ring.free_space() as usize;
        ring.copy_into(&mut buffer, &vec![0x11u8; first]);
        ring.sync_read_from_link(BDL_RESERVED_FRAME);
        let second = ring.free_space() as usize;
        assert_eq!(second, BDL_RESERVED_FRAME as usize);
        ring.copy_into(&mut buffer, &vec![0x22u8; second]);
        assert_eq!(ring.write_pos, 0);
        assert_eq!(ring.read_pos, BDL_RESERVED_FRAME);
        // The bytes just written landed where the DMA will play them.
        assert_eq!(&buffer[first..first + second], &vec![0x22u8; second][..]);
    }
}
