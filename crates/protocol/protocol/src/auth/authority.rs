//! Authorities, ported from
//! `libraries/protocol/include/graphene/protocol/authority.hpp` and
//! `libraries/protocol/authority.cpp`.
//!
//! An [`Authority`] is a weighted set of accounts, public keys and legacy
//! addresses plus a threshold. The three sets are sorted (the C++ uses
//! `flat_map`), so their contents affect the serialized byte order:
//!
//! - accounts by object id,
//! - keys by `address(key)` = `ripemd160(sha512(key_data))` (the C++
//!   `public_key_type::operator<`),
//! - addresses by their 20 hash bytes.

use std::io::{Read, Write};

use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError,
};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use crate::types::address::Address;
use crate::types::config::NULL_ACCOUNT;
use crate::types::ids::AccountId;

use crate::auth::compat::{FlatMap, FlatSet, PublicKey, WeightType};

/// `authority::classification`: which role an authority governs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Classification {
    /// The authority that can change owner, active and voting keys.
    #[default]
    Owner = 0,
    /// The authority for ordinary operations.
    Active = 1,
    /// A signing key.
    Key = 2,
}

/// One member of an authority, for [`Authority::from_members`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityMember {
    Account(AccountId),
    Key(PublicKey),
    Address(Address),
}

/// `graphene::protocol::authority`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Authority {
    pub weight_threshold: u32,
    pub account_auths: FlatMap<AccountId, WeightType>,
    pub key_auths: FlatMap<PublicKey, WeightType>,
    /// Kept for backward compatibility with the original address-based
    /// authorities.
    pub address_auths: FlatMap<Address, WeightType>,
}

impl Authority {
    /// `authority()`.
    pub fn new() -> Self {
        Authority::default()
    }

    /// `authority(uint32_t threshold)`.
    pub fn with_threshold(weight_threshold: u32) -> Self {
        Authority {
            weight_threshold,
            ..Authority::default()
        }
    }

    /// The variadic `authority(threshold, auths...)` constructor: add each
    /// member with its weight.
    pub fn from_members(weight_threshold: u32, members: &[(AuthorityMember, WeightType)]) -> Self {
        let mut authority = Authority::with_threshold(weight_threshold);
        for (member, weight) in members {
            match member {
                AuthorityMember::Account(id) => authority.add_account_authority(*id, *weight),
                AuthorityMember::Key(key) => authority.add_key_authority(*key, *weight),
                AuthorityMember::Address(address) => {
                    authority.add_address_authority(*address, *weight)
                }
            }
        }
        authority
    }

    /// `add_authority(const public_key_type&, weight_type)`.
    pub fn add_key_authority(&mut self, key: PublicKey, weight: WeightType) {
        self.key_auths.set(key, weight);
    }

    /// `add_authority(const address&, weight_type)`.
    pub fn add_address_authority(&mut self, address: Address, weight: WeightType) {
        self.address_auths.set(address, weight);
    }

    /// `add_authority(account_id_type, weight_type)`.
    pub fn add_account_authority(&mut self, account: AccountId, weight: WeightType) {
        self.account_auths.set(account, weight);
    }

    /// `is_impossible()`: the sum of all weights is below the threshold.
    ///
    /// The C++ sums into a `uint64_t`, so this port wraps on overflow rather
    /// than panicking.
    pub fn is_impossible(&self) -> bool {
        let mut auth_weights: u64 = 0;
        for &weight in self.account_auths.values() {
            auth_weights = auth_weights.wrapping_add(weight as u64);
        }
        for &weight in self.key_auths.values() {
            auth_weights = auth_weights.wrapping_add(weight as u64);
        }
        for &weight in self.address_auths.values() {
            auth_weights = auth_weights.wrapping_add(weight as u64);
        }
        auth_weights < self.weight_threshold as u64
    }

    /// `get_keys()`: the keys in map order.
    pub fn get_keys(&self) -> Vec<PublicKey> {
        self.key_auths.keys().copied().collect()
    }

    /// `get_addresses()`: the addresses in map order.
    pub fn get_addresses(&self) -> Vec<Address> {
        self.address_auths.keys().copied().collect()
    }

    /// `num_auths()`: the number of members of every kind.
    pub fn num_auths(&self) -> u32 {
        (self.account_auths.len() + self.key_auths.len() + self.address_auths.len()) as u32
    }

    /// `clear()`.
    pub fn clear(&mut self) {
        self.account_auths.clear();
        self.key_auths.clear();
        self.address_auths.clear();
        self.weight_threshold = 0;
    }

    /// `null_authority()`: a one-of authority over the null account.
    pub fn null_authority() -> Self {
        Authority::from_members(1, &[(AuthorityMember::Account(NULL_ACCOUNT), 1)])
    }
}

/// `add_authority_accounts`: add every account member of `authority` to
/// `result`.
pub fn add_authority_accounts(result: &mut FlatSet<AccountId>, authority: &Authority) {
    for account in authority.account_auths.keys() {
        result.insert(*account);
    }
}

impl Pack for Authority {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.weight_threshold.pack(stream, child)?;
        self.account_auths.pack(stream, child)?;
        self.key_auths.pack(stream, child)?;
        self.address_auths.pack(stream, child)
    }
}

impl Unpack for Authority {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Authority {
            weight_threshold: Unpack::unpack(stream, child)?,
            account_auths: Unpack::unpack(stream, child)?,
            key_auths: Unpack::unpack(stream, child)?,
            address_auths: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for Authority {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let member_depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set(
                "weight_threshold",
                self.weight_threshold.to_variant(member_depth)?,
            )
            .set(
                "account_auths",
                self.account_auths.to_variant(member_depth)?,
            )
            .set("key_auths", self.key_auths.to_variant(member_depth)?)
            .set(
                "address_auths",
                self.address_auths.to_variant(member_depth)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for Authority {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let member_depth = max_depth - 1;
        let object = value.get_object()?;
        let mut authority = Authority::default();
        // fc's reflection visitor assigns only the members that are present,
        // leaving the rest at their default.
        if let Some(threshold) = object.get("weight_threshold") {
            authority.weight_threshold = u32::from_variant(threshold, member_depth)?;
        }
        if let Some(accounts) = object.get("account_auths") {
            authority.account_auths = FlatMap::from_variant(accounts, member_depth)?;
        }
        if let Some(keys) = object.get("key_auths") {
            authority.key_auths = FlatMap::from_variant(keys, member_depth)?;
        }
        if let Some(addresses) = object.get("address_auths") {
            authority.address_auths = FlatMap::from_variant(addresses, member_depth)?;
        }
        Ok(authority)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::auth::compat::FlatSet;

    fn key(byte: u8) -> PublicKey {
        let mut data = [0u8; 33];
        data[0] = 0x02;
        data[32] = byte;
        PublicKey::new(data)
    }

    fn address(byte: u8) -> Address {
        Address::from_hash([byte; 20])
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    #[test]
    fn empty_and_null_authorities() {
        let empty = Authority::new();
        assert_eq!(empty.num_auths(), 0);
        // The C++ returns `auth_weights < weight_threshold`, so the empty
        // authority with threshold 0 is *not* impossible.
        assert!(!empty.is_impossible());
        assert!(!Authority::with_threshold(0).is_impossible());
        assert!(Authority::with_threshold(1).is_impossible());

        let null = Authority::null_authority();
        assert_eq!(null.weight_threshold, 1);
        assert_eq!(null.num_auths(), 1);
        assert_eq!(null.account_auths.get(&NULL_ACCOUNT), Some(&1));
        assert!(!null.is_impossible());
    }

    #[test]
    fn impossible_authority_edge_cases() {
        let mut authority = Authority::with_threshold(4);
        authority.add_key_authority(key(1), 1);
        authority.add_account_authority(account(1), 2);
        authority.add_address_authority(address(1), 1);
        assert!(!authority.is_impossible()); // 1 + 2 + 1 == 4
        authority.weight_threshold = 5;
        assert!(authority.is_impossible());
        authority.weight_threshold = 0;
        assert!(!authority.is_impossible());
    }

    #[test]
    fn members_are_sorted_like_the_cpp_maps() {
        let mut authority = Authority::new();
        // Accounts sort by instance.
        authority.add_account_authority(account(9), 1);
        authority.add_account_authority(account(2), 1);
        // Keys sort by address hash, not by key bytes.
        for byte in [5u8, 1, 7] {
            authority.add_key_authority(key(byte), 1);
        }
        // Addresses sort by their bytes.
        authority.add_address_authority(address(0xff), 1);
        authority.add_address_authority(address(0x01), 1);

        let accounts: Vec<u64> = authority
            .account_auths
            .keys()
            .map(|id| id.instance)
            .collect();
        assert_eq!(accounts, vec![2, 9]);
        let addresses: Vec<Address> = authority.get_addresses();
        assert_eq!(addresses, vec![address(0x01), address(0xff)]);

        let mut expected_keys = vec![key(5), key(1), key(7)];
        expected_keys.sort_by_key(|k| k.address_hash());
        assert_eq!(authority.get_keys(), expected_keys);
    }

    #[test]
    fn adders_replace_and_accounts_are_collected() {
        // add_authority uses operator[], which replaces the weight.
        let mut authority = Authority::new();
        authority.add_key_authority(key(1), 1);
        authority.add_key_authority(key(1), 9);
        assert_eq!(authority.key_auths.get(&key(1)), Some(&9));
        authority.add_account_authority(account(2), 1);
        authority.add_account_authority(account(2), 2);
        assert_eq!(authority.account_auths.get(&account(2)), Some(&2));

        let mut accounts = FlatSet::new();
        add_authority_accounts(&mut accounts, &authority);
        assert_eq!(accounts.as_slice(), &[account(2)]);
    }

    #[test]
    fn equality_compares_every_field() {
        let mut a = Authority::with_threshold(2);
        a.add_key_authority(key(1), 1);
        let mut b = Authority::with_threshold(2);
        b.add_key_authority(key(1), 1);
        assert_eq!(a, b);
        b.weight_threshold = 3;
        assert_ne!(a, b);
        b.weight_threshold = 2;
        b.add_account_authority(account(1), 1);
        assert_ne!(a, b);
        a.clear();
        assert_eq!(a, Authority::new());
    }

    #[test]
    fn wire_format_is_field_order_with_length_prefixed_maps() {
        let mut authority = Authority::with_threshold(2);
        authority.add_account_authority(account(3), 1);
        authority.add_key_authority(key(7), 1);
        authority.add_address_authority(address(9), 2);

        let bytes = pack(&authority).unwrap();
        let mut expected = 2u32.to_le_bytes().to_vec();
        // account_auths: one entry, id varint, weight u16
        expected.extend_from_slice(&[1, 3, 1, 0]);
        // key_auths: one entry, 33 key bytes, weight u16
        expected.push(1);
        expected.extend_from_slice(&key(7).key_data);
        expected.extend_from_slice(&[1, 0]);
        // address_auths: one entry, 20 address bytes, weight u16
        expected.push(1);
        expected.extend_from_slice(&[9u8; 20]);
        expected.extend_from_slice(&[2, 0]);
        assert_eq!(bytes, expected);

        assert_eq!(unpack::<Authority>(&bytes).unwrap(), authority);
        assert_eq!(pack(&Authority::new()).unwrap(), vec![0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn duplicate_map_keys_keep_the_first_value() {
        // flat_map::insert keeps the first entry of a duplicate key.
        let mut bytes = 1u32.to_le_bytes().to_vec();
        bytes.push(2); // account map size
        bytes.extend_from_slice(&[5, 1, 0]); // account 5, weight 1
        bytes.extend_from_slice(&[5, 9, 0]); // account 5 again, weight 9
        bytes.extend_from_slice(&[0, 0]); // no keys, no addresses
        let authority = unpack::<Authority>(&bytes).unwrap();
        assert_eq!(authority.account_auths.get(&account(5)), Some(&1));
    }

    #[test]
    fn variant_round_trips() {
        let mut authority = Authority::with_threshold(1);
        authority.add_key_authority(key(2), 3);
        authority.add_account_authority(account(4), 5);
        let variant = authority.to_variant(8).unwrap();
        assert_eq!(Authority::from_variant(&variant, 8).unwrap(), authority);

        // Missing fields keep their defaults.
        let empty = MutableVariantObject::new().as_variant();
        assert_eq!(
            Authority::from_variant(&empty, 8).unwrap(),
            Authority::default()
        );
    }
}
