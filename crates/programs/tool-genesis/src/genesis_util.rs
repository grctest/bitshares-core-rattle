//! Helpers shared by the three genesis tools.
//!
//! The C++ programs each carry their own copies of a few fragments: the
//! `get_dev_key` lambda in `genesis_update.cpp`, the `show_key` lambda in
//! `get_dev_key.cpp`, and `key_to_wif` from `libraries/utilities`. This module
//! holds the single port of them:
//!
//! - [`dev_key_seed`], [`dev_key_secret`] and [`dev_key_public`]: the
//!   `dev_key_prefix + prefix + index` seed and its public key;
//! - [`private_key_wif`]: `graphene::utilities::key_to_wif`;
//! - [`public_key_address`]: `graphene::protocol::address(public_key)`;
//! - [`RunOutput`]: what a `main` would have printed and returned, so the
//!   `run` functions can be tested without touching the process streams.

use protocol::types::address::Address;
use protocol::types::public_key::PublicKeyType;
use util_misc::key_conversion::key_to_wif;

use crate::ecc::{seed_secret, EccError, PrivateKeySecret, PublicKeyDeriver};
use crate::error::ToolError;

/// The captured result of a `main`: exit code and the two streams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The value `main` returns.
    pub exit_code: i32,
    /// Everything written to `std::cout`.
    pub stdout: String,
    /// Everything written to `std::cerr`.
    pub stderr: String,
}

impl RunOutput {
    pub fn new() -> Self {
        RunOutput::default()
    }

    /// Append text to the captured standard output.
    pub fn print_stdout(&mut self, text: impl AsRef<str>) {
        self.stdout.push_str(text.as_ref());
    }

    /// Append text to the captured standard error.
    pub fn print_stderr(&mut self, text: impl AsRef<str>) {
        self.stderr.push_str(text.as_ref());
    }

    /// Set the exit code.
    pub fn with_exit_code(mut self, code: i32) -> Self {
        self.exit_code = code;
        self
    }
}

/// One dev-key seed: `dev_key_prefix + prefix + std::to_string(index)`.
///
/// This is the string that `genesis_update.cpp` hashes and that
/// `get_dev_key.cpp` builds for a range suffix.
pub fn dev_key_seed(dev_key_prefix: &str, prefix: &str, index: u32) -> String {
    format!("{dev_key_prefix}{prefix}{index}")
}

/// The private-key secret of a dev key: `sha256(seed)`.
pub fn dev_key_secret(dev_key_prefix: &str, prefix: &str, index: u32) -> PrivateKeySecret {
    seed_secret(&dev_key_seed(dev_key_prefix, prefix, index))
}

/// `fc::ecc::private_key::regenerate(sha256(seed)).get_public_key()`.
pub fn dev_key_public<D: PublicKeyDeriver + ?Sized>(
    deriver: &D,
    dev_key_prefix: &str,
    prefix: &str,
    index: u32,
) -> Result<PublicKeyType, ToolError> {
    let secret = dev_key_secret(dev_key_prefix, prefix, index);
    deriver
        .derive_public_key(&secret)
        .map_err(|error: EccError| ToolError::Ecc(error))
}

/// `graphene::utilities::key_to_wif(secret)`.
pub fn private_key_wif(secret: &PrivateKeySecret) -> String {
    key_to_wif(secret)
}

/// `graphene::protocol::address(public_key)`.
pub fn public_key_address(key: &PublicKeyType) -> Address {
    key.to_address()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecc::test_keys::DeterministicTestDeriver;

    /// From protocol's public-key tests: 0x02, 31 bytes of 0x11, 0x22.
    const SAMPLE_KEY: &str = "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ";
    /// The address of `SAMPLE_KEY`, from the same independently computed set.
    const SAMPLE_ADDRESS: &str = "BTS2TV2inGW5NqSQ5mUaSAu9GCV5mZ7azn3w";

    #[test]
    fn dev_key_seed_is_prefix_plus_index() {
        assert_eq!(dev_key_seed("devkey-", "owner-", 0), "devkey-owner-0");
        assert_eq!(
            dev_key_seed("devkey-", "wit-block-signing-", 12),
            "devkey-wit-block-signing-12"
        );
        assert_eq!(dev_key_seed("", "balance-", 7), "balance-7");
    }

    #[test]
    fn private_key_wif_matches_an_independent_vector() {
        // Python: payload = 0x80 || sha256("devkey-owner-0"); base58(payload ||
        // sha256d(payload)[:4]).
        let secret = seed_secret("devkey-owner-0");
        assert_eq!(
            private_key_wif(&secret),
            "5KgvaGFnP9nrUCVFFPjGLPeMzdXRdJszosya6VFN7P3Zyk16Rco"
        );
    }

    #[test]
    fn public_key_address_reuses_the_protocol_hash() {
        let key = PublicKeyType::from_base58(SAMPLE_KEY).unwrap();
        assert_eq!(public_key_address(&key).to_string(), SAMPLE_ADDRESS);
    }

    #[test]
    fn dev_key_public_derives_from_the_seed() {
        let deriver = DeterministicTestDeriver;
        let key = dev_key_public(&deriver, "devkey-", "owner-", 0).unwrap();
        assert_eq!(key.key_data.0[0], 0x02);
        assert_eq!(&key.key_data.0[1..], &seed_secret("devkey-owner-0"));
        // The real deriver computes the secp256k1 public key.
        let real = dev_key_public(&crate::ecc::Secp256k1, "devkey-", "owner-", 0).unwrap();
        let expected = platform_crypto::ecc::PrivateKey::from_bytes(&seed_secret(
            "devkey-owner-0",
        ))
        .unwrap()
        .get_public_key()
        .serialize();
        assert_eq!(real.key_data.0, expected);
        assert_ne!(real, key);
    }

    #[test]
    fn run_output_captures_streams_and_code() {
        let mut output = RunOutput::new();
        output.print_stdout("a");
        output.print_stderr("b");
        let output = output.with_exit_code(1);
        assert_eq!(
            output,
            RunOutput {
                exit_code: 1,
                stdout: "a".to_string(),
                stderr: "b".to_string()
            }
        );
    }
}
