//! Database lookups, port of `libraries/chain/db_getter.cpp`.
//!
//! The C++ caches pointers to the singleton objects; here the fixed object ids
//! are looked up on each call instead (see [`crate::database`]).
//!
//! `head_block_witness` is declared in the C++ header but never defined, so it
//! is not ported.

use std::collections::BTreeMap;

use chain_types::impl_ids::{
    AccountStatisticsId, AssetDynamicDataId, ChainPropertyId, DynamicGlobalPropertyId,
    GlobalPropertyId, WitnessScheduleId,
};
use protocol::asset::fee_schedule::FeeSchedule;
use protocol::auth::authority::Authority;
use protocol::asset::asset::Price;
use protocol::core::operations::Operation;
use protocol::types::hash_types::{BlockIdType, ChainIdType};
use protocol::types::ids::{AccountId, AssetId, CustomAuthorityId};
use protocol::types::object_id::ObjectIdType;

use crate::account::AccountStatisticsObject;
use crate::asset::{AssetBitassetDataObject, AssetDynamicDataObject, AssetObject};
use crate::database::{ChainError, Database};
use crate::global::{
    ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
};
use crate::governance::WitnessScheduleObject;
use crate::hardfork::hardfork_core_1270_time;
use crate::helpers::{TimePointSec, UnsignedIntValue};
use crate::market::{CallOrderObject, LimitOrderObject};
use crate::prelude::*;

/// The C++ `rejected_predicate` of `transaction.hpp`: a rejecting predicate
/// result or the exception that evaluating it threw.
#[derive(Debug)]
pub enum RejectedPredicate {
    /// `predicate_result`.
    Predicate(protocol::custom_auths::predicate::PredicateResult),
    /// `fc::exception`: here the chain error.
    Exception(ChainError),
}

/// The C++ `rejected_predicate_map`.
pub type RejectedPredicateMap = BTreeMap<CustomAuthorityId, RejectedPredicate>;

impl Database {
    /// `get_core_asset()`.
    pub fn get_core_asset(&self) -> &AssetObject {
        self.get::<AssetObject>(AssetId::default().to_object_id())
            .expect("the core asset 1.3.0 exists")
    }

    /// `get_core_dynamic_data()`.
    pub fn get_core_dynamic_data(&self) -> &AssetDynamicDataObject {
        self.get::<AssetDynamicDataObject>(AssetDynamicDataId::default().to_object_id())
            .expect("the core dynamic asset data 2.3.0 exists")
    }

    /// `get_global_properties()`.
    pub fn get_global_properties(&self) -> &GlobalPropertyObject {
        self.get::<GlobalPropertyObject>(GlobalPropertyId::default().to_object_id())
            .expect("the global property object 2.0.0 exists")
    }

    /// `get_chain_properties()`.
    pub fn get_chain_properties(&self) -> &ChainPropertyObject {
        self.get::<ChainPropertyObject>(ChainPropertyId::default().to_object_id())
            .expect("the chain property object 2.11.0 exists")
    }

    /// `get_dynamic_global_properties()`.
    pub fn get_dynamic_global_properties(&self) -> &DynamicGlobalPropertyObject {
        self.get::<DynamicGlobalPropertyObject>(DynamicGlobalPropertyId::default().to_object_id())
            .expect("the dynamic global property object 2.1.0 exists")
    }

    /// `current_fee_schedule()`.
    pub fn current_fee_schedule(&self) -> &FeeSchedule {
        self.get_global_properties().parameters.get_current_fees()
    }

    /// `head_block_time()`.
    pub fn head_block_time(&self) -> TimePointSec {
        self.get_dynamic_global_properties().time
    }

    /// `head_block_num()`.
    pub fn head_block_num(&self) -> u32 {
        self.get_dynamic_global_properties().head_block_number
    }

    /// `head_block_id()`.
    pub fn head_block_id(&self) -> BlockIdType {
        self.get_dynamic_global_properties().head_block_id
    }

    /// `block_interval()`.
    pub fn block_interval(&self) -> u8 {
        self.get_global_properties().parameters.block_interval
    }

    /// `get_chain_id()`.
    pub fn get_chain_id(&self) -> &ChainIdType {
        &self.get_chain_properties().chain_id
    }

    /// `get_account_stats_by_owner(owner)`.
    pub fn get_account_stats_by_owner(&self, owner: AccountId) -> &AccountStatisticsObject {
        let id = AccountStatisticsId::new(owner.instance)
            .expect("a typed id instance fits")
            .to_object_id();
        self.get::<AccountStatisticsObject>(id)
            .expect("the account statistics object exists")
    }

    /// `get_witness_schedule_object()`.
    pub fn get_witness_schedule_object(&self) -> &WitnessScheduleObject {
        self.get::<WitnessScheduleObject>(WitnessScheduleId::default().to_object_id())
            .expect("the witness schedule object 2.12.0 exists")
    }

    /// `get_viable_custom_authorities(account, op, rejected)`.
    ///
    /// Scans `by_account_custom` for the account, operation tag and enabled
    /// authorities, keeps those valid at the head block time, and runs each
    /// one's restriction predicate on the operation. A complying authority is
    /// returned; a rejecting one (or one whose restrictions do not build) is
    /// recorded in `rejected_authorities` when a map is given.
    pub fn get_viable_custom_authorities(
        &self,
        account: AccountId,
        op: &Operation,
        rejected_authorities: Option<&mut RejectedPredicateMap>,
    ) -> Result<Vec<Authority>, ChainError> {
        let index = self.get_index_type::<crate::custom_authority::CustomAuthorityIndex>()?;
        let now = self.head_block_time();
        let prefix = (account, UnsignedIntValue::new(op.which()), true);
        let mut rejected_authorities = rejected_authorities;
        let mut results = Vec::new();

        for ((_, _, _, id), _) in index
            .indices()
            .by_account_custom
            .range((prefix.0, prefix.1, prefix.2, ObjectIdType::default())..)
            .take_while(|((candidate, tag, enabled, _), _)| {
                *candidate == prefix.0 && *tag == prefix.1 && *enabled == prefix.2
            })
        {
            let custom_authority = index
                .indices()
                .get(*id)
                .ok_or_else(|| ChainError::Chain(format!("custom authority {id} is indexed")))?;
            if !custom_authority.is_valid(now) {
                continue;
            }
            let restrictions = match crate::restriction_predicate::convert_restrictions(
                &custom_authority.get_restrictions(),
            ) {
                Ok(restrictions) => restrictions,
                Err(error) => {
                    if let Some(rejected) = rejected_authorities.as_mut() {
                        rejected.insert(
                            custom_authority.get_id(),
                            RejectedPredicate::Exception(error),
                        );
                    }
                    continue;
                }
            };
            let predicate = match custom_authority.get_predicate().get_or_build(
                restrictions,
                custom_authority.operation_type.0,
            ) {
                Ok(predicate) => predicate,
                Err(error) => {
                    if let Some(rejected) = rejected_authorities.as_mut() {
                        rejected.insert(
                            custom_authority.get_id(),
                            RejectedPredicate::Exception(error),
                        );
                    }
                    continue;
                }
            };
            let result = predicate(op);
            if result.success {
                results.push(custom_authority.auth.clone());
            } else if let Some(rejected) = rejected_authorities.as_mut() {
                rejected.insert(
                    custom_authority.get_id(),
                    RejectedPredicate::Predicate(result),
                );
            }
        }
        Ok(results)
    }

    /// `last_non_undoable_block_num()`.
    ///
    /// The C++ mixes `uint32_t` and `size_t` arithmetic; the wrapping and the
    /// final truncation to 32 bits are kept.
    pub fn last_non_undoable_block_num(&self) -> u32 {
        let undo_size = self.undo_db.size() as u64;
        let active = u64::from(self.undo_db.active_sessions());
        (u64::from(self.head_block_num()))
            .wrapping_sub(undo_size.wrapping_sub(active)) as u32
    }

    /// `find_settled_debt_order(a)`: the individual settlement fund order of
    /// an asset.
    pub fn find_settled_debt_order(&self, a: AssetId) -> Result<Option<&LimitOrderObject>, ChainError> {
        let index = self.get_index_type::<crate::market::LimitOrderIndex>()?;
        let first = index
            .indices()
            .by_is_settled_debt
            .range((true, a, ObjectIdType::default())..)
            .next();
        let Some((_, id)) = first else {
            return Ok(None);
        };
        let order = index
            .indices()
            .get(*id)
            .ok_or_else(|| ChainError::Chain(format!("limit order {id} is indexed")))?;
        if order.receive_asset_id() == a {
            Ok(Some(order))
        } else {
            Ok(None)
        }
    }

    /// `find_least_collateralized_short(bitasset, force_by_collateral_index)`.
    pub fn find_least_collateralized_short(
        &self,
        bitasset: &AssetBitassetDataObject,
        force_by_collateral_index: bool,
    ) -> Result<Option<&CallOrderObject>, ChainError> {
        let find_by_collateral = if force_by_collateral_index {
            true
        } else {
            // core-1270 hard fork: call price caching issue.
            self.get_dynamic_global_properties().next_maintenance_time
                > hardfork_core_1270_time()
        };

        let call_min = Price::min(bitasset.options.short_backing_asset, bitasset.asset_id);
        let index = self.get_index_type::<crate::market::CallOrderIndex>()?;
        let call_id = if !find_by_collateral {
            // Before core-1270 hard fork, check with call price.
            index
                .indices()
                .by_price
                .range((crate::market::PriceOrd(call_min), ObjectIdType::default())..)
                .next()
                .map(|(_, id)| *id)
        } else {
            // After core-1270 hard fork, check with collateralization.
            index
                .indices()
                .by_collateral
                .range((crate::market::PriceOrd(call_min), ObjectIdType::default())..)
                .next()
                .map(|(_, id)| *id)
        };
        let Some(call_id) = call_id else {
            return Ok(None);
        };
        let call = index
            .indices()
            .get(call_id)
            .ok_or_else(|| ChainError::Chain(format!("call order {call_id} is indexed")))?;
        if call.debt_type() != bitasset.asset_id {
            return Ok(None);
        }
        Ok(Some(call))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global::DynamicGlobalPropertyObject;

    fn database_with_dynamic(time: u32, block_num: u32) -> Database {
        let mut db = Database::new();
        db.create::<crate::global::GlobalPropertyObject, _>(|_| {})
            .unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(time);
            dynamic.head_block_number = block_num;
        })
        .unwrap();
        db
    }

    #[test]
    fn head_block_fields_come_from_the_dynamic_global_property() {
        let mut db = database_with_dynamic(7, 3);
        assert_eq!(db.head_block_time(), TimePointSec::new(7));
        assert_eq!(db.head_block_num(), 3);
        assert_eq!(db.head_block_id(), BlockIdType::default());
        assert_eq!(db.block_interval(), 5);

        db.modify::<DynamicGlobalPropertyObject, _>(
            protocol::types::object_id::ObjectIdType::new(2, 1, 0).unwrap(),
            |dynamic| dynamic.head_block_number = 4,
        )
        .unwrap();
        assert_eq!(db.head_block_num(), 4);
    }

    #[test]
    fn last_non_undoable_block_num_subtracts_the_undo_stack() {
        let mut db = database_with_dynamic(0, 10);
        // Creating the object outside a session left one undo state.
        assert_eq!(db.last_non_undoable_block_num(), 9);
        let session = db.start_undo_session(false);
        db.commit_session(session).unwrap();
        // Two committed states on the stack, no active session.
        assert_eq!(db.last_non_undoable_block_num(), 8);
        let active = db.start_undo_session(false);
        // An active session does not count.
        assert_eq!(db.last_non_undoable_block_num(), 8);
        db.undo_session(active).unwrap();
        assert_eq!(db.last_non_undoable_block_num(), 8);
    }

    #[test]
    fn settled_debt_order_lookup_uses_the_composite_index() {
        use crate::market::LimitOrderObject;
        use protocol::core::base::Asset;

        let mut db = Database::new();
        let id = db
            .create::<LimitOrderObject, _>(|order| {
                order.sell_price = Price::new(Asset::new(10, AssetId::default()), Asset::new(5, AssetId::new(1).unwrap()));
                order.is_settled_debt = true;
            })
            .unwrap();
        let found = db.find_settled_debt_order(AssetId::new(1).unwrap()).unwrap().unwrap();
        assert_eq!(found.base.id, id);
        // A different asset is not the settled debt order.
        assert!(db.find_settled_debt_order(AssetId::new(2).unwrap()).unwrap().is_none());
    }

    #[test]
    fn viable_custom_authorities_scan_the_account_index() {
        use crate::custom_authority::CustomAuthorityObject;
        use crate::helpers::UnsignedIntValue;
        use protocol::core::operations::Operation;

        let mut db = database_with_dynamic(5, 0);
        let account = AccountId::new(3).unwrap();
        let mut enabled = CustomAuthorityObject::default();
        enabled.account = account;
        enabled.enabled = true;
        enabled.valid_from = TimePointSec::new(1);
        enabled.valid_to = TimePointSec::new(10);
        enabled.operation_type = UnsignedIntValue::new(0); // transfer
        db.insert(Box::new(enabled)).unwrap();

        // A disabled authority is not returned, and an expired one is not
        // either.
        let mut disabled = CustomAuthorityObject::default();
        disabled.base.id = ObjectIdType::new(1, 17, 1).unwrap();
        disabled.account = account;
        disabled.enabled = false;
        disabled.valid_from = TimePointSec::new(1);
        disabled.valid_to = TimePointSec::new(10);
        disabled.operation_type = UnsignedIntValue::new(0);
        db.insert(Box::new(disabled)).unwrap();

        let mut expired = CustomAuthorityObject::default();
        expired.base.id = ObjectIdType::new(1, 17, 2).unwrap();
        expired.account = account;
        expired.enabled = true;
        expired.valid_from = TimePointSec::new(1);
        expired.valid_to = TimePointSec::new(5);
        expired.operation_type = UnsignedIntValue::new(0);
        db.insert(Box::new(expired)).unwrap();

        let op = Operation::Transfer(protocol::ops::transfer::TransferOperation::default());
        let mut rejected = RejectedPredicateMap::new();
        let viable = db
            .get_viable_custom_authorities(account, &op, Some(&mut rejected))
            .unwrap();
        // An authority with no restrictions accepts every operation.
        assert_eq!(viable.len(), 1);
        assert!(rejected.is_empty());

        // Another account sees nothing.
        let other = AccountId::new(4).unwrap();
        assert!(db
            .get_viable_custom_authorities(other, &op, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn least_collateralized_short_uses_the_index() {
        use crate::asset::AssetBitassetDataObject;
        use crate::market::CallOrderObject;
        use protocol::core::base::Asset;

        let mut db = database_with_dynamic(0, 0);
        let backing = AssetId::default();
        let bitasset_id = AssetId::new(1).unwrap();
        let mut bitasset = AssetBitassetDataObject::default();
        bitasset.asset_id = bitasset_id;
        bitasset.options.short_backing_asset = backing;
        db.insert(Box::new(bitasset.clone())).unwrap();

        let mut low = CallOrderObject::default();
        low.call_price = Price::new(Asset::new(150, backing), Asset::new(100, bitasset_id));
        low.collateral = 150;
        low.debt = 100;
        db.insert(Box::new(low)).unwrap();

        let mut high = CallOrderObject::default();
        high.base.id = ObjectIdType::new(1, 8, 1).unwrap();
        high.borrower = AccountId::new(1).unwrap();
        high.call_price = Price::new(Asset::new(200, backing), Asset::new(100, bitasset_id));
        high.collateral = 200;
        high.debt = 100;
        db.insert(Box::new(high)).unwrap();

        // Forced to the collateral index: the 1.5 order sorts before 2.0.
        let found = db
            .find_least_collateralized_short(&bitasset, true)
            .unwrap()
            .unwrap();
        assert_eq!(found.base.id.to_string(), "1.8.0");

        // The price index orders by call price: 1.5/1 is still first.
        let found = db
            .find_least_collateralized_short(&bitasset, false)
            .unwrap()
            .unwrap();
        assert_eq!(found.base.id.to_string(), "1.8.0");

        // A bitasset of another asset finds nothing.
        let mut other = bitasset.clone();
        other.asset_id = AssetId::new(2).unwrap();
        assert!(db
            .find_least_collateralized_short(&other, true)
            .unwrap()
            .is_none());
    }
}
