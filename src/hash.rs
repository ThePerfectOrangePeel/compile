//! A tiny streaming checksum tuned for speed, not for cryptography.
//!
//! [`FastHasher`] mixes 64-bit little-endian words with a rotate-xor-multiply
//! step in the spirit of the FxHash family, then finishes with a splitmix64
//! avalanche so short inputs do not collide trivially. It is deterministic
//! across platforms and across any chunking of the input.

const SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Streaming 64-bit checksum.
///
/// Not cryptographic: do not use it where an attacker could craft collisions.
#[derive(Clone, Debug)]
pub struct FastHasher {
    state: u64,
    buf: [u8; 8],
    buf_len: usize,
}

impl FastHasher {
    /// Create a hasher with the default seed.
    pub const fn new() -> Self {
        Self {
            state: SEED,
            buf: [0; 8],
            buf_len: 0,
        }
    }

    #[inline]
    fn mix(&mut self, word: u64) {
        self.state = (self.state.rotate_left(5) ^ word).wrapping_mul(SEED);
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
    }

    /// Absorb bytes. Any chunking yields the same digest.
    pub fn write(&mut self, mut bytes: &[u8]) {
        if self.buf_len > 0 {
            let take = (8 - self.buf_len).min(bytes.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&bytes[..take]);
            self.buf_len += take;
            bytes = &bytes[take..];
            if self.buf_len == 8 {
                self.mix(u64::from_le_bytes(self.buf));
                self.buf_len = 0;
            }
        }

        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_le_bytes(chunk.try_into().expect("8-byte chunk"));
            self.mix(word);
        }

        let rest = chunks.remainder();
        if !rest.is_empty() {
            self.buf[..rest.len()].copy_from_slice(rest);
            self.buf_len = rest.len();
        }
    }

    /// Finalize the digest without consuming the hasher.
    pub fn finish(&self) -> u64 {
        let mut state = self.state;
        if self.buf_len > 0 {
            // The length marker lives in bits the data cannot reach, so a
            // trailing zero byte is distinguishable from no byte at all.
            let mut tail = [0u8; 8];
            tail[..self.buf_len].copy_from_slice(&self.buf[..self.buf_len]);
            let word = u64::from_le_bytes(tail) ^ ((self.buf_len as u64) << 59);
            state = (state.rotate_left(5) ^ word).wrapping_mul(SEED);
        }
        // splitmix64 finalizer.
        state ^= state >> 30;
        state = state.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        state ^= state >> 27;
        state = state.wrapping_mul(0x94d0_49bb_1331_11eb);
        state ^= state >> 31;
        state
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
