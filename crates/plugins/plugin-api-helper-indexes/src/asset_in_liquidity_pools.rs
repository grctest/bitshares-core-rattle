//! `asset_in_liquidity_pools_index`: which liquidity pools hold each asset.
//!
//! Port of `asset_in_liquidity_pools_index` from
//! `libraries/plugins/api_helper_indexes`.
//!
//! It is a secondary index on the liquidity pools. For every pool it records
//! the pool under both `asset_a` and `asset_b`, so the read API can list the
//! pools of an asset without scanning all pools. The C++ uses `fc::flat_map`
//! and `fc::flat_set`; here they are `BTreeMap` and `BTreeSet`.

use std::collections::{BTreeMap, BTreeSet};

use chain_core::defi::LiquidityPoolObject;
use chain_core::prelude::AbstractObject;
use db_core::index::{IndexError, SecondaryIndex};
use db_core::object::Object;
use protocol::types::ids::{AssetId, LiquidityPoolId};

/// `asset_in_liquidity_pools_index`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetInLiquidityPoolsIndex {
    /// `flat_set<liquidity_pool_id_type> empty_set`: returned for an asset
    /// without an entry.
    empty_set: BTreeSet<LiquidityPoolId>,
    /// `flat_map<asset_id_type, flat_set<liquidity_pool_id_type>>`.
    pub asset_in_pools_map: BTreeMap<AssetId, BTreeSet<LiquidityPoolId>>,
}

impl AssetInLiquidityPoolsIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// The C++ `static_cast<const liquidity_pool_object&>(objct)`.
    fn pool_from(object: &dyn Object) -> Result<&LiquidityPoolObject, IndexError> {
        object
            .as_any()
            .downcast_ref::<LiquidityPoolObject>()
            .ok_or(IndexError::WrongObjectType)
    }

    /// `get_liquidity_pools_by_asset(a)`: the pools of an asset, or the empty
    /// set.
    ///
    /// The C++ returns a `const&` into the map; a `RefCell` borrow cannot be
    /// returned by reference, so the set is cloned.
    pub fn get_liquidity_pools_by_asset(&self, asset: AssetId) -> BTreeSet<LiquidityPoolId> {
        self.asset_in_pools_map
            .get(&asset)
            .cloned()
            .unwrap_or_else(|| self.empty_set.clone())
    }

    /// The same lookup by reference, for callers that only iterate.
    pub fn liquidity_pools_by_asset(&self, asset: AssetId) -> &BTreeSet<LiquidityPoolId> {
        self.asset_in_pools_map.get(&asset).unwrap_or(&self.empty_set)
    }
}

impl SecondaryIndex for AssetInLiquidityPoolsIndex {
    fn object_inserted(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let pool = Self::pool_from(object)?;
        let pool_id = pool.get_id();
        // The `[]` operator creates the entry when it is missing, as in C++.
        self.asset_in_pools_map.entry(pool.asset_a).or_default().insert(pool_id);
        self.asset_in_pools_map.entry(pool.asset_b).or_default().insert(pool_id);
        Ok(())
    }

    fn object_removed(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let pool = Self::pool_from(object)?;
        let pool_id = pool.get_id();
        if let Some(pools) = self.asset_in_pools_map.get_mut(&pool.asset_a) {
            pools.remove(&pool_id);
        }
        if let Some(pools) = self.asset_in_pools_map.get_mut(&pool.asset_b) {
            pools.remove(&pool_id);
        }
        // The C++ keeps entries with an empty set to avoid read/write races.
        Ok(())
    }

    fn about_to_modify(&mut self, _before: &dyn Object) -> Result<(), IndexError> {
        // This secondary index has no interest in modifications.
        Ok(())
    }

    fn object_modified(&mut self, _after: &dyn Object) -> Result<(), IndexError> {
        // This secondary index has no interest in modifications.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chain_core::helpers::ShareType;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn pool(instance: u64, a: u64, b: u64) -> LiquidityPoolObject {
        let mut pool = LiquidityPoolObject::default();
        pool.base.id = LiquidityPoolId::new(instance).unwrap().to_object_id();
        pool.asset_a = asset(a);
        pool.asset_b = asset(b);
        pool.balance_a = 1 as ShareType;
        pool.balance_b = 1 as ShareType;
        pool
    }

    #[test]
    fn pools_are_indexed_under_both_assets() {
        let mut index = AssetInLiquidityPoolsIndex::new();
        index.object_inserted(&pool(0, 1, 2)).unwrap();
        index.object_inserted(&pool(1, 2, 3)).unwrap();

        assert_eq!(
            index.get_liquidity_pools_by_asset(asset(1)),
            BTreeSet::from([LiquidityPoolId::new(0).unwrap()])
        );
        assert_eq!(
            index.get_liquidity_pools_by_asset(asset(2)),
            BTreeSet::from([
                LiquidityPoolId::new(0).unwrap(),
                LiquidityPoolId::new(1).unwrap()
            ])
        );
        assert!(index.get_liquidity_pools_by_asset(asset(9)).is_empty());
        assert_eq!(index.liquidity_pools_by_asset(asset(9)), &BTreeSet::new());
    }

    #[test]
    fn removal_keeps_an_empty_entry() {
        let mut index = AssetInLiquidityPoolsIndex::new();
        let entry = pool(0, 1, 2);
        index.object_inserted(&entry).unwrap();
        index.object_removed(&entry).unwrap();

        assert!(index.get_liquidity_pools_by_asset(asset(1)).is_empty());
        assert!(index.asset_in_pools_map.contains_key(&asset(1)));
        assert!(index.asset_in_pools_map.contains_key(&asset(2)));
    }

    #[test]
    fn modifications_are_ignored() {
        let mut index = AssetInLiquidityPoolsIndex::new();
        let entry = pool(0, 1, 2);
        index.object_inserted(&entry).unwrap();
        let mut changed = entry.clone();
        changed.asset_a = asset(3);
        index.about_to_modify(&entry).unwrap();
        index.object_modified(&changed).unwrap();
        // The C++ ignores modifications entirely, so the old mapping stands.
        assert!(index.asset_in_pools_map.contains_key(&asset(1)));
        assert!(!index.asset_in_pools_map.contains_key(&asset(3)));
    }

    #[test]
    fn wrong_object_type_is_rejected() {
        let mut index = AssetInLiquidityPoolsIndex::new();
        let other = chain_core::market::LimitOrderObject::default();
        assert!(matches!(
            index.object_inserted(&other),
            Err(IndexError::WrongObjectType)
        ));
    }
}
