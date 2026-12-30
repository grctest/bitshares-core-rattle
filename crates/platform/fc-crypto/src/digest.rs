//! `fc::digest`: SHA-256 over the raw serialization of a value.
//!
//! The C++ uses `fc::sha256::encoder`, a write-only stream. [`Sha256Encoder`]
//! is the same adapter over [`Sha256`], so packing streams into the hash
//! without a temporary buffer.

use std::io::{self, Write};

use fc_io::raw::pack_to;
use fc_io::raw_fwd::{Error as PackError, Pack};
use platform_crypto::sha256::Sha256;

/// A write-only stream that hashes everything written to it.
#[derive(Clone, Default)]
pub struct Sha256Encoder {
    hasher: Sha256,
}

impl Sha256Encoder {
    pub fn new() -> Self {
        Self {
            hasher: Sha256::new(),
        }
    }

    /// The final digest.
    pub fn result(self) -> [u8; 32] {
        self.hasher.finalize()
    }
}

impl Write for Sha256Encoder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.hasher.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `fc::digest(value)`: SHA-256 of `value`'s raw wire form.
pub fn digest<T: Pack + ?Sized>(value: &T) -> Result<[u8; 32], PackError> {
    let mut encoder = Sha256Encoder::new();
    pack_to(&mut encoder, value)?;
    Ok(encoder.result())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::pack;

    #[test]
    fn digest_is_sha256_of_the_wire_form() {
        let value = 0x0102_0304_0506_0708u64;
        assert_eq!(
            digest(&value).unwrap(),
            Sha256::digest(&pack(&value).unwrap())
        );

        let text = "hello".to_string();
        assert_eq!(
            digest(&text).unwrap(),
            Sha256::digest(&pack(&text).unwrap())
        );
    }

    #[test]
    fn encoder_matches_oneshot() {
        let mut encoder = Sha256Encoder::new();
        encoder.write_all(b"abc").unwrap();
        assert_eq!(
            encoder.result(),
            Sha256::digest(b"abc")
        );
    }
}
