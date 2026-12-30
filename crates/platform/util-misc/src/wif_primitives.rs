//! The two cryptographic primitives WIF needs, over the workspace crates.
//!
//! `key_conversion` needs base58 (from `fc-crypto`) and SHA-256 (from
//! `platform-crypto`). `BUILD.bazel` declares both crates as dependencies:
//!
//! ```text
//! //crates/platform/fc-crypto:fc_crypto
//! //crates/platform/platform-crypto:platform_crypto
//! ```
//!
//! [`WorkspacePrimitives`] is the real wiring:
//!
//! ```text
//! use fc_crypto::base58::{from_base58, to_base58};
//! use platform_crypto::sha256::Sha256;
//! ```
//!
//! The [`WifPrimitives`] trait keeps `key_conversion` testable with other
//! providers (and with the Rattle compiler's cross-crate imports, which the
//! local rustc filter now models by building dependencies as rlibs).

pub use fc_crypto::base58::Base58Error;

/// The operations WIF performs on its payload.
pub trait WifPrimitives {
    /// `fc::to_base58`.
    fn base58_encode(&self, data: &[u8]) -> String;

    /// `fc::from_base58`.
    fn base58_decode(&self, text: &str) -> Result<Vec<u8>, Base58Error>;

    /// One SHA-256 digest.
    fn sha256(&self, data: &[u8]) -> [u8; 32];
}

/// The workspace implementation: `fc-crypto` for base58 and
/// `platform-crypto` for SHA-256.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspacePrimitives;

impl WifPrimitives for WorkspacePrimitives {
    fn base58_encode(&self, data: &[u8]) -> String {
        fc_crypto::base58::to_base58(data)
    }

    fn base58_decode(&self, text: &str) -> Result<Vec<u8>, Base58Error> {
        fc_crypto::base58::from_base58(text)
    }

    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        platform_crypto::sha256::Sha256::digest(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_primitives_match_the_known_vectors() {
        let primitives = WorkspacePrimitives;
        assert_eq!(primitives.base58_encode(b"Hello World!"), "2NEpo7TZRRrLZSi2U");
        assert_eq!(
            primitives.base58_decode("2NEpo7TZRRrLZSi2U"),
            Ok(b"Hello World!".to_vec())
        );
        let digest = primitives.sha256(b"abc");
        let mut hex = String::new();
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        for byte in digest {
            hex.push(DIGITS[(byte >> 4) as usize] as char);
            hex.push(DIGITS[(byte & 0xf) as usize] as char);
        }
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
