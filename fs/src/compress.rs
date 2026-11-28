//! fs/src/compress.rs
//!
//! The block decompressors more than one filesystem needs.
//!
//! ## Why this is shared rather than copied
//!
//! LZ4 is the compression two of this tree's readers meet: SquashFS names it as
//! one of its four algorithms, and EROFS uses it for every compressed inode it
//! writes unless told otherwise.  A copy in each driver would be two decoders
//! of one format, and the second is the one that stops being fixed -- which is
//! the argument `scripts/layering.txt` makes for `ipc` and `paging` in the
//! other direction: an algorithm two crates need belongs in one place, and
//! this module is the one place `fs` has.
//!
//! It is not a layer-0 crate because only this crate reads it.  When a second
//! crate names it, the move is a crate of its own at layer 0, which is where
//! `layering.txt` files a pure algorithm.

use alloc::vec::Vec;

use abi::Error;

/// Decompress an LZ4-compressed block into `out`. Returns the number of
/// uncompressed bytes written.
///
/// This implements a minimal LZ4 block decoder supporting the standard
/// LZ4 block format (literals + match copy-back).
pub fn lz4_decompress(input: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let mut src = 0;
    let mut dst = 0;
    let out_len = out.len();

    loop {
        if src >= input.len() {
            break;
        }

        // Read token: upper 4 bits = literal length, lower 4 bits = match
        // length.
        let token = input[src];
        src += 1;

        let mut literal_len = (token >> 4) as usize;
        let mut match_len = (token & 0x0F) as usize;

        // Read additional literal length bytes.
        if literal_len == 15 {
            while src < input.len() {
                let b = input[src] as usize;
                src += 1;
                literal_len += b;
                if b != 255 {
                    break;
                }
            }
        }

        // Copy literals.
        if literal_len > 0 {
            if src + literal_len > input.len() || dst + literal_len > out_len {
                // Truncated or overflow, stop gracefully.
                return Ok(dst);
            }
            out[dst..dst + literal_len].copy_from_slice(&input[src..src + literal_len]);
            src += literal_len;
            dst += literal_len;
        }

        // Check for end of block (last sequence has no match).
        if src >= input.len() {
            break;
        }

        // Read match offset (little-endian u16).
        if src + 2 > input.len() {
            break;
        }
        let offset = u16::from_le_bytes([input[src], input[src + 1]]) as usize;
        src += 2;

        if offset == 0 {
            return Err(Error::InvalidArgument); // invalid offset
        }

        // Read additional match length bytes.
        if match_len == 15 {
            while src < input.len() {
                let b = input[src] as usize;
                src += 1;
                match_len += b;
                if b != 255 {
                    break;
                }
            }
        }
        match_len += 4; // base match length is 4 (minimum match size)

        // Copy match: overlapping region, copy byte-by-byte.
        for i in 0..match_len {
            if dst + i >= out_len {
                break;
            }
            if offset > dst + i {
                return Err(Error::InvalidArgument);
            }
            let b = out[dst + i - offset];
            out[dst + i] = b;
        }
        dst += match_len.min(out_len.saturating_sub(dst));
    }

    Ok(dst)
}

/// Decompress an LZ4 block into a freshly allocated buffer of `capacity`.
///
/// The caller knows the uncompressed size from the format's own metadata, and
/// every caller in this tree does; this is the shape that keeps `v` out of the
/// call sites.
pub fn lz4_decompress_to_vec(input: &[u8], capacity: usize) -> Result<Vec<u8>, Error> {
    let mut out = alloc::vec![0u8; capacity];
    let written = lz4_decompress(input, &mut out)?;
    out.truncate(written);
    Ok(out)
}

/// Decompress a raw DEFLATE (RFC 1951) stream into a fresh buffer.
///
/// EROFS writes a raw stream, not the zlib wrapper SquashFS's gzip blocks
/// carry, so this calls `inflate` rather than `inflate_zlib`.  The caller
/// knows the pack's decompressed size from the format's own index.
pub fn deflate_decompress_to_vec(input: &[u8], capacity: usize) -> Result<Vec<u8>, Error> {
    let mut out = alloc::vec![0u8; capacity];
    let written = inflate::inflate(input, &mut out).map_err(|_| Error::InvalidArgument)?;
    out.truncate(written);
    Ok(out)
}
