//! Decoding of one block of `blocks/1` (§4): a pure function of the stored
//! bytes, bounded by the declared size, without I/O.
use crate::{Block, Codec, MAX_BLOCK_BYTES};
use anyhow::{anyhow, bail, ensure, Context, Result};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use std::{borrow::Cow, io::Read, panic};

/// The bytes of a block stored as `stored`: exactly `size` of them, or a
/// refusal. A `zstd` block is exactly one frame (RFC 8878) with no
/// dictionary, no checksum and a window of at most 16 MiB; decoding stops at
/// `size`, so a frame that would give more costs no more memory.
pub fn decode_block(codec: Codec, stored: &[u8], size: u64) -> Result<Cow<'_, [u8]>> {
    match codec {
        Codec::Raw => {
            ensure!(
                stored.len() as u64 == size,
                "a raw block must be stored as it is"
            );
            Ok(Cow::Borrowed(stored))
        }
        Codec::Zstd => {
            ensure!(
                (1..=MAX_BLOCK_BYTES).contains(&size),
                "a zstd block must be 1..={MAX_BLOCK_BYTES} bytes"
            );
            check_frame_header(stored, size)?;
            // The decoder is foreign code fed with foreign bytes: a panic in
            // it is a refusal of the block, not the end of the process.
            panic::catch_unwind(|| inflate(stored, size as usize))
                .unwrap_or_else(|_| bail!("the zstd decoder failed"))
                .map(Cow::Owned)
        }
    }
}

impl Block {
    /// The bytes of this block from its bytes in the pack, checked against
    /// `stored`, `size` and `blake3`.
    pub fn decode<'a>(&self, stored: &'a [u8]) -> Result<Cow<'a, [u8]>> {
        ensure!(
            stored.len() as u64 == self.stored,
            "block is not of its stored size"
        );
        let bytes = decode_block(self.codec, stored, self.size)?;
        ensure!(
            blake3::hash(&bytes).as_bytes() == &self.blake3,
            "block does not match its BLAKE3"
        );
        Ok(bytes)
    }
}

/// The frame header (RFC 8878 §3.1.1.1), read before the decoder allocates
/// anything: the zstd magic, no reserved bit, no `Dictionary_ID` field, no
/// `Content_Checksum`, a window within the limit and, when the frame states
/// its content size, exactly `size`.
fn check_frame_header(stored: &[u8], size: u64) -> Result<()> {
    const MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
    let short = || anyhow!("zstd frame header is cut short");
    ensure!(
        stored.get(..4).with_context(short)? == MAGIC,
        "a zstd block must start with a zstd frame"
    );
    let descriptor = *stored.get(4).with_context(short)?;
    ensure!(descriptor & 0x08 == 0, "zstd frame has the reserved bit");
    ensure!(descriptor & 0x04 == 0, "zstd frame has a checksum");
    ensure!(descriptor & 0x03 == 0, "zstd frame names a dictionary");
    let single_segment = descriptor & 0x20 != 0;
    let mut at = 5;
    if !single_segment {
        let window = *stored.get(at).with_context(short)?;
        at += 1;
        let base = 1u64 << (10 + (window >> 3));
        ensure!(
            base + base / 8 * u64::from(window & 7) <= MAX_BLOCK_BYTES,
            "zstd window is bigger than {MAX_BLOCK_BYTES} bytes"
        );
    }
    let field = match descriptor >> 6 {
        0 => usize::from(single_segment),
        1 => 2,
        2 => 4,
        _ => 8,
    };
    if field > 0 {
        let bytes = stored.get(at..at + field).with_context(short)?;
        let mut declared = [0u8; 8];
        declared[..field].copy_from_slice(bytes);
        // A two-byte field counts from 256.
        let declared = u64::from_le_bytes(declared) + if field == 2 { 256 } else { 0 };
        ensure!(declared == size, "zstd frame declares another size");
    }
    Ok(())
}

/// Decodes the one frame of `stored` into exactly `size` bytes, one zstd
/// block (at most 128 KiB) at a time: output beyond `size`, a frame that ends
/// early and bytes after the frame are refusals.
fn inflate(stored: &[u8], size: usize) -> Result<Vec<u8>> {
    let broken = |error: &dyn std::fmt::Display| anyhow!("broken zstd frame: {error}");
    let mut source = stored;
    let mut decoder = FrameDecoder::new();
    decoder.set_max_window_size(MAX_BLOCK_BYTES);
    decoder.reset(&mut source).map_err(|e| broken(&e))?;
    let mut bytes = vec![0u8; size];
    let mut filled = 0;
    loop {
        let finished = decoder
            .decode_blocks(&mut source, BlockDecodingStrategy::UptoBlocks(1))
            .map_err(|e| broken(&e))?;
        while filled < size {
            match decoder.read(&mut bytes[filled..]).map_err(|e| broken(&e))? {
                0 => break,
                count => filled += count,
            }
        }
        ensure!(
            decoder.can_collect() == 0,
            "zstd frame is longer than the block"
        );
        if finished {
            break;
        }
    }
    ensure!(filled == size, "zstd frame is shorter than the block");
    ensure!(source.is_empty(), "bytes after the zstd frame");
    Ok(bytes)
}
