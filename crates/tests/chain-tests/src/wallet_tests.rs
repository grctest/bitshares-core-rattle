//! Port of `tests/tests/wallet_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( wallet_tests, database_fixture )`,
//! but its single case only derives keys from a brain key and never touches
//! the chain, so no fixture is built here.
//!
//! `graphene::wallet::utility::derive_owner_keys_from_brain_key` is
//! [`wallet_api::keys::derive_owner_keys_from_brain_key`], and
//! `(string) info.pub_key` is `info.pub_key.to_base58()`.

use std::collections::BTreeSet;

use parity_vectors::check_eq;
use protocol::types::config::ADDRESS_PREFIX;
use wallet_api::keys::derive_owner_keys_from_brain_key;

/// `wallet_tests/derive_owner_keys_from_brain_key`: deriving potential owner
/// keys from a brain key gives the requested number of unique keys, each with
/// the address prefix.
#[test]
fn derive_owner_keys_from_brain_key_test() {
    let nbr_keys_desired: u32 = 3;
    let derived_keys =
        derive_owner_keys_from_brain_key("SOME WORDS GO HERE", nbr_keys_desired).unwrap();

    // The number of derived keys.
    check_eq!(derived_keys.len(), nbr_keys_desired as usize);

    // Each derived key is unique.
    let set_derived_public_keys: BTreeSet<String> = derived_keys
        .iter()
        .map(|info| info.pub_key.to_base58())
        .collect();
    check_eq!(set_derived_public_keys.len(), nbr_keys_desired as usize);

    // Every public key begins with the expected prefix.
    let expected_prefix = ADDRESS_PREFIX;
    for info in &derived_keys {
        let description = info.pub_key.to_base58();
        check_eq!(description.find(expected_prefix), Some(0));
    }
}
