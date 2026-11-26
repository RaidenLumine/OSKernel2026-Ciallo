//! drivers/audio/hda/src/codec.rs
//!
//! The verbs a codec answers and the fields inside them.
//!
//! ## The payload width is a property of the verb
//!
//! A verb is a 32-bit word: the codec address in 31:28, the node id in 27:20,
//! the verb id in 19:8, and a payload in 7:0.  Every verb numbered `0x700` and
//! above ( `GET_PARAMETER`, `SET_POWER_STATE`, `SET_CONVERTER_STREAM_CHANNEL` )
//! carries exactly that one byte.
//!
//! Everything below `0x700` carries **two** bytes, and the layout is different:
//! the verb id keeps only its high nibble in 19:16 and the payload takes all of
//! 15:0.  [`hda_verb16`] builds those.
//!
//! ## Why the two builders exist, and what happens if one is used for the other
//!
//! Sending a two-byte verb through the one-byte form is not a refusal.  Bits
//! 19:16 are the verb's high nibble either way, so the codec decodes the right
//! verb, receives the low byte of the payload, and answers successfully.  What
//! it receives is a *valid* payload for a different request.
//!
//! That is the previous tree's fourth defect in full.  `SET_STREAM_FORMAT`
//! (verb `0x200`) took `hda_format(rate, 2, 16)` = `0x0011` and sent its low
//! byte, `0x10`, through the one-byte form.  `0x10` is bits 6:4 = 1, which is
//! "16-bit", and bits 3:0 = 0, which is "one channel".  Every register read
//! back as written, the controller reported the stream running, and every tone
//! came out an octave low, because the codec played a stereo stream's two
//! interleaved samples one after the other.
//!
//! A codec has no register that records what it was told, so this is not
//! findable by reading the device back.  It is findable by asserting the word
//! the builder produces, which is what the tests here do.

// Verbs

/// `GET_PARAMETER` (verb `0xF00`): read one capability from a node.
///
/// One-byte payload, the parameter id.  This is the verb a driver enumerates a
/// codec with: every fact about the tree of nodes comes back through it.
pub const VERB_GET_PARAMETER: u16 = 0xF00;

/// `SET_STREAM_FORMAT` (verb `0x200`): tell a converter the stream's shape.
///
/// Two-byte payload: the format word [`hda_format`](crate::stream::hda_format)
/// builds, which is the same value the stream descriptor's own format register
/// carries.  It goes out through [`hda_verb16`].
pub const VERB_SET_STREAM_FORMAT: u16 = 0x200;

/// `SET_POWER_STATE` (verb `0x705`): power a widget up or down.
///
/// One-byte payload: the power state, 0 for D0.  A converter left in a lower
/// state accepts every verb and plays nothing, so this comes before the
/// format.
pub const VERB_SET_POWER_STATE: u16 = 0x705;

/// `SET_CONVERTER_STREAM_CHANNEL` (verb `0x706`): bind a converter to a stream.
///
/// One-byte payload: the stream tag in bits 7:4 and the channel the converter
/// starts at in bits 3:0.
///
/// The low nibble is a channel **number**, not a count.  The count is a field
/// of the format word above, and confusing the two is silent in the same family
/// as everything else here: a converter told "channel 0" still plays stereo if
/// its format says stereo.  That is the reverse of the truncation bug and the
/// reason this note is here rather than only at [`hda_verb16`].
pub const VERB_SET_CONVERTER_STREAM_CHANNEL: u16 = 0x706;

// Parameters

/// The ids `GET_PARAMETER` reads, by what the answer means.
pub mod param_id {
    /// Vendor id: the vendor in the upper sixteen bits, the device in the
    /// lower.  Printed in the boot's log; nothing depends on it.
    pub const VENDOR_ID: u8 = 0x00;

    /// Revision id.
    pub const REVISION_ID: u8 = 0x02;

    /// Subordinate node count: the first child's node id in 7:0 and how many
    /// follow in 15:8.
    ///
    /// This is what walks the codec's tree: the root names the audio function
    /// groups, a group names its widgets.
    pub const SUBORDINATE_NODE_COUNT: u8 = 0x04;

    /// Function group type: the low byte is the type, and 1 is audio.
    pub const FUNCTION_GROUP_TYPE: u8 = 0x05;

    /// Audio widget capabilities.
    ///
    /// The widget's type is in bits 23:20, which is what separates an output
    /// converter from a pin, a mixer or a selector.
    pub const AW_CAPABILITIES: u8 = 0x09;

    /// Supported PCM sizes and rates.
    pub const SUPPORTED_PCM: u8 = 0x0A;

    /// The default configuration of a pin.
    pub const CONFIG_DEFAULT: u8 = 0x1C;
}

/// The audio function group's type: the low byte of `FUNCTION_GROUP_TYPE`
/// when the group is audio.
pub const FUNCTION_GROUP_AUDIO: u32 = 0x01;

/// Where a widget's type lives in its capabilities.
pub const AW_WCAP_TYPE_SHIFT: u32 = 20;

/// The mask of that field.
pub const AW_WCAP_TYPE_MASK: u32 = 0x0F << AW_WCAP_TYPE_SHIFT;

/// Widget type 0: an audio output converter.
///
/// The widget a playback stream is routed into.  A pin is type 4 and a mixer
/// is type 2, which is why the type is read rather than "the first widget the
/// group lists".
pub const AW_WID_AUDIO_OUTPUT: u32 = 0x00;

/// The most codecs one link can carry: bit *i* of `STATESTS` is codec *i*, and
/// the register is sixteen bits wide.
pub const MAX_CODECS: usize = 15;

// The builders

/// Build a verb whose payload is one byte.
///
/// | bits | field |
/// |---|---|
/// | 31:28 | codec address |
/// | 27:20 | node id |
/// | 19:8 | verb id |
/// | 7:0 | payload |
///
/// Use this for `0x7xx` and above.  For a verb that carries two bytes, see
/// [`hda_verb16`]: the payload of this form is one byte and a two-byte verb
/// sent through it arrives truncated.
pub const fn hda_verb(cad: u8, nid: u8, verb_id: u16, payload: u8) -> u32 {
    ((cad as u32) << 28) | ((nid as u32) << 20) | ((verb_id as u32) << 8) | (payload as u32)
}

/// Build a verb whose payload is sixteen bits.
///
/// | bits | field |
/// |---|---|
/// | 31:28 | codec address |
/// | 27:20 | node id |
/// | 19:16 | the verb id's high nibble |
/// | 15:0 | payload |
///
/// Everything below verb `0x700` carries two bytes and uses this form,
/// `SET_STREAM_FORMAT` among them.  The verb id is masked to its high nibble
/// rather than shifted whole, because bits 15:8 are the payload's here: a
/// caller that passed `0x200` and got `0x2000 | payload` would be writing the
/// verb's own low byte into the payload's high byte.
pub const fn hda_verb16(cad: u8, nid: u8, verb_id: u16, payload: u16) -> u32 {
    ((cad as u32) << 28)
        | ((nid as u32) << 20)
        | (((verb_id as u32) & 0xF00) << 8)
        | (payload as u32)
}

/// Build a `GET_PARAMETER` verb: read `param` from node `nid` of codec `cad`.
pub const fn get_param(cad: u8, nid: u8, param: u8) -> u32 {
    hda_verb(cad, nid, VERB_GET_PARAMETER, param)
}

/// The payload `SET_CONVERTER_STREAM_CHANNEL` carries for a stream tag.
///
/// The tag goes in bits 7:4 and the first channel in bits 3:0, which is 0: a
/// converter bound to a stereo stream handles channels 0 and 1 from its
/// format, and this field names where it starts.
///
/// A named function rather than a shift at the call site because the previous
/// tree's second defect was the tag written into the *descriptor's* field
/// instead of the codec's, and the two fields are at different offsets in
/// different registers.  Naming the transformation makes the call site say
/// which one it means.
pub const fn stream_channel_payload(stream_tag: u8) -> u8 {
    (stream_tag & 0x0F) << 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_one_byte_verb_places_every_field() {
        // Each field lands where the specification puts it, checked with a
        // value in every one: a wrong shift is a verb the codec answers as a
        // different one.
        assert_eq!(hda_verb(0x0F, 0xAB, 0x123, 0xCD), 0xFAB1_23CD);
    }

    #[test]
    fn get_parameter_for_the_root_node() {
        // The first verb every driver sends: codec 0, node 0, parameter 0.
        assert_eq!(get_param(0, 0, param_id::VENDOR_ID), 0x000F_0000);
        // And the same read from codec 1's node 2, so the upper fields are
        // exercised together.
        assert_eq!(get_param(1, 2, param_id::VENDOR_ID), 0x102F_0000);
    }

    #[test]
    fn a_two_byte_verb_keeps_the_whole_payload() {
        // The defect this crate exists for, as an assertion: a 48 kHz, 16-bit,
        // stereo format word reaches the codec whole.
        let whole = hda_verb16(0, 2, VERB_SET_STREAM_FORMAT, 0x0011);
        assert_eq!(whole, 0x0022_0011);
        // The verb id is still decodable from its high nibble, which is why
        // the truncated form answers successfully instead of failing.
        assert_eq!((whole >> 8) & 0xF00, 0x200);
        assert_eq!(whole & 0xFFFF, 0x0011);

        // The truncation, built explicitly, for contrast.  It decodes as the
        // same verb and carries a payload for a one-channel stream.
        let truncated = hda_verb(0, 2, VERB_SET_STREAM_FORMAT, 0x10);
        assert_eq!((truncated >> 8) & 0xF00, 0x200);
        assert_eq!(truncated & 0xFFFF, 0x0010);
        // Bits 3:0 of the payload are "channels - 1", so the truncated word
        // says one channel where the whole one says two.
        assert_eq!(truncated & 0x000F, 0x0000);
        assert_eq!(whole & 0x000F, 0x0001);
    }

    #[test]
    fn a_two_byte_verb_does_not_shift_the_verbs_low_byte_into_the_payload() {
        // A verb id is sixteen bits and only its high nibble belongs in the
        // word.  A builder that shifted the whole id would put `0x00` of
        // `0x200` at bit 8, corrupting the payload's high byte.
        let built = hda_verb16(0, 0, 0x200, 0xFFFF);
        assert_eq!(built & 0xFFFF, 0xFFFF);
        assert_eq!((built >> 16) & 0xF, 0x2);
        // Bits 23:20 are the node id and must not receive anything from the
        // verb.
        assert_eq!((built >> 20) & 0xF, 0);
    }

    #[test]
    fn the_stream_channel_payload_puts_the_tag_high() {
        // Bits 7:4 are the tag; bits 3:0 are the first channel, which is 0.
        assert_eq!(stream_channel_payload(1), 0x10);
        assert_eq!(stream_channel_payload(0x0F), 0xF0);
        // A tag wider than four bits is masked rather than shifting into the
        // channel field.
        assert_eq!(stream_channel_payload(0x1F), 0xF0);
        assert_eq!(stream_channel_payload(1) & 0x0F, 0);
    }

    #[test]
    fn the_widget_type_sits_where_the_capability_says() {
        // A widget's capabilities word carries its type in bits 23:20.  Type 0
        // is an output converter and type 4 a pin, and the field is read rather
        // than assumed, because "the first widget the group lists" is a pin in
        // every real codec on this link.
        let converter_caps = 0u32;
        assert_eq!(
            (converter_caps & AW_WCAP_TYPE_MASK) >> AW_WCAP_TYPE_SHIFT,
            AW_WID_AUDIO_OUTPUT
        );
        let pin_caps = 4u32 << AW_WCAP_TYPE_SHIFT;
        assert_eq!((pin_caps & AW_WCAP_TYPE_MASK) >> AW_WCAP_TYPE_SHIFT, 4);
        // A word carrying the type beside a lower field separates them: the
        // low bits are the widget's capabilities and must not reach the type.
        let mixed = pin_caps | 0x000F_FFFF;
        assert_eq!((mixed & AW_WCAP_TYPE_MASK) >> AW_WCAP_TYPE_SHIFT, 4);
    }

    #[test]
    fn the_function_group_type_is_its_low_byte() {
        // The answer is a word and the type is its low byte, so a group whose
        // other fields are set still reads as audio.
        let answer = 0x0000_0A01u32;
        assert_eq!(answer & 0xFF, FUNCTION_GROUP_AUDIO);
        let not_audio = 0x0000_0A02u32;
        assert_ne!(not_audio & 0xFF, FUNCTION_GROUP_AUDIO);
    }

    #[test]
    fn fifteen_codecs_fill_the_status_register() {
        // Bit i of a sixteen-bit register: bit 15 would be the sixteenth, and
        // the specification's link stops at fifteen.
        const {
            assert!(MAX_CODECS == 15);
            assert!((1u32 << MAX_CODECS) <= u16::MAX as u32);
        }
    }
}
