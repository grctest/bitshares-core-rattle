//! Debugging helpers, port of `libraries/chain/db_debug.cpp`.
//!
//! [`Database::debug_dump`] walks every balance-holding index and checks that
//! the computed CORE total matches the core asset's current supply.
//! [`Database::debug_update`] applies variant-object edits to objects at the
//! head block and re-applies the block.

use std::collections::BTreeMap;

use fc_base::variant_object::VariantObject;
use protocol::types::ids::AssetId;

use crate::account::{AccountBalanceIndex, AccountStatisticsIndex};
use crate::asset::{AssetDynamicDataObject, AssetIndex};
use crate::database::{ChainError, Database};
use crate::fba::{FbaAccumulatorObject, FbaAccumulatorSimpleIndex};
use crate::helpers::ShareType;
use crate::htlc::HtlcIndex;
use crate::market::{CallOrderIndex, CollateralBidIndex, ForceSettlementIndex, LimitOrderIndex};
use crate::prelude::*;
use crate::vesting::VestingBalanceIndex;
use db_core::object::MAX_NESTING;

/// Add to a total, failing where the C++ `fc::safe` throws.
fn add_total(
    totals: &mut BTreeMap<AssetId, ShareType>,
    asset: AssetId,
    amount: ShareType,
) -> Result<(), ChainError> {
    let current = totals.get(&asset).copied().unwrap_or(0);
    let sum = current
        .checked_add(amount)
        .ok_or_else(|| ChainError::Chain("balance total overflows a share type".to_string()))?;
    totals.insert(asset, sum);
    Ok(())
}

impl Database {
    /// `debug_dump()`: a semi-human-readable state dump for tracking down
    /// funds and mismatches in currency allocation.
    pub fn debug_dump(&self) -> Result<(), ChainError> {
        let core_asset_data = self
            .get_core_asset()
            .dynamic_data(self)
            .ok_or_else(|| ChainError::Chain("the core dynamic asset data is missing".to_string()))?;

        let mut total_balances: BTreeMap<AssetId, ShareType> = BTreeMap::new();
        let mut total_debts: BTreeMap<AssetId, ShareType> = BTreeMap::new();
        let mut core_in_orders: ShareType = 0;
        let mut reported_core_in_orders: ShareType = 0;

        let balance_index = self.get_index_type::<AccountBalanceIndex>()?;
        for id in balance_index.indices().primary_ids_in_order() {
            let account_balance = balance_index
                .indices()
                .get(id)
                .expect("the primary index lists existing ids");
            add_total(&mut total_balances, account_balance.asset_type, account_balance.balance)?;
        }
        let settle_index = self.get_index_type::<ForceSettlementIndex>()?;
        for id in settle_index.indices().primary_ids_in_order() {
            let settlement = settle_index.indices().get(id).expect("indexed");
            add_total(
                &mut total_balances,
                settlement.balance.asset_id,
                settlement.balance.amount.get(),
            )?;
        }
        let vesting_index = self.get_index_type::<VestingBalanceIndex>()?;
        for id in vesting_index.indices().primary_ids_in_order() {
            let vesting = vesting_index.indices().get(id).expect("indexed");
            add_total(
                &mut total_balances,
                vesting.balance.asset_id,
                vesting.balance.amount.get(),
            )?;
        }
        let fba_index = self.get_index_type::<FbaAccumulatorSimpleIndex>()?;
        for fba in fba_index.iter() {
            add_total(&mut total_balances, AssetId::default(), fba.accumulated_fba_fees)?;
        }
        let statistics_index = self.get_index_type::<AccountStatisticsIndex>()?;
        for id in statistics_index.indices().primary_ids_in_order() {
            let statistics = statistics_index.indices().get(id).expect("indexed");
            reported_core_in_orders = reported_core_in_orders
                .checked_add(statistics.total_core_in_orders)
                .ok_or_else(|| {
                    ChainError::Chain("core-in-orders total overflows".to_string())
                })?;
        }
        let bids = self.get_index_type::<CollateralBidIndex>()?;
        for id in bids.indices().primary_ids_in_order() {
            let bid = bids.indices().get(id).expect("indexed");
            add_total(
                &mut total_balances,
                bid.inv_swan_price.base.asset_id,
                bid.inv_swan_price.base.amount.get(),
            )?;
        }
        let limit_orders = self.get_index_type::<LimitOrderIndex>()?;
        for id in limit_orders.indices().primary_ids_in_order() {
            let order = limit_orders.indices().get(id).expect("indexed");
            let for_sale = order.amount_for_sale();
            if for_sale.asset_id == AssetId::default() {
                core_in_orders = core_in_orders
                    .checked_add(for_sale.amount.get())
                    .ok_or_else(|| ChainError::Chain("core-in-orders overflows".to_string()))?;
            }
            add_total(&mut total_balances, for_sale.asset_id, for_sale.amount.get())?;
        }
        let call_orders = self.get_index_type::<CallOrderIndex>()?;
        for id in call_orders.indices().primary_ids_in_order() {
            let order = call_orders.indices().get(id).expect("indexed");
            let collateral = order.get_collateral();
            if collateral.asset_id == AssetId::default() {
                core_in_orders = core_in_orders
                    .checked_add(collateral.amount.get())
                    .ok_or_else(|| ChainError::Chain("core-in-orders overflows".to_string()))?;
            }
            add_total(&mut total_balances, collateral.asset_id, collateral.amount.get())?;
            let debt = order.get_debt();
            add_total(&mut total_debts, debt.asset_id, debt.amount.get())?;
        }
        let asset_index = self.get_index_type::<AssetIndex>()?;
        for id in asset_index.indices().primary_ids_in_order() {
            let asset_obj = asset_index.indices().get(id).expect("indexed");
            let dynamic = asset_obj.dynamic_data(self).ok_or_else(|| {
                ChainError::Chain(format!("asset {id} has no dynamic data"))
            })?;
            add_total(&mut total_balances, asset_obj.get_id(), dynamic.accumulated_fees)?;
            add_total(&mut total_balances, AssetId::default(), dynamic.fee_pool)?;
        }
        let htlcs = self.get_index_type::<HtlcIndex>()?;
        for id in htlcs.indices().primary_ids_in_order() {
            let htlc = htlcs.indices().get(id).expect("indexed");
            add_total(&mut total_balances, htlc.transfer.asset_id, htlc.transfer.amount)?;
        }

        let core_total = total_balances.get(&AssetId::default()).copied().unwrap_or(0);
        if core_total != core_asset_data.current_supply {
            return Err(ChainError::Chain(format!(
                "computed balance of CORE mismatch: computed value {core_total} current supply {}",
                core_asset_data.current_supply
            )));
        }
        // The C++ only prints the remaining maps; the port keeps them for a
        // caller that wants them and to keep the same work.
        let _ = (total_debts, core_in_orders, reported_core_in_orders);
        Ok(())
    }

    /// `apply_debug_updates()`: apply the pending debug updates for the head
    /// block id.
    pub fn apply_debug_updates(&mut self) -> Result<(), ChainError> {
        let head_id = self.head_block_id();
        let updates = match self.node_property_object.debug_updates.get(&head_id) {
            Some(updates) => updates.clone(),
            None => return Ok(()),
        };
        for update in &updates {
            debug_apply_update(self, update)?;
        }
        Ok(())
    }

    /// `debug_update(update)`: queue an edit for the head block and re-apply
    /// the block.
    pub fn debug_update(&mut self, update: VariantObject) -> Result<(), ChainError> {
        let head_id = self.head_block_id();
        self.node_property_object
            .debug_updates
            .entry(head_id)
            .or_default()
            .push(update);

        let head_block = self.fetch_block_by_id(&head_id).ok_or_else(|| {
            ChainError::assert("head block is not in the fork or block database")
        })?;

        // What the last block does has been changed by adding to
        // node_property_object, so we have to re-apply it.
        self.pop_block()?;
        self.push_block(&head_block, Database::SKIP_NOTHING)?;
        Ok(())
    }
}

/// `debug_apply_update(db, vo)`: edit one object from a variant object.
///
/// `_action` is one of `create` (unsupported, asserted), `write` (object may
/// exist, is replaced entirely), `update` (object must exist, unspecified
/// fields do not change) or `delete` (object must exist). If `_action` is
/// unspecified, an object with only an id is deleted and anything else is
/// written.
pub fn debug_apply_update(db: &mut Database, vo: &VariantObject) -> Result<(), ChainError> {
    const DB_ACTION_CREATE: u8 = 1;
    const DB_ACTION_WRITE: u8 = 2;
    const DB_ACTION_UPDATE: u8 = 3;
    const DB_ACTION_DELETE: u8 = 4;

    let id_entry = vo
        .find("id")
        .ok_or_else(|| ChainError::assert("debug update has no id"))?;
    let oid = ObjectIdType::from_variant(id_entry.value(), MAX_NESTING)?;

    let mut action = if vo.size() == 1 {
        DB_ACTION_DELETE
    } else {
        DB_ACTION_WRITE
    };
    if let Some(action_entry) = vo.find("_action") {
        let text = action_entry.value().as_string()?;
        match text.as_str() {
            "create" => action = DB_ACTION_CREATE,
            "write" => action = DB_ACTION_WRITE,
            "update" => action = DB_ACTION_UPDATE,
            "delete" => action = DB_ACTION_DELETE,
            _ => {}
        }
    }

    match action {
        DB_ACTION_CREATE => Err(ChainError::assert("create is not supported by debug_update")),
        DB_ACTION_WRITE => {
            let mut failure = None;
            db.modify_object(oid, &mut |obj| {
                let id = obj.id();
                obj.reset_default();
                obj.set_id(id);
                if let Err(error) = obj.from_variant(&vo.as_variant(), MAX_NESTING) {
                    failure = Some(error);
                }
            })?;
            match failure {
                Some(error) => Err(ChainError::from(error)),
                None => Ok(()),
            }
        }
        DB_ACTION_UPDATE => {
            let mut failure = None;
            db.modify_object(oid, &mut |obj| {
                let id = obj.id();
                if let Err(error) = obj.from_variant(&vo.as_variant(), MAX_NESTING) {
                    failure = Some(error);
                }
                obj.set_id(id);
            })?;
            match failure {
                Some(error) => Err(ChainError::from(error)),
                None => Ok(()),
            }
        }
        DB_ACTION_DELETE => {
            db.remove(oid)?;
            Ok(())
        }
        _ => Err(ChainError::assert("invalid debug update action")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountObject;
    use fc_base::variant_object::MutableVariantObject;
    use protocol::types::object_id::ObjectIdType;

    fn account_object(name: &str) -> AccountObject {
        let mut account = AccountObject::default();
        account.name = name.to_string();
        account
    }

    fn variant(fields: &[(&str, Variant)]) -> VariantObject {
        let mut object = MutableVariantObject::new();
        for (key, value) in fields {
            object.push(*key, value.clone());
        }
        object.into_object()
    }

    #[test]
    fn write_update_and_delete_actions() {
        let mut db = Database::new();
        let id = db.insert(Box::new(account_object("alice"))).unwrap();

        // write: the object is reset and filled from the variant.
        debug_apply_update(
            &mut db,
            &variant(&[
                ("id", Variant::from("1.2.0")),
                ("_action", Variant::from("write")),
                ("name", Variant::from("bob")),
            ]),
        )
        .unwrap();
        assert_eq!(db.get::<AccountObject>(id).unwrap().name, "bob");

        // update: unspecified fields do not change.
        debug_apply_update(
            &mut db,
            &variant(&[
                ("id", Variant::from("1.2.0")),
                ("_action", Variant::from("update")),
                ("name", Variant::from("carol")),
            ]),
        )
        .unwrap();
        assert_eq!(db.get::<AccountObject>(id).unwrap().name, "carol");

        // An id-only object deletes.
        debug_apply_update(&mut db, &variant(&[("id", Variant::from("1.2.0"))])).unwrap();
        assert!(db.find_object(id).is_none());
    }

    #[test]
    fn create_is_rejected_and_missing_ids_fail() {
        let mut db = Database::new();
        assert!(matches!(
            debug_apply_update(
                &mut db,
                &variant(&[
                    ("id", Variant::from("1.2.0")),
                    ("_action", Variant::from("create")),
                ])
            ),
            Err(ChainError::Chain(_))
        ));
        assert!(debug_apply_update(&mut db, &variant(&[])).is_err());
        assert!(debug_apply_update(
            &mut db,
            &variant(&[
                ("id", Variant::from("1.2.0")),
                ("_action", Variant::from("delete")),
            ])
        )
        .is_err());
    }

    #[test]
    fn debug_dump_checks_the_core_supply() {
        let mut db = Database::new();
        db.create::<crate::asset::AssetObject, _>(|_| {}).unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        // Everything is zero, so the computed core total matches.
        db.debug_dump().unwrap();

        // A positive current supply no longer matches.
        db.modify::<AssetDynamicDataObject, _>(
            ObjectIdType::new(2, 3, 0).unwrap(),
            |dynamic| dynamic.current_supply = 5,
        )
        .unwrap();
        assert!(matches!(db.debug_dump(), Err(ChainError::Chain(_))));
    }

    #[test]
    fn debug_update_queues_for_the_head_block() {
        let mut db = Database::new();
        db.create::<crate::global::DynamicGlobalPropertyObject, _>(|_| {})
            .unwrap();
        let update = variant(&[("id", Variant::from("1.2.0"))]);
        // No head block: the queue entry is written, then fetching it fails.
        assert!(db.debug_update(update).is_err());
        assert_eq!(db.node_property_object.debug_updates.len(), 1);
    }
}
