//! `balance_object`: a genesis balance with an optional linear vesting
//! policy.
//!
//! Ported from `balance_object.hpp` and its reflection in `small_objects.cpp`.

use protocol::asset::asset::Asset;
use protocol::types::address::Address;
use protocol::types::ids::{AssetId, BalanceKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::TimePointSec;
use crate::prelude::*;
use crate::vesting::{LinearVestingPolicy, VestingPolicyContext};

crate::chain_object! {
    /// `balance_object`.
    pub struct BalanceObject: BalanceKind {
        owner: Address,
        balance: Asset,
        vesting_policy: Option<LinearVestingPolicy>,
        last_claim_date: TimePointSec,
    }
}

impl BalanceObject {
    /// `is_vesting_balance()`.
    pub fn is_vesting_balance(&self) -> bool {
        self.vesting_policy.is_some()
    }

    /// `available(now)`: the vested part of the balance, or all of it.
    pub fn available(&self, now: TimePointSec) -> Asset {
        match &self.vesting_policy {
            Some(policy) => policy.get_allowed_withdraw(&VestingPolicyContext::new(
                self.balance,
                now,
                Asset::default(),
            )),
            None => self.balance,
        }
    }

    /// `asset_type()`.
    pub fn asset_type(&self) -> AssetId {
        self.balance.asset_id
    }
}

/// The composite key of `by_owner`: owner address, then asset id.
pub type BalanceOwnerKey = (Address, AssetId);

crate::index_spec!(
    ByBalanceOwner for BalanceObject: BalanceOwnerKey,
    OrderedNonUnique,
    "by_owner",
    |o| (o.owner, o.balance.asset_id)
);

crate::prelude::multi_index! {
    /// `balance_multi_index_type`.
    pub struct BalanceIndices for BalanceObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_owner: ordered_non_unique<BalanceOwnerKey> = ByBalanceOwner,
    }
}

/// `balance_index`.
db_core::concrete_generic_index!(BalanceIndex, BalanceObject, BalanceIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn balance_object_indices() {
        let owner = Address::from_hash([1; 20]);
        let asset = AssetId::new(1).unwrap();

        let mut object = BalanceObject::default();
        object.owner = owner;
        object.balance = Asset::new(10, asset);
        assert_eq!(object.asset_type(), asset);
        assert!(!object.is_vesting_balance());
        assert_eq!(object.available(TimePointSec::new(1)), object.balance);

        let mut indices = BalanceIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(indices.by_owner.find(&(owner, asset)).map(|ids| ids[0]), Some(id));

        // by_owner is non-unique: a second balance for the same owner/asset.
        let mut other = object.clone();
        other.base.id = ObjectIdType::new(1, 15, 1).unwrap();
        indices.insert_object(other).unwrap();
        assert_eq!(indices.by_owner.find(&(owner, asset)).unwrap().len(), 2);

        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<BalanceObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(10).unwrap();
        assert_eq!(
            <BalanceObject as FromVariant>::from_variant(&variant, 10).unwrap(),
            object
        );
    }

    #[test]
    fn vesting_balance_limits_what_is_available() {
        let mut object = BalanceObject::default();
        object.balance = Asset::new(1_000, AssetId::default());
        object.vesting_policy = Some(LinearVestingPolicy {
            begin_timestamp: TimePointSec::new(100),
            vesting_cliff_seconds: 0,
            vesting_duration_seconds: 100,
            begin_balance: 1_000,
        });
        assert!(object.is_vesting_balance());
        assert_eq!(
            object.available(TimePointSec::new(150)),
            Asset::new(500, AssetId::default())
        );
        assert_eq!(
            object.available(TimePointSec::new(300)),
            Asset::new(1_000, AssetId::default())
        );
    }
}
