//! Random bytes, ported from `libraries/fc/src/crypto/rand.cpp`.
//!
//! The C++ calls OpenSSL's `RAND_bytes`. Rattle has no RNG in its standard
//! library, so the OS source on the supported target (Linux) is
//! `/dev/urandom`. A deterministic generator is provided for tests and for
//! reproducible fixtures; it is never suitable for keys.

use std::fs::File;
use std::io::{self, Read};

/// Fill a buffer from the operating system's random source.
pub fn rand_bytes(len: usize) -> io::Result<Vec<u8>> {
    let mut out = vec![0u8; len];
    let mut source = File::open("/dev/urandom")?;
    source.read_exact(&mut out)?;
    Ok(out)
}

/// A random `u32`.
pub fn rand_u32() -> io::Result<u32> {
    let bytes = rand_bytes(4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// A random `u64`.
pub fn rand_u64() -> io::Result<u64> {
    let bytes = rand_bytes(8)?;
    let mut array = [0u8; 8];
    array.copy_from_slice(&bytes);
    Ok(u64::from_le_bytes(array))
}

/// A deterministic 64-bit linear congruential generator.
///
/// This is the `rand()`-style source used by tests and by code that needs
/// reproducibility. It has no cryptographic strength.
#[derive(Clone, Debug)]
pub struct Lcg64 {
    state: u64,
}

impl Lcg64 {
    /// Numerical Recipes' multiplier and increment.
    const A: u64 = 6364136223846793005;
    const C: u64 = 1442695040888963407;

    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_mul(Self::A).wrapping_add(Self::C);
        self.state
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Fill `out` byte by byte.
    pub fn fill(&mut self, out: &mut [u8]) {
        for slot in out.iter_mut() {
            *slot = self.next_u64() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_random_has_the_requested_length() {
        assert_eq!(rand_bytes(0).unwrap().len(), 0);
        assert_eq!(rand_bytes(1).unwrap().len(), 1);
        assert_eq!(rand_bytes(64).unwrap().len(), 64);
        let _ = rand_u32().unwrap();
        let _ = rand_u64().unwrap();
    }

    #[test]
    fn lcg_is_deterministic() {
        let mut a = Lcg64::new(42);
        let mut b = Lcg64::new(42);
        let mut i = 0;
        while i < 100 {
            assert_eq!(a.next_u64(), b.next_u64());
            i += 1;
        }
        let mut c = Lcg64::new(43);
        assert_ne!(Lcg64::new(42).next_u64(), c.next_u64());
    }

    #[test]
    fn lcg_fills_buffers() {
        let mut rng = Lcg64::new(7);
        let mut buffer = [0u8; 32];
        rng.fill(&mut buffer);
        assert!(buffer.iter().any(|&b| b != 0));
        let mut again = [0u8; 32];
        Lcg64::new(7).fill(&mut again);
        assert_eq!(buffer, again);
    }
}
