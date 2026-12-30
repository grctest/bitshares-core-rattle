//! Deterministic keys for the fixture, port of the key helpers in
//! `tests/common/database_fixture.cpp` and `tests/common/utils.hpp`.
//!
//! The C++ fixture derives every test key from a name:
//!
//! ```cpp
//! fc::ecc::private_key::regenerate( fc::sha256::hash( seed ) )
//! ```
//!
//! and special-cases `"null_key"`, which is also the witness-account key of
//! the genesis accounts. [`generate_private_key`] is the same derivation, and
//! because it is deterministic a test can rebuild a key from the account name
//! later.
//!
//! The public key type here is the protocol's `fc::ecc::public_key` port
//! (`protocol::auth::compat::PublicKey`), the type that authorities and
//! witness objects use; the curve arithmetic lives in
//! `platform_crypto::ecc`.

use std::time::{Duration, Instant};

use platform_crypto::ecc::PrivateKey;
use platform_crypto::sha256::Sha256;
use protocol::auth::compat::PublicKey;

/// The seed of the fixture's default witness key.
pub const NULL_KEY_SEED: &str = "null_key";

/// `generate_private_key(seed)`: the private key whose secret is
/// `sha256(seed)`.
///
/// About one seed in 2^128 hashes to zero or to a value at least the curve
/// order, which has no private key; the C++ `regenerate` would build the key
/// anyway and fail on first use, while this panics with the seed.
pub fn generate_private_key(seed: &str) -> PrivateKey {
    let secret = Sha256::digest(seed.as_bytes());
    PrivateKey::from_bytes(&secret)
        .unwrap_or_else(|| panic!("the seed {seed:?} does not hash to a valid private key"))
}

/// The fixture's `"null_key"` private key.
pub fn null_private_key() -> PrivateKey {
    generate_private_key(NULL_KEY_SEED)
}

/// `private_key.get_public_key()`, in the protocol's key type.
pub fn public_key_of(private_key: &PrivateKey) -> PublicKey {
    PublicKey::new(private_key.get_public_key().serialize())
}

/// `generate_private_key(seed).get_public_key()`.
pub fn generate_public_key(seed: &str) -> PublicKey {
    public_key_of(&generate_private_key(seed))
}

/// The genesis-state key type (`protocol::types::public_key::PublicKeyType`)
/// for a key of the object/authority type.
///
/// The two ports hold the same 33 compressed bytes and the same text form;
/// the C++ has one `public_key_type`, so the fixture converts at the boundary
/// through base58 rather than depending on the byte container's crate.
pub fn to_genesis_key(key: PublicKey) -> protocol::types::public_key::PublicKeyType {
    protocol::types::public_key::PublicKeyType::from_base58(&key.to_base58())
        .expect("a valid public key round-trips")
}

/// The object/authority key type for a genesis-state key.
pub fn to_compat_key(key: protocol::types::public_key::PublicKeyType) -> PublicKey {
    PublicKey::from_base58(&key.to_base58()).expect("a valid public key round-trips")
}

/// `wait_for(max_duration, f)` from `tests/common/utils.hpp`: poll until the
/// predicate holds or the time is up, then assert it holds.
///
/// The C++ sleeps 100 ms between polls; this does too, with
/// [`std::thread::sleep`]. Returns the number of polls it took.
pub fn wait_for(max_duration: Duration, mut f: impl FnMut() -> bool) -> usize {
    let start = Instant::now();
    let mut polls = 0;
    loop {
        polls += 1;
        if f() {
            return polls;
        }
        if start.elapsed() >= max_duration {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(f(), "wait_for timed out after {max_duration:?}");
    polls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_deterministic() {
        let first = generate_private_key("nathan");
        let second = generate_private_key("nathan");
        assert_eq!(first.get_secret(), second.get_secret());
        assert_eq!(public_key_of(&first), public_key_of(&second));
        assert_eq!(public_key_of(&first), generate_public_key("nathan"));
    }

    #[test]
    fn different_seeds_give_different_keys() {
        assert_ne!(
            generate_private_key("nathan").get_secret(),
            generate_private_key("dan").get_secret()
        );
    }

    #[test]
    fn null_key_is_the_default_witness_key() {
        assert_eq!(
            null_private_key().get_secret(),
            generate_private_key("null_key").get_secret()
        );
        // A real key, not the all-zero placeholder.
        assert!(!public_key_of(&null_private_key()).key_data.iter().all(|b| *b == 0));
    }

    #[test]
    fn wait_for_returns_immediately_when_true() {
        assert_eq!(wait_for(Duration::from_millis(10), || true), 1);
    }
}
