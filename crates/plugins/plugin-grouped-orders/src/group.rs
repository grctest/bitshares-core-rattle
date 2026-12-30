//! The grouped limit-order book: `limit_order_group_key`,
//! `limit_order_group_data` and `limit_order_group_index`.
//!
//! Port of `libraries/plugins/grouped_orders/include/graphene/grouped_orders/grouped_orders_plugin.hpp`
//! and the `limit_order_group_index` of `grouped_orders_plugin.cpp`.
//!
//! For each tracked group (a percentage, where 1 means 0.01%) the index keeps
//! one entry per price range of a market: the lowest price of the range, the
//! highest price seen in it, and the total amount for sale. The ranges are keyed
//! by [`LimitOrderGroupKey`], whose `Ord` is the C++ `operator<`: group
//! ascending, then price *descending* (the limit-order index order).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chain_core::helpers::ShareType;
use chain_core::market::{LimitOrderObject, PriceOrd};
use chain_core::prelude::SecondaryIndex;
use db_core::index::IndexError;
use db_core::object::Object;
use protocol::asset::asset::{Price, Ratio};
use fc_base::variant::ToVariant;

/// `GRAPHENE_100_PERCENT`: the denominator of the group percentages.
pub const GRAPHENE_100_PERCENT: u16 = 10_000;

/// `wlog!` from `fc_base`, with the default logger looked up here: the
/// library's convenience macro names `fc_base::log::Logger`, which is not
/// re-exported.
macro_rules! wlog {
    ($format:expr $(, ($key:expr, $value:expr))* $(,)?) => {{
        let logger = ::fc_base::log::logger::Logger::get("default");
        ::fc_base::fc_wlog!(logger, $format $(, ($key, $value))*);
    }};
}

/// `ratio_type( GRAPHENE_100_PERCENT + group, GRAPHENE_100_PERCENT )`.
fn group_ratio(group: u16) -> Ratio {
    Ratio::new(i32::from(GRAPHENE_100_PERCENT + group), i32::from(GRAPHENE_100_PERCENT))
}

/// `limit_order_group_key`: a group percentage and the lowest price of a
/// range.
#[derive(Clone, Copy, Debug, Default)]
pub struct LimitOrderGroupKey {
    /// `uint16_t group`: the percentage, 1 means 1 / 10000.
    pub group: u16,
    /// `price min_price`.
    pub min_price: Price,
}

impl LimitOrderGroupKey {
    /// The C++ constructor.
    pub fn new(group: u16, min_price: Price) -> Self {
        LimitOrderGroupKey { group, min_price }
    }
}

impl PartialEq for LimitOrderGroupKey {
    /// `std::tie( a.group, a.min_price ) == std::tie( b.group, b.min_price )`.
    fn eq(&self, other: &Self) -> bool {
        self.group == other.group && self.min_price == other.min_price
    }
}

impl Eq for LimitOrderGroupKey {}

impl PartialOrd for LimitOrderGroupKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LimitOrderGroupKey {
    /// The C++ `operator<`:
    /// `std::tie( a.group, b.min_price ) < std::tie( b.group, a.min_price )`,
    /// i.e. group ascending and price descending (as the limit-order index).
    fn cmp(&self, other: &Self) -> Ordering {
        self.group.cmp(&other.group).then_with(|| {
            PriceOrd(other.min_price).cmp(&PriceOrd(self.min_price))
        })
    }
}

/// `limit_order_group_data`: the highest price of a range and the total amount
/// for sale in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LimitOrderGroupData {
    /// `price max_price`.
    pub max_price: Price,
    /// `share_type total_for_sale`: the asset id is `min_price.base.asset_id`.
    pub total_for_sale: ShareType,
}

impl LimitOrderGroupData {
    /// The C++ constructor.
    pub fn new(max_price: Price, total_for_sale: ShareType) -> Self {
        LimitOrderGroupData {
            max_price,
            total_for_sale,
        }
    }
}

/// `limit_order_group_index`: a secondary index on the limit orders that
/// maintains the grouped order book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitOrderGroupIndex {
    /// `flat_set<uint16_t> _tracked_groups`.
    tracked_groups: BTreeSet<u16>,
    /// `map< limit_order_group_key, limit_order_group_data > _og_data`.
    og_data: BTreeMap<LimitOrderGroupKey, LimitOrderGroupData>,
}

impl LimitOrderGroupIndex {
    /// The C++ constructor, which takes the tracked groups.
    pub fn new(tracked_groups: BTreeSet<u16>) -> Self {
        LimitOrderGroupIndex {
            tracked_groups,
            og_data: BTreeMap::new(),
        }
    }

    /// `get_tracked_groups()`.
    pub fn get_tracked_groups(&self) -> &BTreeSet<u16> {
        &self.tracked_groups
    }

    /// Replace the tracked groups. The C++ sets them once in the constructor;
    /// the database registers a `Default` secondary index, so they are set
    /// right after registration instead.
    pub fn set_tracked_groups(&mut self, tracked_groups: BTreeSet<u16>) {
        self.tracked_groups = tracked_groups;
    }

    /// `get_order_groups()`.
    pub fn get_order_groups(&self) -> &BTreeMap<LimitOrderGroupKey, LimitOrderGroupData> {
        &self.og_data
    }

    /// The C++ `static_cast<const limit_order_object&>(objct)`.
    fn order_from(object: &dyn Object) -> Result<&LimitOrderObject, IndexError> {
        object
            .as_any()
            .downcast_ref::<LimitOrderObject>()
            .ok_or(IndexError::WrongObjectType)
    }

    /// The C++ `create_ogo` lambda: insert a range holding one order.
    fn create_group(&mut self, group: u16, price: Price, for_sale: ShareType) {
        self.og_data.insert(
            LimitOrderGroupKey::new(group, price),
            LimitOrderGroupData::new(price, for_sale),
        );
    }

    /// The body of `object_inserted`.
    fn insert_order(&mut self, o: &LimitOrderObject) {
        let groups: Vec<u16> = self.tracked_groups.iter().copied().collect();
        for group in groups {
            // If the map is empty, insert this order, not capped.
            if self.og_data.is_empty() {
                self.create_group(group, o.sell_price, o.for_sale);
                continue;
            }

            // Cap the price.
            let mut capped_price = o.sell_price;
            let max = o.sell_price.max_price();
            let min = o.sell_price.min_price();
            let mut capped_max = false;
            let mut capped_min = false;
            if o.sell_price > max {
                capped_price = max;
                capped_max = true;
            } else if o.sell_price < min {
                capped_price = min;
                capped_min = true;
            }

            // Find the range next to this order.
            let key = LimitOrderGroupKey::new(group, capped_price);
            let lower = self
                .og_data
                .range(key..)
                .next()
                .map(|(found_key, found_data)| (*found_key, *found_data));
            let mut check_previous = false;
            if let Some((found_key, found_data)) = lower {
                if found_key.group != group
                    || found_key.min_price.base.asset_id != o.sell_price.base.asset_id
                    || found_key.min_price.quote.asset_id != o.sell_price.quote.asset_id
                {
                    // Not the same market or group type.
                    check_previous = true;
                } else {
                    // Same market and group type.
                    let mut update_max = false;
                    if capped_price > found_data.max_price {
                        // Implies found_key.min_price <= max_price < max.
                        update_max = true;
                        let max_price = &found_key.min_price * &group_ratio(group);
                        if capped_price > max_price {
                            // The new order is out of range.
                            check_previous = true;
                        }
                    }
                    if !check_previous {
                        // The new order is within the range.
                        if capped_min && o.sell_price < found_key.min_price {
                            // Update the range's min price: the order is below
                            // it and even lower.
                            let data = LimitOrderGroupData::new(
                                found_data.max_price,
                                o.for_sale + found_data.total_for_sale,
                            );
                            self.og_data.remove(&found_key);
                            self.og_data
                                .insert(LimitOrderGroupKey::new(group, o.sell_price), data);
                        } else {
                            let entry = self
                                .og_data
                                .get_mut(&found_key)
                                .expect("the lower bound entry exists");
                            if update_max || (capped_max && o.sell_price > entry.max_price) {
                                // Store the real price, not the capped one.
                                entry.max_price = o.sell_price;
                            }
                            entry.total_for_sale += o.for_sale;
                        }
                    }
                }
            } else {
                // lower_bound is end(): there is no next range.
                check_previous = true;
            }

            if check_previous {
                let previous = self
                    .og_data
                    .range(..key)
                    .next_back()
                    .map(|(prev_key, prev_data)| (*prev_key, *prev_data));
                let Some((prev_key, prev_data)) = previous else {
                    // No previous range.
                    self.create_group(group, o.sell_price, o.for_sale);
                    continue;
                };
                if prev_key.group != group
                    || prev_key.min_price.base.asset_id != o.sell_price.base.asset_id
                    || prev_key.min_price.quote.asset_id != o.sell_price.quote.asset_id
                {
                    // Not the same market or group type.
                    self.create_group(group, o.sell_price, o.for_sale);
                } else {
                    // Same market and group type. Due to the lower bound,
                    // capped_price < prev_key.min_price always holds.
                    let min_price = &prev_data.max_price / &group_ratio(group);
                    if capped_price < min_price {
                        // The new order is out of range.
                        self.create_group(group, o.sell_price, o.for_sale);
                    } else if capped_max && o.sell_price >= prev_key.min_price {
                        // The range is above max and the new price is higher.
                        let entry = self
                            .og_data
                            .get_mut(&prev_key)
                            .expect("the previous entry exists");
                        if o.sell_price > entry.max_price {
                            entry.max_price = o.sell_price;
                        }
                        entry.total_for_sale += o.for_sale;
                    } else {
                        // The new order is within the range.
                        let data = LimitOrderGroupData::new(
                            prev_data.max_price,
                            o.for_sale + prev_data.total_for_sale,
                        );
                        self.og_data.remove(&prev_key);
                        self.og_data
                            .insert(LimitOrderGroupKey::new(group, o.sell_price), data);
                    }
                }
            }
        }
    }

    /// Log one order as the C++ `${o}` does.
    fn log_order(message: &str, o: &LimitOrderObject) {
        let detail = o
            .to_variant(2)
            .unwrap_or(fc_base::variant::Variant::Null);
        wlog!(message, ("o", &detail));
    }

    /// `remove_order(o, remove_empty)`.
    fn remove_order(&mut self, o: &LimitOrderObject, remove_empty: bool) {
        let groups: Vec<u16> = self.tracked_groups.iter().copied().collect();
        for group in groups {
            // Find the range that should contain this order.
            let key = LimitOrderGroupKey::new(group, o.sell_price);
            let found = self
                .og_data
                .range(key..)
                .next()
                .map(|(found_key, found_data)| (*found_key, *found_data));
            match found {
                Some((found_key, found_data))
                    if found_key.group == group
                        && found_key.min_price.base.asset_id == o.sell_price.base.asset_id
                        && found_key.min_price.quote.asset_id == o.sell_price.quote.asset_id
                        && found_data.max_price >= o.sell_price =>
                {
                    if found_data.total_for_sale < o.for_sale {
                        // Should not happen.
                        Self::log_order(
                            "can not find the order group containing order for removing (amount dismatch): ${o}",
                            o,
                        );
                    } else if !remove_empty || found_data.total_for_sale > o.for_sale {
                        self.og_data
                            .get_mut(&found_key)
                            .expect("the range exists")
                            .total_for_sale -= o.for_sale;
                    } else {
                        // It is the only order in the range.
                        self.og_data.remove(&found_key);
                    }
                }
                _ => {
                    // Should not happen.
                    Self::log_order(
                        "can not find the order group containing order for removing (price dismatch): ${o}",
                        o,
                    );
                }
            }
        }
    }
}

impl SecondaryIndex for LimitOrderGroupIndex {
    fn object_inserted(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let order = Self::order_from(object)?;
        self.insert_order(order);
        Ok(())
    }

    fn object_removed(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let order = Self::order_from(object)?;
        self.remove_order(order, true);
        Ok(())
    }

    fn about_to_modify(&mut self, before: &dyn Object) -> Result<(), IndexError> {
        let order = Self::order_from(before)?;
        self.remove_order(order, false);
        Ok(())
    }

    fn object_modified(&mut self, after: &dyn Object) -> Result<(), IndexError> {
        self.object_inserted(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chain_core::market::LimitOrderIndex;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;
    use protocol::types::object_id::ObjectIdType;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn price(base: i64, quote: i64) -> Price {
        Price::new(Asset::new(base, asset(1)), Asset::new(quote, asset(2)))
    }

    fn order(instance: u64, for_sale: i64, p: Price) -> LimitOrderObject {
        let mut order = LimitOrderObject::default();
        order.base.id = ObjectIdType::new(1, 7, instance).unwrap();
        order.for_sale = for_sale;
        order.sell_price = p;
        order
    }

    #[test]
    fn key_orders_by_group_then_descending_price() {
        let mut keys = vec![
            LimitOrderGroupKey::new(10, price(1, 1)),
            LimitOrderGroupKey::new(10, price(3, 1)),
            LimitOrderGroupKey::new(5, price(2, 1)),
            LimitOrderGroupKey::new(10, price(2, 1)),
        ];
        keys.sort();
        assert_eq!(
            keys,
            vec![
                LimitOrderGroupKey::new(5, price(2, 1)),
                LimitOrderGroupKey::new(10, price(3, 1)),
                LimitOrderGroupKey::new(10, price(2, 1)),
                LimitOrderGroupKey::new(10, price(1, 1)),
            ]
        );
    }

    #[test]
    fn key_equality_uses_price_equality() {
        // 1/2 and 2/4 are the same ratio.
        assert_eq!(
            LimitOrderGroupKey::new(10, price(1, 2)),
            LimitOrderGroupKey::new(10, price(2, 4))
        );
        assert_ne!(
            LimitOrderGroupKey::new(10, price(1, 2)),
            LimitOrderGroupKey::new(11, price(1, 2))
        );
    }

    #[test]
    fn an_empty_index_gets_one_range_per_group() {
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([10, 100]));
        index.object_inserted(&order(0, 50, price(2, 1))).unwrap();
        let groups = index.get_order_groups();
        assert_eq!(groups.len(), 2);
        for group in [10u16, 100] {
            let data = groups
                .get(&LimitOrderGroupKey::new(group, price(2, 1)))
                .unwrap();
            assert_eq!(data.max_price, price(2, 1));
            assert_eq!(data.total_for_sale, 50);
        }
    }

    #[test]
    fn orders_within_a_range_merge() {
        // 1% group: a 2/1 order and a 2.01/1 order are within 1%.
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([100]));
        index.object_inserted(&order(0, 50, price(2, 1))).unwrap();
        index.object_inserted(&order(1, 30, price(201, 100))).unwrap();
        let groups = index.get_order_groups();
        assert_eq!(groups.len(), 1);
        let (key, data) = groups.iter().next().unwrap();
        assert_eq!(key.min_price, price(2, 1));
        assert_eq!(data.max_price, price(201, 100));
        assert_eq!(data.total_for_sale, 80);
    }

    #[test]
    fn orders_outside_a_range_start_a_new_one() {
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([100]));
        index.object_inserted(&order(0, 50, price(2, 1))).unwrap();
        // 10% above 2/1: out of the 1% range.
        index.object_inserted(&order(1, 30, price(220, 100))).unwrap();
        let groups = index.get_order_groups();
        assert_eq!(groups.len(), 2);
        // The lower price is the first key's min_price.
        let keys: Vec<_> = groups.keys().copied().collect();
        assert_eq!(keys[0].min_price, price(220, 100));
        assert_eq!(keys[1].min_price, price(2, 1));
        assert_eq!(groups.values().map(|d| d.total_for_sale).sum::<i64>(), 80);
    }

    #[test]
    fn a_lower_order_moves_the_range_minimum() {
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([100]));
        index.object_inserted(&order(0, 50, price(2, 1))).unwrap();
        index.object_inserted(&order(1, 30, price(199, 100))).unwrap();
        let groups = index.get_order_groups();
        assert_eq!(groups.len(), 1);
        let (key, data) = groups.iter().next().unwrap();
        assert_eq!(key.min_price, price(199, 100));
        assert_eq!(data.max_price, price(2, 1));
        assert_eq!(data.total_for_sale, 80);
    }

    #[test]
    fn removing_subtracts_then_erases() {
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([100]));
        let first = order(0, 50, price(2, 1));
        let second = order(1, 30, price(201, 100));
        index.object_inserted(&first).unwrap();
        index.object_inserted(&second).unwrap();
        assert_eq!(index.get_order_groups().len(), 1);

        index.object_removed(&second).unwrap();
        let groups = index.get_order_groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups.values().next().unwrap().total_for_sale, 50);

        index.object_removed(&first).unwrap();
        assert!(index.get_order_groups().is_empty());
    }

    #[test]
    fn modify_replaces_the_order() {
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([100]));
        let before = order(0, 50, price(2, 1));
        index.object_inserted(&before).unwrap();
        index.about_to_modify(&before).unwrap();
        // The range stays (remove_empty is false).
        assert_eq!(index.get_order_groups().len(), 1);
        assert_eq!(
            index.get_order_groups().values().next().unwrap().total_for_sale,
            0
        );

        let mut after = before.clone();
        after.for_sale = 20;
        index.object_modified(&after).unwrap();
        assert_eq!(
            index.get_order_groups().values().next().unwrap().total_for_sale,
            20
        );
    }

    #[test]
    fn wrong_object_type_is_rejected() {
        let mut index = LimitOrderGroupIndex::new(BTreeSet::from([100]));
        let other = chain_core::defi::LiquidityPoolObject::default();
        assert!(matches!(
            index.object_inserted(&other),
            Err(IndexError::WrongObjectType)
        ));
    }

    #[test]
    fn the_index_works_on_a_primary_index() {
        use db_core::index::PrimaryIndex;
        use db_core::undo_database::UndoDatabase;

        let mut primary = PrimaryIndex::new(LimitOrderIndex::new());
        let mut undo = UndoDatabase::new();
        undo.enable();
        primary.add_secondary_index(LimitOrderGroupIndex::new(BTreeSet::from([100])));

        let p = price(2, 1);
        let id = primary
            .insert(Box::new(order(0, 50, p)), &mut undo)
            .unwrap();
        let secondary = primary
            .get_secondary_index::<LimitOrderGroupIndex>()
            .unwrap();
        assert_eq!(secondary.get_order_groups().len(), 1);

        primary
            .modify(
                id,
                &mut |obj| {
                    let typed = obj.as_any_mut().downcast_mut::<LimitOrderObject>().unwrap();
                    typed.for_sale = 10;
                },
                &mut undo,
            )
            .unwrap();
        let secondary = primary
            .get_secondary_index::<LimitOrderGroupIndex>()
            .unwrap();
        assert_eq!(
            secondary.get_order_groups().values().next().unwrap().total_for_sale,
            10
        );

        primary.remove(id, &mut undo).unwrap();
        let secondary = primary
            .get_secondary_index::<LimitOrderGroupIndex>()
            .unwrap();
        assert!(secondary.get_order_groups().is_empty());
    }
}
