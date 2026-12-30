//! Miscellaneous chain objects: buyback, special-authority and blinded-balance
//! bookkeeping, plus the per-node property bag.
//!
//! Ported from `buyback_object.hpp`, `special_authority_object.hpp`,
//! `confidential_object.hpp` and `node_property_object.hpp`.

use std::collections::BTreeMap;

use chain_types::impl_ids::{BlindedBalanceKind, BuybackKind, SpecialAuthorityKind};
use fc_base::variant_object::VariantObject;
use protocol::auth::authority::Authority;
use protocol::auth::confidential::Commitment;
use protocol::types::hash_types::BlockIdType;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

use crate::prelude::*;

crate::chain_object! {
    /// `buyback_object`: points to each asset that has a buyback program.
    pub struct BuybackObject: BuybackKind {
        asset_to_buy: AssetId,
    }
}

crate::index_spec!(ByAsset for BuybackObject: AssetId, OrderedUnique, "by_asset", |o| o.asset_to_buy);

crate::prelude::multi_index! {
    /// `buyback_multi_index_type`.
    pub struct BuybackIndices for BuybackObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_asset: ordered_unique<AssetId> = ByAsset,
    }
}

/// `buyback_index`.
db_core::concrete_generic_index!(BuybackIndex, BuybackObject, BuybackIndices);

crate::chain_object! {
    /// `special_authority_object`: points to each account with a special
    /// authority.
    pub struct SpecialAuthorityObject: SpecialAuthorityKind {
        account: AccountId,
    }
}

crate::index_spec!(
    ByAuthorityAccount for SpecialAuthorityObject: AccountId,
    OrderedUnique,
    "by_account",
    |o| o.account
);

crate::prelude::multi_index! {
    /// `special_authority_multi_idx_typ`.
    pub struct SpecialAuthorityIndices for SpecialAuthorityObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_unique<AccountId> = ByAuthorityAccount,
    }
}

/// `special_authority_index`.
db_core::concrete_generic_index!(SpecialAuthorityIndex, SpecialAuthorityObject, SpecialAuthorityIndices);

crate::chain_object! {
    /// `blinded_balance_object`: a blinded balance commitment.
    pub struct BlindedBalanceObject: BlindedBalanceKind {
        commitment: Commitment,
        asset_id: AssetId,
        owner: Authority,
    }
}

crate::index_spec!(
    ByCommitment for BlindedBalanceObject: Commitment,
    OrderedUnique,
    "by_commitment",
    |o| o.commitment
);

crate::prelude::multi_index! {
    /// `blinded_balance_obj_multi_idx`.
    pub struct BlindedBalanceIndices for BlindedBalanceObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_commitment: ordered_unique<Commitment> = ByCommitment,
    }
}

/// `blinded_balance_index`.
db_core::concrete_generic_index!(BlindedBalanceIndex, BlindedBalanceObject, BlindedBalanceIndices);

/// `node_property_object`: per-node database configuration.
///
/// It is not a database object (no id) and is never serialized, so it has no
/// index and no codec. `fc::variant_object` has no equality in this workspace,
/// so the struct has no `PartialEq` either.
#[derive(Clone, Debug, Default)]
pub struct NodePropertyObject {
    /// Consensus checks to skip; see the database wave.
    pub skip_flags: u32,
    /// Updates applied to each block, for debugging.
    pub debug_updates: BTreeMap<BlockIdType, Vec<VariantObject>>,
}

impl NodePropertyObject {
    pub fn new() -> Self {
        NodePropertyObject::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn buyback_defaults_and_indices() {
        let object = BuybackObject::default();
        assert_eq!(object.base.id.to_string(), "2.15.0");
        assert_eq!(
            object.base.id,
            ObjectIdType::new(2, 15, 0).unwrap(),
            "the id is space/type zero"
        );

        let mut indices = BuybackIndices::new();
        let mut first = BuybackObject::default();
        first.asset_to_buy = AssetId::new(3).unwrap();
        let id = indices.insert_object(first).unwrap();
        assert_eq!(indices.by_asset.find(&AssetId::new(3).unwrap()), Some(&id));
        assert_eq!(indices.by_id.find(&id), Some(&id));

        // by_asset is unique.
        let mut duplicate = BuybackObject::default();
        duplicate.base.id = ObjectIdType::new(2, 15, 1).unwrap();
        duplicate.asset_to_buy = AssetId::new(3).unwrap();
        assert!(matches!(
            indices.insert_object(duplicate),
            Err(IndexError::DuplicateKey)
        ));
    }

    #[test]
    fn special_authority_account_index_is_unique() {
        let mut indices = SpecialAuthorityIndices::new();
        let mut object = SpecialAuthorityObject::default();
        object.account = AccountId::new(7).unwrap();
        let id = indices.insert_object(object).unwrap();
        assert_eq!(indices.by_account.find(&AccountId::new(7).unwrap()), Some(&id));

        let mut duplicate = SpecialAuthorityObject::default();
        duplicate.base.id = ObjectIdType::new(2, 14, 1).unwrap();
        duplicate.account = AccountId::new(7).unwrap();
        assert!(indices.insert_object(duplicate).is_err());
    }

    #[test]
    fn blinded_balance_round_trips() {
        let mut object = BlindedBalanceObject::default();
        object.base.id = ObjectIdType::new(2, 10, 2).unwrap();
        object.asset_id = AssetId::new(1).unwrap();
        object.commitment = Commitment([9u8; 33]);
        object.owner = Authority::with_threshold(1);

        let bytes = pack(&object).unwrap();
        let back: BlindedBalanceObject = unpack(&bytes).unwrap();
        assert_eq!(back, object);

        let variant = object.to_variant(10).unwrap();
        let restored: BlindedBalanceObject = FromVariant::from_variant(&variant, 10).unwrap();
        assert_eq!(restored, object);

        let mut indices = BlindedBalanceIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(indices.by_commitment.find(&object.commitment), Some(&id));
    }

    #[test]
    fn node_property_holds_debug_updates() {
        let mut node = NodePropertyObject::new();
        assert_eq!(node.skip_flags, 0);
        node.skip_flags = 4;
        node.debug_updates.insert(BlockIdType::default(), Vec::new());
        assert_eq!(node.debug_updates.len(), 1);
    }
}
