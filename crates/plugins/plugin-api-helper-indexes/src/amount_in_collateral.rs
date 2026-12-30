//! `amount_in_collateral_index`: how much collateral is locked for each asset.
//!
//! Port of `amount_in_collateral_index` from
//! `libraries/plugins/api_helper_indexes/include/graphene/api_helper_indexes/api_helper_indexes.hpp`
//! and `api_helper_indexes.cpp`.
//!
//! It is a secondary index on the call orders: `in_collateral` sums the
//! collateral per collateral asset, and `backing_collateral` sums the same
//! collateral per debt asset (the MPA it backs). The C++ uses `fc::flat_map`,
//! ported as `BTreeMap`.
//!
//! The C++ `share_type` arithmetic can throw `fc::overflow_exception`; here the
//! checked operations report [`IndexError::Callback`] with the same kind of
//! message.

use std::collections::BTreeMap;

use chain_core::helpers::ShareType;
use chain_core::market::CallOrderObject;
use db_core::index::{IndexError, SecondaryIndex};
use db_core::object::Object;
use protocol::types::ids::AssetId;

/// `amount_in_collateral_index`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AmountInCollateralIndex {
    /// `flat_map<asset_id_type, share_type> in_collateral`: collateral per
    /// collateral asset.
    pub in_collateral: BTreeMap<AssetId, ShareType>,
    /// `flat_map<asset_id_type, share_type> backing_collateral`: collateral
    /// per debt asset.
    pub backing_collateral: BTreeMap<AssetId, ShareType>,
}

impl AmountInCollateralIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// The C++ `static_cast<const call_order_object&>(objct)`: the index only
    /// ever sees call orders.
    fn call_order_from(object: &dyn Object) -> Result<&CallOrderObject, IndexError> {
        object
            .as_any()
            .downcast_ref::<CallOrderObject>()
            .ok_or(IndexError::WrongObjectType)
    }

    /// Add one call order to both totals, as `object_inserted` does.
    fn insert_order(&mut self, order: &CallOrderObject) -> Result<(), IndexError> {
        let collateral = order.collateral;
        let current = self.in_collateral.get(&order.collateral_type()).copied().unwrap_or(0);
        let sum = current.checked_add(collateral).ok_or_else(|| {
            IndexError::Callback(format!(
                "collateral overflow: {current} + {collateral} does not fit a share type"
            ))
        })?;
        self.in_collateral.insert(order.collateral_type(), sum);

        let current = self.backing_collateral.get(&order.debt_type()).copied().unwrap_or(0);
        let sum = current.checked_add(collateral).ok_or_else(|| {
            IndexError::Callback(format!(
                "collateral overflow: {current} + {collateral} does not fit a share type"
            ))
        })?;
        self.backing_collateral.insert(order.debt_type(), sum);
        Ok(())
    }

    /// Remove one call order from both totals, as `object_removed` does. The
    /// C++ only subtracts when an entry exists ("should always be true").
    fn remove_order(&mut self, order: &CallOrderObject) {
        if let Some(value) = self.in_collateral.get_mut(&order.collateral_type()) {
            *value -= order.collateral;
        }
        if let Some(value) = self.backing_collateral.get_mut(&order.debt_type()) {
            *value -= order.collateral;
        }
    }

    /// `get_amount_in_collateral(asset)`: 0 when the asset has no entry.
    pub fn get_amount_in_collateral(&self, asset: AssetId) -> ShareType {
        self.in_collateral.get(&asset).copied().unwrap_or(0)
    }

    /// `get_backing_collateral(asset)`: 0 when the asset has no entry.
    pub fn get_backing_collateral(&self, asset: AssetId) -> ShareType {
        self.backing_collateral.get(&asset).copied().unwrap_or(0)
    }
}

impl SecondaryIndex for AmountInCollateralIndex {
    fn object_inserted(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let order = Self::call_order_from(object)?;
        self.insert_order(order)
    }

    fn object_removed(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let order = Self::call_order_from(object)?;
        self.remove_order(order);
        Ok(())
    }

    fn about_to_modify(&mut self, before: &dyn Object) -> Result<(), IndexError> {
        self.object_removed(before)
    }

    fn object_modified(&mut self, after: &dyn Object) -> Result<(), IndexError> {
        self.object_inserted(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chain_core::helpers::ShareType;
    use protocol::asset::asset::{Asset, Price};
    use protocol::types::object_id::ObjectIdType;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn order(instance: u64, collateral: ShareType, collateral_asset: u64, debt_asset: u64) -> CallOrderObject {
        let mut order = CallOrderObject::default();
        order.base.id = ObjectIdType::new(1, 4, instance).unwrap();
        order.collateral = collateral;
        order.call_price = Price::new(
            Asset::new(1, asset(collateral_asset)),
            Asset::new(1, asset(debt_asset)),
        );
        order
    }

    #[test]
    fn totals_sum_per_collateral_and_debt_asset() {
        let mut index = AmountInCollateralIndex::new();
        index.object_inserted(&order(0, 100, 1, 2)).unwrap();
        index.object_inserted(&order(1, 50, 1, 3)).unwrap();
        index.object_inserted(&order(2, 7, 4, 2)).unwrap();

        assert_eq!(index.get_amount_in_collateral(asset(1)), 150);
        assert_eq!(index.get_amount_in_collateral(asset(4)), 7);
        assert_eq!(index.get_backing_collateral(asset(2)), 107);
        assert_eq!(index.get_backing_collateral(asset(3)), 50);
        // Missing assets read as zero, as the C++ find() fallback does.
        assert_eq!(index.get_amount_in_collateral(asset(9)), 0);
        assert_eq!(index.get_backing_collateral(asset(9)), 0);
    }

    #[test]
    fn removal_and_modification_keep_the_totals() {
        let mut index = AmountInCollateralIndex::new();
        let before = order(0, 100, 1, 2);
        index.object_inserted(&before).unwrap();

        // about_to_modify removes the old value; object_modified adds the new.
        index.about_to_modify(&before).unwrap();
        assert_eq!(index.get_amount_in_collateral(asset(1)), 0);
        assert_eq!(index.get_backing_collateral(asset(2)), 0);

        let after = order(0, 30, 1, 2);
        index.object_modified(&after).unwrap();
        assert_eq!(index.get_amount_in_collateral(asset(1)), 30);
        assert_eq!(index.get_backing_collateral(asset(2)), 30);

        index.object_removed(&after).unwrap();
        assert_eq!(index.get_amount_in_collateral(asset(1)), 0);
        assert!(index.in_collateral.contains_key(&asset(1)), "the entry stays, at zero");
    }

    #[test]
    fn overflow_is_reported() {
        let mut index = AmountInCollateralIndex::new();
        index.object_inserted(&order(0, i64::MAX, 1, 2)).unwrap();
        assert!(matches!(
            index.object_inserted(&order(1, 1, 1, 2)),
            Err(IndexError::Callback(_))
        ));
    }

    #[test]
    fn wrong_object_type_is_rejected() {
        let mut index = AmountInCollateralIndex::new();
        let other = chain_core::global::ChainPropertyObject::default();
        assert!(matches!(
            index.object_inserted(&other),
            Err(IndexError::WrongObjectType)
        ));
    }
}
