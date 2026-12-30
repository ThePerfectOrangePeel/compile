//! Streaming byte statistics: the template's hot path.
//!
//! [`Accumulator::update`] classifies 64 bytes at a time with SWAR
//! ("SIMD within a register") arithmetic, so the per-byte cost stays tiny
//! without `unsafe` and without architecture-specific intrinsics. Hashing is
//! fused into the same word loop: each 8-byte word is loaded once and fed to
//! both the classifiers and [`FastHasher`]. The result is identical to the
//! byte-by-byte reference in the tests: split the input into any chunks you
//! like and the totals do not change.

use crate::hash::{FastHasher, CHECKSUM_SEGMENT_SIZE};

/// Bytes processed per SWAR block.
const BLOCK_SIZE: usize = 64;

/// `\n` repeated across one 64-bit word.
const NEWLINE_WORD: u64 = 0x0a0a_0a0a_0a0a_0a0a;

/// The whitespace class, matching [`u8::is_ascii_whitespace`]: space, `\t`,
/// `\n`, form feed and `\r`.
#[inline]
const fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0c | b'\r')
}

/// Lookup table for the scalar tail.
const WHITESPACE: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = is_whitespace(i as u8);
        i += 1;
    }
    table
};

/// Scan `bytes` one at a time, updating the running totals.
#[inline]
fn scan_scalar(lines: &mut u64, words: &mut u64, in_word: &mut bool, bytes: &[u8]) {
    for &byte in bytes {
        let ws = WHITESPACE[usize::from(byte)];
        if ws {
            *in_word = false;
        } else if !*in_word {
            *in_word = true;
            *words += 1;
        }
        if byte == b'\n' {
            *lines += 1;
        }
    }
}

/// High bit of each byte in `word` that is zero. Exact: no false positives.
#[inline]
const fn zero_byte_mask(word: u64) -> u64 {
    const LOW7: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    !(((word & LOW7).wrapping_add(LOW7)) | word | LOW7) & HIGH
}

/// High bit of each byte in `word` that is ASCII whitespace.
#[inline]
const fn whitespace_mask(word: u64) -> u64 {
    zero_byte_mask(word ^ 0x2020_2020_2020_2020)
        | zero_byte_mask(word ^ 0x0909_0909_0909_0909)
        | zero_byte_mask(word ^ 0x0a0a_0a0a_0a0a_0a0a)
        | zero_byte_mask(word ^ 0x0c0c_0c0c_0c0c_0c0c)
        | zero_byte_mask(word ^ 0x0d0d_0d0d_0d0d_0d0d)
}

/// Gather the high bits of the eight bytes of `mask` into the low eight bits.
///
/// `mask` must have all other bits clear (which every `*_mask` function
/// guarantees). The multiply moves bit `7 + 8*i` into bit `56 + i`; terms
/// that would overflow past bit 63 are discarded.
#[inline]
const fn gather_high_bits(mask: u64) -> u8 {
    const MAGIC: u64 = 0x0102_0408_1020_4080;
    ((mask >> 7).wrapping_mul(MAGIC) >> 56) as u8
}

/// The final, immutable result of an [`Accumulator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Total bytes seen.
    pub bytes: u64,
    /// Total `\n` bytes seen.
    pub lines: u64,
    /// Runs of non-whitespace bytes.
    pub words: u64,
    /// Streaming non-cryptographic checksum of all bytes.
    pub checksum: u64,
}

/// Running totals for one or more byte streams.
#[derive(Clone, Debug)]
pub struct Accumulator {
    bytes: u64,
    lines: u64,
    words: u64,
    in_word: bool,
    first_non_ws: bool,
    hasher: FastHasher,
}

impl Accumulator {
    /// Create an empty accumulator.
    pub const fn new() -> Self {
        Self {
            bytes: 0,
            lines: 0,
            words: 0,
            in_word: false,
            first_non_ws: false,
            hasher: FastHasher::new(),
        }
    }

    /// Create an accumulator for a stream that starts at `byte_offset` in the
    /// data absorbed elsewhere.
    ///
    /// `byte_offset` must be a multiple of [`CHECKSUM_SEGMENT_SIZE`]; it
    /// selects the checksum segment the stream starts in, which is what makes
    /// partial accumulators mergeable via [`Accumulator::merge`].
    pub fn new_at(byte_offset: u64) -> Self {
        assert!(
            byte_offset % CHECKSUM_SEGMENT_SIZE as u64 == 0,
            "byte_offset must be a multiple of the checksum segment size"
        );
        Self {
            bytes: 0,
            lines: 0,
            words: 0,
            in_word: false,
            first_non_ws: false,
            hasher: FastHasher::new_at(byte_offset),
        }
    }

    /// Total bytes absorbed so far.
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Absorb one chunk of bytes.
    ///
    /// Chunk boundaries never change the result: the same byte stream yields
    /// the same totals regardless of how it is split. Scanning and hashing
    /// share one pass: every 8-byte word is loaded once and fed to both.
    pub fn update(&mut self, chunk: &[u8]) {
        if self.bytes == 0 {
            if let Some(&first) = chunk.first() {
                self.first_non_ws = !WHITESPACE[usize::from(first)];
            }
        }
        self.bytes += chunk.len() as u64;

        let mut lines = 0u64;
        let mut words = 0u64;
        let mut in_word = self.in_word;
        let mut rest = chunk;

        // Finish the hash word carried over from the previous chunk first.
        // Those few bytes (at most seven) go through the scalar scan as well,
        // so everything after them is 8-byte aligned for both scan and hash.
        let pending = self.hasher.pending_len();
        if pending != 0 {
            let take = (8 - pending).min(rest.len());
            self.hasher.write(&rest[..take]);
            scan_scalar(&mut lines, &mut words, &mut in_word, &rest[..take]);
            rest = &rest[take..];
        }

        let mut blocks = rest.chunks_exact(BLOCK_SIZE);
        for block in &mut blocks {
            // One u64 whitespace mask covering all 64 bytes; bit i belongs to
            // byte i of the block.
            let mut ws_mask = 0u64;
            for (i, word) in block.chunks_exact(8).enumerate() {
                let word = u64::from_le_bytes(word.try_into().expect("8-byte word"));
                self.hasher.mix_word(word);
                ws_mask |= u64::from(gather_high_bits(whitespace_mask(word))) << (i * 8);
                lines += u64::from(zero_byte_mask(word ^ NEWLINE_WORD).count_ones());
            }

            // A word starts where a non-whitespace byte follows a whitespace
            // byte (or the start of the stream).
            let non_ws = !ws_mask;
            let prev = (non_ws << 1) | u64::from(in_word);
            words += u64::from((non_ws & !prev).count_ones());
            in_word = (non_ws >> 63) != 0;
        }

        // Full words left after the last whole block get the same fused
        // treatment on an 8-bit mask.
        let mut word_iter = blocks.remainder().chunks_exact(8);
        for word in &mut word_iter {
            let word = u64::from_le_bytes(word.try_into().expect("8-byte word"));
            self.hasher.mix_word(word);
            let ws = u64::from(gather_high_bits(whitespace_mask(word)));
            let non_ws = !ws & 0xFF;
            let prev = ((non_ws << 1) | u64::from(in_word)) & 0xFF;
            words += u64::from((non_ws & !prev).count_ones());
            in_word = (non_ws >> 7) != 0;
            lines += u64::from(zero_byte_mask(word ^ NEWLINE_WORD).count_ones());
        }
        let tail = word_iter.remainder();

        // Final short tail: scalar scan and buffered inside the hasher for the
        // next chunk (or finish()).
        if !tail.is_empty() {
            scan_scalar(&mut lines, &mut words, &mut in_word, tail);
            self.hasher.write(tail);
        }

        self.lines += lines;
        self.words += words;
        self.in_word = in_word;
    }

    /// Merge `other` into `self`, treating `other`'s bytes as continuing
    /// directly after the bytes already absorbed by `self`.
    ///
    /// `self` must end on a checksum segment boundary (its byte count is a
    /// multiple of [`CHECKSUM_SEGMENT_SIZE`]) and `other` must have been
    /// created with [`Accumulator::new_at`] at that offset. Word counts and
    /// the checksum are corrected across the seam, so the merged totals equal
    /// a single sequential scan of the concatenation.
    pub fn merge(&mut self, other: &Self) {
        if other.bytes == 0 {
            return;
        }
        debug_assert_eq!(
            self.bytes % CHECKSUM_SEGMENT_SIZE as u64,
            0,
            "merge needs a checksum segment boundary"
        );
        if self.bytes == 0 {
            self.first_non_ws = other.first_non_ws;
        } else if self.in_word && other.first_non_ws {
            // `other` counted a word start at its first byte that is really a
            // continuation of the word `self` ended in.
            self.words -= 1;
        }
        self.bytes += other.bytes;
        self.lines += other.lines;
        self.words += other.words;
        self.in_word = other.in_word;
        self.hasher.merge(&other.hasher);
    }

    /// Finish the accumulator and return the totals.
    pub fn finish(self) -> Stats {
        Stats {
            bytes: self.bytes,
            lines: self.lines,
            words: self.words,
            checksum: self.hasher.finish(),
        }
    }
}

impl Default for Accumulator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Straightforward byte-by-byte reference implementation.
    fn reference(chunk: &[u8]) -> (u64, u64, u64) {
        let mut lines = 0u64;
        let mut words = 0u64;
        let mut in_word = false;
        for &byte in chunk {
            if byte.is_ascii_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
            if byte == b'\n' {
                lines += 1;
            }
        }
        (chunk.len() as u64, lines, words)
    }

    fn scan(data: &[u8], chunk_size: usize) -> Stats {
        let mut acc = Accumulator::new();
        for chunk in data.chunks(chunk_size.max(1)) {
            acc.update(chunk);
        }
        acc.finish()
    }

    #[test]
    fn counts_a_simple_text() {
        let data = b"hello world\nfoo bar baz\n";
        let stats = scan(data, 1024);
        assert_eq!((stats.bytes, stats.lines, stats.words), (24, 2, 5));
    }

    #[test]
    fn empty_input_is_all_zero() {
        let stats = scan(b"", 16);
        assert_eq!((stats.bytes, stats.lines, stats.words), (0, 0, 0));
        assert_eq!(stats.checksum, FastHasher::new().finish());
    }

    #[test]
    fn every_single_byte_is_classified_like_the_reference() {
        for byte in 0u8..=255 {
            let data = [byte];
            let stats = scan(&data, 1);
            let (bytes, lines, words) = reference(&data);
            assert_eq!(
                (stats.bytes, stats.lines, stats.words),
                (bytes, lines, words),
                "byte {byte}"
            );
        }
    }

    #[test]
    fn whitespace_variants() {
        let stats = scan(b"a\tb\r\nc  d\x0ce", 64);
        assert_eq!((stats.lines, stats.words), (1, 5));
    }

    #[test]
    fn chunk_boundaries_never_change_the_result() {
        let data: Vec<u8> = (0..3000u32)
            .map(|i| match i % 7 {
                0 => b'\n',
                1 => b' ',
                2 => b'\t',
                _ => b'a' + (i % 26) as u8,
            })
            .collect();
        let whole = scan(&data, data.len());
        for chunk_size in [1, 2, 3, 7, 8, 63, 64, 65, 127, 128, 999] {
            assert_eq!(scan(&data, chunk_size), whole, "chunk size {chunk_size}");
        }
    }

    #[test]
    fn merged_accumulators_match_a_sequential_scan() {
        let data: Vec<u8> = (0..(CHECKSUM_SEGMENT_SIZE * 2 + 17) as u32)
            .map(|i| match i % 11 {
                0 => b'\n',
                1 => b' ',
                _ => b'a' + (i % 26) as u8,
            })
            .collect();
        let whole = scan(&data, 777);

        let split = CHECKSUM_SEGMENT_SIZE;
        let mut first = Accumulator::new();
        first.update(&data[..split]);
        let mut second = Accumulator::new_at(split as u64);
        second.update(&data[split..]);
        first.merge(&second);
        assert_eq!(first.finish(), whole);
    }

    #[test]
    fn merge_corrects_word_counts_at_the_seam() {
        let mut data = vec![b'a'; CHECKSUM_SEGMENT_SIZE + 8];

        // A word running straight through the seam is counted once.
        let whole = scan(&data, 333);
        let mut first = Accumulator::new();
        first.update(&data[..CHECKSUM_SEGMENT_SIZE]);
        let mut second = Accumulator::new_at(CHECKSUM_SEGMENT_SIZE as u64);
        second.update(&data[CHECKSUM_SEGMENT_SIZE..]);
        first.merge(&second);
        assert_eq!(first.finish(), whole);

        // Whitespace on both sides of the seam needs no correction either.
        data[CHECKSUM_SEGMENT_SIZE - 1] = b' ';
        data[CHECKSUM_SEGMENT_SIZE] = b' ';
        let whole = scan(&data, 111);
        let mut first = Accumulator::new();
        first.update(&data[..CHECKSUM_SEGMENT_SIZE]);
        let mut second = Accumulator::new_at(CHECKSUM_SEGMENT_SIZE as u64);
        second.update(&data[CHECKSUM_SEGMENT_SIZE..]);
        first.merge(&second);
        assert_eq!(first.finish(), whole);
    }

    /// Small deterministic PRNG so the differential test needs no dependency.
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[test]
    fn differential_against_the_reference_on_random_input() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let alphabet = b"ab \t\n\r\x0cxyz";
        for round in 0..200 {
            let len = (next(&mut state) % 400) as usize;
            let data: Vec<u8> = (0..len)
                .map(|_| alphabet[(next(&mut state) as usize) % alphabet.len()])
                .collect();
            let chunk_size = 1 + (next(&mut state) as usize) % 90;

            let mut acc = Accumulator::new();
            for chunk in data.chunks(chunk_size) {
                acc.update(chunk);
            }
            let stats = acc.finish();
            let (bytes, lines, words) = reference(&data);
            assert_eq!(
                (stats.bytes, stats.lines, stats.words),
                (bytes, lines, words),
                "round {round}"
            );
        }
    }
}
