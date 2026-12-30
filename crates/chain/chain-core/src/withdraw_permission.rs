//! `withdraw_permission_object`: a recurring withdrawal allowance.
//!
//! Ported from `withdraw_permission_object.hpp` and its reflection in
//! `small_objects.cpp`.

use protocol::asset::asset::Asset;
use protocol::types::ids::{AccountId, AssetId, WithdrawPermissionKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{ShareType, TimePointSec};
use crate::prelude::*;

crate::chain_object! {
    /// `withdraw_permission_object`.
    pub struct WithdrawPermissionObject: WithdrawPermissionKind {
        withdraw_from_account: AccountId,
        authorized_account: AccountId,
        withdrawal_limit: Asset,
        withdrawal_period_sec: u32 = 0,
        period_start_time: TimePointSec,
        expiration: TimePointSec,
        claimed_this_period: ShareType,
    }
}

impl WithdrawPermissionObject {
    /// `available_this_period(current_time)`.
    pub fn available_this_period(&self, current_time: TimePointSec) -> Asset {
        let period_end =
            crate::vesting::add_seconds(self.period_start_time, self.withdrawal_period_sec);
        if current_time >= period_end {
            return self.withdrawal_limit;
        }
        let remaining = if self.withdrawal_limit.amount.get() > self.claimed_this_period {
            self.withdrawal_limit.amount.get() - self.claimed_this_period
        } else {
            0
        };
        Asset::new(remaining, self.withdrawal_limit.asset_id)
    }
}

crate::index_spec!(ByWithdrawFrom for WithdrawPermissionObject: (AccountId, ObjectIdType), OrderedUnique, "by_from", |o| (o.withdraw_from_account, o.base.id));
crate::index_spec!(ByWithdrawAuthorized for WithdrawPermissionObject: (AccountId, ObjectIdType), OrderedUnique, "by_authorized", |o| (o.authorized_account, o.base.id));
crate::index_spec!(ByWithdrawExpiration for WithdrawPermissionObject: (TimePointSec, ObjectIdType), OrderedUnique, "by_expiration", |o| (o.expiration, o.base.id));

crate::prelude::multi_index! {
    /// `withdraw_permission_obj_mlt_idx`.
    pub struct WithdrawPermissionIndices for WithdrawPermissionObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_from: ordered_unique<(AccountId, ObjectIdType)> = ByWithdrawFrom,
        by_authorized: ordered_unique<(AccountId, ObjectIdType)> = ByWithdrawAuthorized,
        by_expiration: ordered_unique<(TimePointSec, ObjectIdType)> = ByWithdrawExpiration,
    }
}

/// `withdraw_permission_index`.
db_core::concrete_generic_index!(WithdrawPermissionIndex, WithdrawPermissionObject, WithdrawPermissionIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn available_this_period_resets_after_the_period() {
        let mut object = WithdrawPermissionObject::default();
        object.withdrawal_limit = Asset::new(100, AssetId::default());
        object.withdrawal_period_sec = 60;
        object.period_start_time = TimePointSec::new(10);
        object.claimed_this_period = 30;
        assert_eq!(
            object.available_this_period(TimePointSec::new(20)),
            Asset::new(70, AssetId::default())
        );
        object.claimed_this_period = 120;
        assert_eq!(
            object.available_this_period(TimePointSec::new(20)),
            Asset::new(0, AssetId::default())
        );
        assert_eq!(
            object.available_this_period(TimePointSec::new(70)),
            Asset::new(100, AssetId::default())
        );
    }

    #[test]
    fn indices_and_round_trip() {
        let mut object = WithdrawPermissionObject::default();
        object.base.id = ObjectIdType::new(1, 12, 3).unwrap();
        object.withdraw_from_account = AccountId::new(1).unwrap();
        object.authorized_account = AccountId::new(2).unwrap();
        object.expiration = TimePointSec::new(100);

        let mut indices = WithdrawPermissionIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(
            indices.by_from.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_authorized.find(&(AccountId::new(2).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_expiration.find(&(TimePointSec::new(100), id)),
            Some(&id)
        );

        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<WithdrawPermissionObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(10).unwrap();
        assert_eq!(
            <WithdrawPermissionObject as FromVariant>::from_variant(&variant, 10).unwrap(),
            object
        );
    }
}
