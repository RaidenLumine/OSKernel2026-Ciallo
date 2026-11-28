//! tools/xtask/src/gate/evidence.rs
//!
//! The proof a machine produces outside its serial log.
//!
//! A boot's own lines say what the driver was asked to do.  The screendump
//! and the WAV are the host's observations of what it did, so this is where
//! the gate reads them.

use anyhow::Result;
use anyhow::bail;

/// The proof band's colour, as the guest writes it: blue, green, red, unused.
///
/// Two copies of one number, here and in `kernel/src/virtio_gpu.rs`, for the
/// reason every device constant is two copies: the guest paints it and the host
/// reads it back, and a drift is a band the gate cannot find.
const PROOF_PIXEL_BLUE: u8 = 0xE0;
const PROOF_PIXEL_GREEN: u8 = 0x80;
const PROOF_PIXEL_RED: u8 = 0x20;

/// How many rows the band covers, as the guest paints them.
const PROOF_ROWS: usize = 16;

/// Require the screendump to carry the band the boot painted.
///
/// A PPM is three bytes a pixel behind a text header, and the header is where
/// the width and height come from: the band's width is the surface's, which is
/// the device's own answer rather than a number this tool guessed.
pub(super) fn check_screen(screen: Option<&[u8]>, machine: &str) -> Result<()> {
    let Some(screen) = screen else {
        bail!(
            "check failed: {machine} has a virtio GPU and its screen was never read; \
             the boot did not report a presented scanout, or the screendump failed"
        );
    };
    let Some((width, height, pixels)) = parse_ppm(screen) else {
        bail!(
            "check failed: the screendump is not a P6 PPM this tool can read ({} bytes)",
            screen.len()
        );
    };
    if height < PROOF_ROWS + 1 {
        bail!("check failed: the screen is {height} rows, too short to carry the band");
    }

    // The band's colour, in the order a PPM writes it: red, green, blue.
    let band = [PROOF_PIXEL_RED, PROOF_PIXEL_GREEN, PROOF_PIXEL_BLUE];
    let mut wrong = 0usize;
    let mut first_wrong: Option<(usize, usize, [u8; 3])> = None;
    for row in 0..PROOF_ROWS {
        for column in 0..width {
            let at = (row * width + column) * 3;
            let pixel = [pixels[at], pixels[at + 1], pixels[at + 2]];
            if pixel != band {
                wrong += 1;
                if first_wrong.is_none() {
                    first_wrong = Some((column, row, pixel));
                }
            }
        }
    }
    if wrong != 0 {
        let (column, row, pixel) = first_wrong.expect("a wrong pixel names itself");
        bail!(
            "check failed: {wrong} of {} band pixel(s) are not {band:?}; \
             the first is at ({column}, {row}) and reads {pixel:?}",
            width * PROOF_ROWS
        );
    }

    // And the row past the band is not the band's colour: a paint that covered
    // the whole surface, or a height read from the wrong field, would satisfy
    // the loop above and say nothing about where the band ended.
    let at = (PROOF_ROWS * width) * 3;
    let below = [pixels[at], pixels[at + 1], pixels[at + 2]];
    if below == band {
        bail!(
            "check failed: the band runs past its {PROOF_ROWS} rows; \
             the pixel at row {PROOF_ROWS} reads {below:?}"
        );
    }
    Ok(())
}

/// The tone the boot plays, and the tolerance its frequency is held to.
///
/// Two copies of one number, here and in `kernel/src/boot.rs`'s call to
/// `hda::exercise`, for the reason the band's colour is two copies: the guest
/// asks for it and the host measures it, and a drift is a tone the gate cannot
/// find.  The tolerance is five percent, which is far wider than the
/// generator's own rounding -- a square wave's half-period is a whole number of
/// frames, so 440 Hz lands on 54 frames rather than 54.5 -- and far narrower
/// than the halving a wrong channel count produces.
const TONE_HZ: f64 = 440.0;
const TONE_TOLERANCE: f64 = 0.05;

/// Require the WAV the host's audio backend wrote to carry the tone.
///
/// Three properties, and each one is the assertion of something no register can
/// report:
///
/// - **Stereo, sixteen bits.**  The format word the codec was told is what
///   decides this, through the whole path -- descriptor, converter, codec.  A
///   stream programmed mono comes back mono.
/// - **Both peaks.**  A square wave at `+amplitude` and `-amplitude` is what
///   the generator emits; silence, a constant, or a stream that never ran
///   cannot produce runs of both.
/// - **The frequency.**  Measured from the wave's own period and compared with
///   the number the boot asked for.  This is the one that catches the whole
///   class of "every register read back as written": a codec told one channel
///   plays a stereo stream's two samples in sequence, which is exactly an
///   octave low, and every other check here passes.
pub(super) fn check_audio(audio: Option<&[u8]>, machine: &str) -> Result<()> {
    let Some(audio) = audio else {
        bail!(
            "check failed: {machine} has an audio controller and the host's WAV \
             backend wrote no file; the boot did not play, or the device never \
             received the samples"
        );
    };
    let Some(wav) = parse_wav(audio) else {
        bail!(
            "check failed: the backend's file is not a WAV this tool can read \
             ({} bytes)",
            audio.len()
        );
    };
    if wav.channels != 2 || wav.bits != 16 {
        bail!(
            "check failed: the WAV is {} channel(s) of {}-bit, and the boot asks \
             for stereo 16-bit",
            wav.channels,
            wav.bits
        );
    }
    if wav.frames < 1000 {
        bail!(
            "check failed: the backend wrote {} frame(s); nothing was played",
            wav.frames
        );
    }

    // The two peaks, as bytes: +8000 is `0x1F40` and -8000 is `0xE0C0`, both
    // little-endian.  A resample may land the peaks one step inside, so the
    // counts are a run of the wave rather than an exact sample count.
    let left: Vec<i16> = wav
        .samples
        .as_chunks::<4>()
        .0
        .iter()
        .map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
        .collect();
    let positive = left.iter().filter(|sample| **sample > 1000).count();
    let negative = left.iter().filter(|sample| **sample < -1000).count();
    if positive < 100 || negative < 100 {
        bail!(
            "check failed: the tone's peaks are +{positive} -{negative}; the wave \
             is not in the file"
        );
    }

    // The frequency, from the wave's own sign changes.  Transitions are counted
    // only between samples that carry the wave, so a stretch of silence between
    // the burst and the ring's next lap is skipped rather than read as a sign
    // change of its own.
    let mut transitions = Vec::new();
    let mut previous = 0i8;
    for (index, sample) in left.iter().enumerate() {
        let sign = if *sample > 1000 {
            1i8
        } else if *sample < -1000 {
            -1i8
        } else {
            continue;
        };
        if previous != 0 && sign != previous {
            transitions.push(index);
        }
        previous = sign;
    }
    if transitions.len() < 16 {
        bail!(
            "check failed: only {} transition(s) in the wave; nothing to measure",
            transitions.len()
        );
    }

    // The median half-period, then the mean of the intervals near it: the
    // median discards the one-off gaps a ring lap leaves behind, and the mean
    // of what is left is better than the one frame a single interval can be
    // off by.
    let mut intervals: Vec<usize> = transitions
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    intervals.sort_unstable();
    let median = intervals[intervals.len() / 2];
    let slack = std::cmp::max(1, median / 10);
    let kept: Vec<usize> = intervals
        .iter()
        .copied()
        .filter(|interval| interval.abs_diff(median) <= slack)
        .collect();
    let half_period = kept.iter().sum::<usize>() as f64 / kept.len() as f64;
    let measured = wav.rate as f64 / (2.0 * half_period);
    if (measured - TONE_HZ).abs() > TONE_HZ * TONE_TOLERANCE {
        bail!(
            "check failed: the tone is {measured:.1} Hz, not the {TONE_HZ:.0} Hz \
             the boot asked for (half-period {half_period:.2} frames at {} Hz)",
            wav.rate
        );
    }
    println!(
        "check passed: {machine} played {} frame(s) at {} Hz, tone {measured:.1} Hz \
         (asked for {TONE_HZ:.0}), {positive} positive and {negative} negative peaks",
        wav.frames, wav.rate
    );
    Ok(())
}

/// A WAV file this tool can read: its rate, its shape and its sample bytes.
struct Wav {
    rate: u32,
    channels: u16,
    bits: u16,
    frames: usize,
    samples: Vec<u8>,
}

/// Read a canonical RIFF/WAVE file, and answer its format and its samples.
///
/// The chunks are walked rather than assumed to be at fixed offsets: QEMU's
/// backend writes `fmt ` then `data`, and a reader that trusted the order would
/// be right today and wrong after an emulator update.  A chunk this tool does
/// not know is skipped by its length, which is what the format's own structure
/// is for.  The samples are the `data` chunk, and `frames` is derived from the
/// format rather than from the chunk's length, so a truncated write is visible
/// as a short frame count instead of a panic.
fn parse_wav(bytes: &[u8]) -> Option<Wav> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut samples = Vec::new();
    let mut at = 12usize;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let length =
            u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
                as usize;
        let body_at = at + 8;
        if body_at + length > bytes.len() {
            // A chunk that runs past the file: truncated, and a partial `data`
            // is still worth reading, which is why the loop clamps rather than
            // refuses.
            if id == b"data" {
                samples.extend_from_slice(&bytes[body_at..]);
            }
            break;
        }
        match id {
            b"fmt " if length >= 16 => {
                let body = &bytes[body_at..body_at + length];
                channels = u16::from_le_bytes([body[2], body[3]]);
                rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
                bits = u16::from_le_bytes([body[14], body[15]]);
            }
            b"data" => samples.extend_from_slice(&bytes[body_at..body_at + length]),
            _ => {}
        }
        // Chunks are word-aligned, so an odd length has a pad byte after it.
        at = body_at + length + (length & 1);
    }
    if rate == 0 || channels == 0 || bits == 0 {
        return None;
    }
    let frame_bytes = usize::from(channels) * usize::from(bits / 8);
    let frames = samples.len() / frame_bytes;
    Some(Wav {
        rate,
        channels,
        bits,
        frames,
        samples,
    })
}

/// Read a binary PPM's header, and answer its size and its pixels.
///
/// `P6`, then the width, the height and the maximum value, each separated by
/// whitespace, then three bytes a pixel.  QEMU's `screendump` writes exactly
/// that and nothing more, which is why a parser this small is enough.
fn parse_ppm(bytes: &[u8]) -> Option<(usize, usize, &[u8])> {
    let magic_end = bytes.iter().position(|byte| *byte == b'\n')?;
    if &bytes[..magic_end] != b"P6" {
        return None;
    }
    let mut at = magic_end + 1;
    let mut fields = [0usize; 3];
    for field in fields.iter_mut() {
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at == start {
            return None;
        }
        *field = core::str::from_utf8(&bytes[start..at]).ok()?.parse().ok()?;
        // Exactly one whitespace byte separates a field from what follows, and
        // after the third it separates the header from the pixels.  A loop that
        // skipped a **run** of whitespace would eat the first pixel byte when
        // that byte happened to be one, and this band's first byte is a space:
        // `0x20` is the red channel of `0x2080e0`.  Measured, the first version
        // of this parser read a correct screendump and called it unreadable.
        if at >= bytes.len() || !bytes[at].is_ascii_whitespace() {
            return None;
        }
        at += 1;
    }
    let (width, height, maximum) = (fields[0], fields[1], fields[2]);
    if maximum != 255 || width == 0 || height == 0 {
        return None;
    }
    let pixels = bytes.get(at..)?;
    if pixels.len() < width * height * 3 {
        return None;
    }
    Some((width, height, pixels))
}
