//! A tiny streaming checksum tuned for speed, not for cryptography.
//!
//! [`FastHasher`] mixes 64-bit little-endian words with a rotate-xor-multiply
//! step in the spirit of the FxHash family. The stream is cut into fixed-size
//! segments of [`CHECKSUM_SEGMENT_SIZE`] bytes; each segment's state is
//! weighted by its index, summed, and the sum goes through a splitmix64
//! avalanche so short inputs do not collide trivially. Because segment
//! boundaries depend only on the byte offset from the start of the stream, a
//! hasher positioned at a segment boundary with [`FastHasher::new_at`] can be
//! merged into the hasher before it and the digest is identical to hashing
//! the whole stream in one piece, however it was chunked or threaded.

/// Bytes per checksum segment.
///
/// Segment boundaries depend only on the byte offset from the start of the
/// stream, never on how the input is chunked or how many threads scan it.
pub const CHECKSUM_SEGMENT_SIZE: usize = 16 * 1024;

const SEED: u64 = 0x517c_c1b7_2722_0a95;
const SUM_SEED: u64 = 0x243f_6a88_85a3_08d3;
const GOLDEN: u64 = 0x9e37_79b9_7f4a_7c15;

/// splitmix64 finalizer.
#[inline]
const fn avalanche(mut state: u64) -> u64 {
    state ^= state >> 30;
    state = state.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    state ^= state >> 27;
    state = state.wrapping_mul(0x94d0_49bb_1331_11eb);
    state ^= state >> 31;
    state
}

/// Streaming 64-bit checksum.
///
/// Not cryptographic: do not use it where an attacker could craft collisions.
#[derive(Clone, Debug)]
pub struct FastHasher {
    state: u64,
    sum: u64,
    segment: u64,
    segment_bytes: usize,
    buf: [u8; 8],
    buf_len: usize,
}

impl FastHasher {
    /// Create a hasher at the start of the stream.
    pub const fn new() -> Self {
        Self {
            state: SEED,
            sum: 0,
            segment: 0,
            segment_bytes: 0,
            buf: [0; 8],
            buf_len: 0,
        }
    }

    /// Create a hasher positioned at `byte_offset` in the stream it continues.
    ///
    /// `byte_offset` must be a multiple of [`CHECKSUM_SEGMENT_SIZE`], so the
    /// byte at that offset starts a new checksum segment.
    pub const fn new_at(byte_offset: u64) -> Self {
        debug_assert!(byte_offset % CHECKSUM_SEGMENT_SIZE as u64 == 0);
        Self {
            state: SEED,
            sum: 0,
            segment: byte_offset / CHECKSUM_SEGMENT_SIZE as u64,
            segment_bytes: 0,
            buf: [0; 8],
            buf_len: 0,
        }
    }

    #[inline]
    fn mix(&mut self, word: u64) {
        self.state = (self.state.rotate_left(5) ^ word).wrapping_mul(SEED);
    }

    /// Fold the completed segment into the running sum and start the next one.
    #[inline]
    fn fold_segment(&mut self) {
        let weighted = avalanche(self.state ^ self.segment.wrapping_mul(GOLDEN));
        self.sum = self.sum.wrapping_add(weighted);
        self.segment += 1;
        self.state = SEED;
        self.segment_bytes = 0;
    }

    /// Number of bytes buffered from the previous write (0 to 7).
    pub(crate) fn pending_len(&self) -> usize {
        self.buf_len
    }

    /// Mix one full 8-byte word given in little-endian byte order.
    ///
    /// Only valid while [`FastHasher::pending_len`] is zero, i.e. the bytes
    /// absorbed so far form a whole number of words.
    #[inline]
    pub(crate) fn mix_word(&mut self, word: u64) {
        debug_assert_eq!(self.buf_len, 0, "mix_word needs a word-aligned stream");
        self.mix(word);
        self.segment_bytes += 8;
        if self.segment_bytes == CHECKSUM_SEGMENT_SIZE {
            self.fold_segment();
        }
    }

    /// Merge `other` into `self`, with `other` continuing directly after the
    /// bytes `self` has already absorbed.
    ///
    /// `self` must end on a segment boundary (no open segment, no buffered
    /// bytes) and `other` must be positioned at that offset (see
    /// [`FastHasher::new_at`]).
    pub(crate) fn merge(&mut self, other: &Self) {
        debug_assert!(
            self.segment_bytes == 0 && self.buf_len == 0,
            "merge needs a completed segment"
        );
        self.sum = self.sum.wrapping_add(other.sum);
        self.state = other.state;
        self.segment = other.segment;
        self.segment_bytes = other.segment_bytes;
        self.buf = other.buf;
        self.buf_len = other.buf_len;
    }

    /// Absorb bytes. Any chunking yields the same digest.
    pub fn write(&mut self, mut bytes: &[u8]) {
        if self.buf_len > 0 {
            let take = (8 - self.buf_len).min(bytes.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&bytes[..take]);
            self.buf_len += take;
            bytes = &bytes[take..];
            if self.buf_len == 8 {
                let word = u64::from_le_bytes(self.buf);
                self.buf_len = 0;
                self.mix_word(word);
            }
        }

        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_le_bytes(chunk.try_into().expect("8-byte chunk"));
            self.mix_word(word);
        }

        let rest = chunks.remainder();
        if !rest.is_empty() {
            self.buf[..rest.len()].copy_from_slice(rest);
            self.buf_len = rest.len();
        }
    }

    /// Finalize the digest without consuming the hasher.
    pub fn finish(&self) -> u64 {
        let mut sum = self.sum;
        let mut state = self.state;
        if self.segment_bytes > 0 || self.buf_len > 0 {
            if self.buf_len > 0 {
                // The length marker lives in bits the data cannot reach, so a
                // trailing zero byte is distinguishable from no byte at all.
                let mut tail = [0u8; 8];
                tail[..self.buf_len].copy_from_slice(&self.buf[..self.buf_len]);
                let word = u64::from_le_bytes(tail) ^ ((self.buf_len as u64) << 59);
                state = (state.rotate_left(5) ^ word).wrapping_mul(SEED);
            }
            sum = sum.wrapping_add(avalanche(state ^ self.segment.wrapping_mul(GOLDEN)));
        }
        avalanche(sum.wrapping_add(SUM_SEED))
    }
}

impl Default for FastHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(data: &[u8]) -> u64 {
        let mut hasher = FastHasher::new();
        hasher.write(data);
        hasher.finish()
    }

    #[test]
    fn digest_is_independent_of_chunking() {
        let data: Vec<u8> = (0..200u32).map(|i| (i * 31 % 251) as u8).collect();
        let whole = digest(&data);
        for chunk_size in [1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 64] {
            let mut hasher = FastHasher::new();
            for chunk in data.chunks(chunk_size) {
                hasher.write(chunk);
            }
            assert_eq!(hasher.finish(), whole, "chunk size {chunk_size}");
        }
    }

    #[test]
    fn chunking_across_a_segment_boundary_is_invariant() {
        let data: Vec<u8> = (0..(CHECKSUM_SEGMENT_SIZE + 13) as u32)
            .map(|i| (i * 17 % 239) as u8)
            .collect();
        let whole = digest(&data);
        for chunk_size in [1, 7, 1000, 4096, CHECKSUM_SEGMENT_SIZE - 1] {
            let mut hasher = FastHasher::new();
            for chunk in data.chunks(chunk_size) {
                hasher.write(chunk);
            }
            assert_eq!(hasher.finish(), whole, "chunk size {chunk_size}");
        }
    }

    #[test]
    fn merge_at_a_segment_boundary_matches_streaming() {
        let data: Vec<u8> = (0..(CHECKSUM_SEGMENT_SIZE * 2 + 13) as u32)
            .map(|i| (i * 31 % 251) as u8)
            .collect();
        let mut whole = FastHasher::new();
        whole.write(&data);

        let split = CHECKSUM_SEGMENT_SIZE;
        let mut first = FastHasher::new();
        first.write(&data[..split]);
        let mut second = FastHasher::new_at(split as u64);
        second.write(&data[split..]);
        first.merge(&second);
        assert_eq!(first.finish(), whole.finish());
    }

    #[test]
    fn trailing_zeros_are_distinguished_from_absence() {
        assert_ne!(digest(b"a"), digest(b"a\0"));
        assert_ne!(digest(b"a\0"), digest(b"a\0\0"));
        assert_ne!(digest(b""), digest(b"\0"));
    }

    #[test]
    fn nearby_inputs_diffuse() {
        assert_ne!(digest(b"hello world"), digest(b"hello worle"));
        assert_ne!(digest(b"abcdefgh"), digest(b"abcdefgi"));
    }

    #[test]
    fn finish_does_not_consume_the_hasher() {
        let mut hasher = FastHasher::new();
        hasher.write(b"abc");
        let first = hasher.finish();
        hasher.write(b"def");
        assert_ne!(hasher.finish(), first);
    }
}
