//! `htlc_object`: an active hashed-timelocked contract.
//!
//! Ported from `htlc_object.hpp` and its reflection in `small_objects.cpp`.

use protocol::ops::htlc::HtlcHash;
use protocol::ops::memo::MemoData;
use protocol::types::ids::{AccountId, AssetId, HtlcKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{ShareType, TimePointSec};
use crate::prelude::*;

crate::chain_struct! {
    eq
    /// `htlc_object::transfer_info`.
    pub struct TransferInfo {
        from: AccountId,
        to: AccountId,
        amount: ShareType,
        asset_id: AssetId,
    }
}

crate::chain_struct! {
    eq
    /// `htlc_object::condition_info::hash_lock_info`.
    pub struct HashLockInfo {
        preimage_hash: HtlcHash,
        preimage_size: u16,
    }
}

crate::chain_struct! {
    eq
    /// `htlc_object::condition_info::time_lock_info`.
    pub struct TimeLockInfo {
        expiration: TimePointSec,
    }
}

crate::chain_struct! {
    eq
    /// `htlc_object::condition_info`.
    pub struct ConditionInfo {
        hash_lock: HashLockInfo,
        time_lock: TimeLockInfo,
    }
}

crate::chain_object! {
    /// `htlc_object`.
    pub struct HtlcObject: HtlcKind {
        transfer: TransferInfo,
        conditions: ConditionInfo,
        memo: Option<MemoData>,
    }
}

/// `htlc_object::timelock_extractor`.
pub fn timelock_extractor(object: &HtlcObject) -> TimePointSec {
    object.conditions.time_lock.expiration
}

/// `htlc_object::from_extractor`.
pub fn from_extractor(object: &HtlcObject) -> AccountId {
    object.transfer.from
}

/// `htlc_object::to_extractor`.
pub fn to_extractor(object: &HtlcObject) -> AccountId {
    object.transfer.to
}

crate::index_spec!(ByHtlcExpiration for HtlcObject: (TimePointSec, ObjectIdType), OrderedUnique, "by_expiration", |o| (timelock_extractor(o), o.base.id));
crate::index_spec!(ByHtlcFrom for HtlcObject: (AccountId, ObjectIdType), OrderedUnique, "by_from_id", |o| (from_extractor(o), o.base.id));
crate::index_spec!(ByHtlcTo for HtlcObject: (AccountId, ObjectIdType), OrderedUnique, "by_to_id", |o| (to_extractor(o), o.base.id));

crate::prelude::multi_index! {
    /// `htlc_object_multi_index_type`.
    pub struct HtlcIndices for HtlcObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_expiration: ordered_unique<(TimePointSec, ObjectIdType)> = ByHtlcExpiration,
        by_from_id: ordered_unique<(AccountId, ObjectIdType)> = ByHtlcFrom,
        by_to_id: ordered_unique<(AccountId, ObjectIdType)> = ByHtlcTo,
    }
}

/// `htlc_index`.
db_core::concrete_generic_index!(HtlcIndex, HtlcObject, HtlcIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn htlc_indices_and_round_trip() {
        let mut object = HtlcObject::default();
        object.base.id = ObjectIdType::new(1, 16, 1).unwrap();
        object.transfer.from = AccountId::new(1).unwrap();
        object.transfer.to = AccountId::new(2).unwrap();
        object.transfer.amount = 10;
        object.transfer.asset_id = AssetId::new(1).unwrap();
        object.conditions.time_lock.expiration = TimePointSec::new(50);
        object.conditions.hash_lock.preimage_size = 32;

        let mut indices = HtlcIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(
            indices.by_expiration.find(&(TimePointSec::new(50), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_from_id.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_to_id.find(&(AccountId::new(2).unwrap(), id)),
            Some(&id)
        );

        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<HtlcObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(20).unwrap();
        assert_eq!(
            <HtlcObject as FromVariant>::from_variant(&variant, 20).unwrap(),
            object
        );
    }

    #[test]
    fn transfer_info_reflection_order() {
        let transfer = TransferInfo {
            from: AccountId::new(1).unwrap(),
            to: AccountId::new(2).unwrap(),
            amount: 3,
            asset_id: AssetId::new(4).unwrap(),
        };
        let variant = transfer.to_variant(5).unwrap();
        let names: Vec<_> = variant
            .get_object()
            .unwrap()
            .iter()
            .map(|entry| entry.key().to_string())
            .collect();
        assert_eq!(names, vec!["from", "to", "amount", "asset_id"]);
    }
}
