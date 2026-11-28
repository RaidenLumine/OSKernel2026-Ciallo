//! libs/inflate/src/lib.rs
//!
//! DEFLATE decompression, RFC 1951, and the zlib wrapper RFC 1950 puts over
//! it.  The decoder is a value: it names no crate of this tree, not even
//! `alloc`, because its output buffer is the caller's -- the callers here
//! know the uncompressed length before they start, and the sliding window a
//! back-reference reaches into is the output itself.
//!
//! The shape is the format's own: bits arrive least-significant first, a
//! block is one of three kinds -- stored, the fixed Huffman table, or a
//! table carried in the block's own header -- and the compressed stream is
//! literals and back-references into the bytes already written.  The tables
//! are canonical, which is what makes them decodable from their code lengths
//! alone; the walk is one bit at a time against each length's first code,
//! which is the form the specification states, and a decoder whose
//! correctness is one read away from its document is the decoder this tree
//! wants.
//!
//! SquashFS's gzip blocks are zlib streams -- measured on a volume
//! `mksquashfs -comp gzip` wrote, a metadata block's first two bytes are
//! `78 da`, the RFC 1950 header -- so [`inflate_zlib`] is the entry the
//! filesystem calls, and it checks the wrapper's Adler-32 against the bytes
//! it produced rather than trusting the stream to have carried them
//! honestly.

#![no_std]
#![forbid(unsafe_code)]

mod deflate;

pub use deflate::InflateError;
pub use deflate::inflate;
pub use deflate::inflate_zlib;

#[cfg(test)]
mod tests;
