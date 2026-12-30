//! Market objects: limit orders, call orders, force settlements and
//! collateral bids.
//!
//! Ported from `market_object.hpp`. The matching engine in
//! `market_object.cpp` (the `get_max_debt_to_cover` price search) lives in
//! [`crate::db_market`], so only the order state and its indices are here.

use std::cmp::{Ordering, Reverse};
use std::hash::{Hash, Hasher};

use chain_types::impl_ids::CollateralBidKind;
use protocol::asset::asset::{asset_div, mul_asset_price, Asset, Price};
use protocol::asset::market::{CreateTakeProfitOrderAction, LimitOrderAutoAction};
use protocol::types::ids::{
    AccountId, AssetId, CallOrderKind, ForceSettlementKind, LimitOrderId, LimitOrderKind,
};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{ShareType, TimePointSec, Uint128};
use crate::prelude::*;

/// A [`Price`] with a total order matching the C++ `operator<`.
///
/// `Price` only has `PartialOrd` in the workspace; its comparison never
/// returns `None` (it compares the two cross products), so `Ord` can use it.
/// Equality is the comparator's equivalence, as in a boost ordered index.
#[derive(Clone, Copy, Debug, Default)]
pub struct PriceOrd(pub Price);

impl PartialEq for PriceOrd {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for PriceOrd {}

impl PartialOrd for PriceOrd {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PriceOrd {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.partial_cmp(&other.0).unwrap_or(Ordering::Equal)
    }
}

impl Hash for PriceOrd {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let base = self.0.base;
        let quote = self.0.quote;
        base.asset_id.hash(state);
        quote.asset_id.hash(state);
        // Hash the reduced fraction so that comparator-equal prices agree.
        // Valid prices have positive amounts.
        let b = base.amount.get();
        let q = quote.amount.get();
        let g = gcd(b.unsigned_abs(), q.unsigned_abs());
        if g == 0 {
            (b, q).hash(state);
        } else {
            (b / g as i64, q / g as i64).hash(state);
        }
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

crate::chain_object! {
    /// `limit_order_object`: an offer to sell an asset at a price.
    pub struct LimitOrderObject: LimitOrderKind {
        expiration: TimePointSec,
        seller: AccountId,
        for_sale: ShareType,
        sell_price: Price,
        filled_amount: Uint128,
        deferred_fee: ShareType,
        deferred_paid_fee: Asset,
        is_settled_debt: bool = false,
        on_fill: Vec<LimitOrderAutoAction>,
        take_profit_order_id: Option<LimitOrderId>,
    }
}

impl LimitOrderObject {
    /// `get_take_profit_action()`: the first automatic action, which the C++
    /// asserts is a take-profit action.
    pub fn get_take_profit_action(&self) -> &CreateTakeProfitOrderAction {
        let action = self.on_fill.first().expect("the order has an automatic action");
        match action {
            LimitOrderAutoAction::CreateTakeProfitOrder(action) => action,
        }
    }

    /// `get_market()`: the two asset ids, smaller first.
    pub fn get_market(&self) -> (AssetId, AssetId) {
        let mut pair = (self.sell_price.base.asset_id, self.sell_price.quote.asset_id);
        if pair.0 > pair.1 {
            std::mem::swap(&mut pair.0, &mut pair.1);
        }
        pair
    }

    /// `amount_for_sale()`.
    pub fn amount_for_sale(&self) -> Asset {
        Asset::new(self.for_sale, self.sell_price.base.asset_id)
    }

    /// `amount_to_receive()`.
    pub fn amount_to_receive(&self) -> Asset {
        mul_asset_price(&self.amount_for_sale(), &self.sell_price)
            .expect("a limit order price converts its base asset")
    }

    /// `sell_asset_id()`.
    pub fn sell_asset_id(&self) -> AssetId {
        self.sell_price.base.asset_id
    }

    /// `receive_asset_id()`.
    pub fn receive_asset_id(&self) -> AssetId {
        self.sell_price.quote.asset_id
    }
}

crate::chain_object! {
    /// `call_order_object`: a borrower's collateral and debt.
    pub struct CallOrderObject: CallOrderKind {
        borrower: AccountId,
        collateral: ShareType,
        debt: ShareType,
        call_price: Price,
        target_collateral_ratio: Option<u16>,
    }
}

impl CallOrderObject {
    /// `get_collateral()`.
    pub fn get_collateral(&self) -> Asset {
        Asset::new(self.collateral, self.call_price.base.asset_id)
    }

    /// `get_debt()`.
    pub fn get_debt(&self) -> Asset {
        Asset::new(self.debt, self.debt_type())
    }

    /// `amount_to_receive()`.
    pub fn amount_to_receive(&self) -> Asset {
        self.get_debt()
    }

    /// `debt_type()`.
    pub fn debt_type(&self) -> AssetId {
        self.call_price.quote.asset_id
    }

    /// `collateral_type()`.
    pub fn collateral_type(&self) -> AssetId {
        self.call_price.base.asset_id
    }

    /// `collateralization()`: collateral divided by debt.
    pub fn collateralization(&self) -> Price {
        asset_div(&self.get_collateral(), &self.get_debt())
            .expect("a call order's collateral and debt assets differ")
    }

    /// `get_market()`.
    pub fn get_market(&self) -> (AssetId, AssetId) {
        let mut pair = (self.call_price.base.asset_id, self.call_price.quote.asset_id);
        if pair.0 > pair.1 {
            std::mem::swap(&mut pair.0, &mut pair.1);
        }
        pair
    }

    // `get_max_debt_to_cover` is part of the market engine and is ported in
    // `db_market.rs` (from `market_object.cpp`).
}

crate::chain_object! {
    /// `force_settlement_object`: a bitasset settlement waiting for its date.
    pub struct ForceSettlementObject: ForceSettlementKind {
        owner: AccountId,
        balance: Asset,
        settlement_date: TimePointSec,
    }
}

impl ForceSettlementObject {
    /// `settlement_asset_id()`.
    pub fn settlement_asset_id(&self) -> AssetId {
        self.balance.asset_id
    }
}

crate::chain_object! {
    /// `collateral_bid_object`: a bid for collateral after a black swan.
    pub struct CollateralBidObject: CollateralBidKind {
        bidder: AccountId,
        inv_swan_price: Price,
    }
}

impl CollateralBidObject {
    /// `get_additional_collateral()`.
    pub fn get_additional_collateral(&self) -> Asset {
        self.inv_swan_price.base
    }

    /// `get_debt_covered()`.
    pub fn get_debt_covered(&self) -> Asset {
        self.inv_swan_price.quote
    }

    /// `debt_type()`.
    pub fn debt_type(&self) -> AssetId {
        self.inv_swan_price.quote.asset_id
    }
}

/// The key of a price index ordered with `std::greater<price>`.
pub type DescendingPriceKey = (Reverse<PriceOrd>, ObjectIdType);

/// The key of the limit order price index: descending price, ascending id.
pub type LimitOrderPriceKey = (Reverse<PriceOrd>, ObjectIdType);

/// The key of the limit order account/price index.
pub type LimitOrderAccountPriceKey = (AccountId, Reverse<PriceOrd>, ObjectIdType);

/// The key of the limit order settled-debt index.
pub type LimitOrderSettledDebtKey = (bool, AssetId, ObjectIdType);

crate::index_spec!(ByLimitOrderExpiration for LimitOrderObject: (TimePointSec, ObjectIdType), OrderedUnique, "by_expiration", |o| (o.expiration, o.base.id));
crate::index_spec!(ByLimitOrderPrice for LimitOrderObject: LimitOrderPriceKey, OrderedUnique, "by_price", |o| (Reverse(PriceOrd(o.sell_price)), o.base.id));
crate::index_spec!(ByLimitOrderSettledDebt for LimitOrderObject: LimitOrderSettledDebtKey, OrderedUnique, "by_is_settled_debt", |o| (o.is_settled_debt, o.receive_asset_id(), o.base.id));
crate::index_spec!(ByLimitOrderAccount for LimitOrderObject: (AccountId, ObjectIdType), OrderedUnique, "by_account", |o| (o.seller, o.base.id));
crate::index_spec!(ByLimitOrderAccountPrice for LimitOrderObject: LimitOrderAccountPriceKey, OrderedUnique, "by_account_price", |o| (o.seller, Reverse(PriceOrd(o.sell_price)), o.base.id));

crate::prelude::multi_index! {
    /// `limit_order_multi_index_type`.
    pub struct LimitOrderIndices for LimitOrderObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_expiration: ordered_unique<(TimePointSec, ObjectIdType)> = ByLimitOrderExpiration,
        by_price: ordered_unique<LimitOrderPriceKey> = ByLimitOrderPrice,
        by_is_settled_debt: ordered_unique<LimitOrderSettledDebtKey> = ByLimitOrderSettledDebt,
        by_account: ordered_unique<(AccountId, ObjectIdType)> = ByLimitOrderAccount,
        by_account_price: ordered_unique<LimitOrderAccountPriceKey> = ByLimitOrderAccountPrice,
    }
}

/// `limit_order_index`.
db_core::concrete_generic_index!(LimitOrderIndex, LimitOrderObject, LimitOrderIndices);

crate::index_spec!(ByCallOrderPrice for CallOrderObject: (PriceOrd, ObjectIdType), OrderedUnique, "by_price", |o| (PriceOrd(o.call_price), o.base.id));
crate::index_spec!(ByCallOrderAccount for CallOrderObject: (AccountId, AssetId), OrderedUnique, "by_account", |o| (o.borrower, o.debt_type()));
crate::index_spec!(ByCallOrderCollateral for CallOrderObject: (PriceOrd, ObjectIdType), OrderedUnique, "by_collateral", |o| (PriceOrd(o.collateralization()), o.base.id));

crate::prelude::multi_index! {
    /// `call_order_multi_index_type`.
    pub struct CallOrderIndices for CallOrderObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_price: ordered_unique<(PriceOrd, ObjectIdType)> = ByCallOrderPrice,
        by_account: ordered_unique<(AccountId, AssetId)> = ByCallOrderAccount,
        by_collateral: ordered_unique<(PriceOrd, ObjectIdType)> = ByCallOrderCollateral,
    }
}

/// `call_order_index`.
db_core::concrete_generic_index!(CallOrderIndex, CallOrderObject, CallOrderIndices);

crate::index_spec!(ByForceSettlementAccount for ForceSettlementObject: (AccountId, ObjectIdType), OrderedUnique, "by_account", |o| (o.owner, o.base.id));
crate::index_spec!(ByForceSettlementExpiration for ForceSettlementObject: (AssetId, TimePointSec, ObjectIdType), OrderedUnique, "by_expiration", |o| (o.settlement_asset_id(), o.settlement_date, o.base.id));

crate::prelude::multi_index! {
    /// `force_settlement_object_multi_index_type`.
    pub struct ForceSettlementIndices for ForceSettlementObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_unique<(AccountId, ObjectIdType)> = ByForceSettlementAccount,
        by_expiration: ordered_unique<(AssetId, TimePointSec, ObjectIdType)> = ByForceSettlementExpiration,
    }
}

/// `force_settlement_index`.
db_core::concrete_generic_index!(ForceSettlementIndex, ForceSettlementObject, ForceSettlementIndices);

crate::index_spec!(ByCollateralBidAccount for CollateralBidObject: (AssetId, AccountId), OrderedUnique, "by_account", |o| (o.debt_type(), o.bidder));
crate::index_spec!(ByCollateralBidPrice for CollateralBidObject: (AssetId, DescendingPriceKey), OrderedUnique, "by_price", |o| (o.debt_type(), (Reverse(PriceOrd(o.inv_swan_price)), o.base.id)));

crate::prelude::multi_index! {
    /// `collateral_bid_object_multi_index_type`.
    pub struct CollateralBidIndices for CollateralBidObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_unique<(AssetId, AccountId)> = ByCollateralBidAccount,
        by_price: ordered_unique<(AssetId, DescendingPriceKey)> = ByCollateralBidPrice,
    }
}

/// `collateral_bid_index`.
db_core::concrete_generic_index!(CollateralBidIndex, CollateralBidObject, CollateralBidIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn asset(amount: i64, instance: u64) -> Asset {
        Asset::new(amount, AssetId::new(instance).unwrap())
    }

    fn price(base: i64, quote: i64) -> Price {
        Price::new(asset(base, 1), asset(quote, 2))
    }

    #[test]
    fn default_ids() {
        assert_eq!(LimitOrderObject::default().base.id.to_string(), "1.7.0");
        assert_eq!(CallOrderObject::default().base.id.to_string(), "1.8.0");
        assert_eq!(ForceSettlementObject::default().base.id.to_string(), "1.4.0");
        assert_eq!(CollateralBidObject::default().base.id.to_string(), "2.17.0");
    }

    #[test]
    fn limit_order_helpers() {
        let mut order = LimitOrderObject::default();
        order.for_sale = 10;
        order.sell_price = price(1, 2);
        order.on_fill.push(LimitOrderAutoAction::default());
        assert_eq!(order.amount_for_sale(), asset(10, 1));
        assert_eq!(order.amount_to_receive(), asset(20, 2));
        assert_eq!(order.sell_asset_id(), AssetId::new(1).unwrap());
        assert_eq!(order.receive_asset_id(), AssetId::new(2).unwrap());
        assert_eq!(
            order.get_market(),
            (AssetId::new(1).unwrap(), AssetId::new(2).unwrap())
        );
        assert_eq!(order.get_take_profit_action().size_percent, 10_000);
    }

    #[test]
    fn limit_order_price_index_descends() {
        let mut indices = LimitOrderIndices::new();
        let mut low = LimitOrderObject::default();
        low.sell_price = price(1, 1);
        let low_id = indices.insert_object(low).unwrap();

        let mut high = LimitOrderObject::default();
        high.base.id = ObjectIdType::new(1, 7, 1).unwrap();
        high.sell_price = price(2, 1);
        let high_id = indices.insert_object(high).unwrap();

        let order: Vec<_> = indices
            .by_price
            .keys()
            .map(|(price, id)| (*id, *price))
            .collect();
        assert_eq!(order[0].0, high_id, "the greater price comes first");
        assert_eq!(order[1].0, low_id);
    }

    #[test]
    fn limit_order_account_price_orders_account_then_descending_price() {
        let mut indices = LimitOrderIndices::new();
        let seller = AccountId::new(1).unwrap();
        let mut first = LimitOrderObject::default();
        first.seller = seller;
        first.sell_price = price(1, 1);
        let first_id = indices.insert_object(first).unwrap();
        let mut second = LimitOrderObject::default();
        second.base.id = ObjectIdType::new(1, 7, 1).unwrap();
        second.seller = seller;
        second.sell_price = price(3, 1);
        let second_id = indices.insert_object(second).unwrap();

        let ids: Vec<_> = indices
            .by_account_price
            .keys()
            .map(|(_, _, id)| *id)
            .collect();
        assert_eq!(ids, vec![second_id, first_id]);
    }

    #[test]
    fn limit_order_round_trips() {
        let mut order = LimitOrderObject::default();
        order.base.id = ObjectIdType::new(1, 7, 4).unwrap();
        order.sell_price = price(3, 4);
        order.filled_amount = Uint128::new(12);
        order.on_fill.push(LimitOrderAutoAction::default());
        let bytes = pack(&order).unwrap();
        assert_eq!(unpack::<LimitOrderObject>(&bytes).unwrap(), order);
        let variant = order.to_variant(20).unwrap();
        assert_eq!(
            <LimitOrderObject as FromVariant>::from_variant(&variant, 20).unwrap(),
            order
        );
    }

    #[test]
    fn call_order_indices() {
        let mut indices = CallOrderIndices::new();
        let mut order = CallOrderObject::default();
        order.borrower = AccountId::new(1).unwrap();
        order.collateral = 300;
        order.debt = 100;
        order.call_price = price(3, 1);
        let id = indices.insert_object(order.clone()).unwrap();
        assert_eq!(
            indices
                .by_account
                .find(&(AccountId::new(1).unwrap(), AssetId::new(2).unwrap())),
            Some(&id)
        );
        assert_eq!(indices.by_price.find(&(PriceOrd(order.call_price), id)), Some(&id));
        assert_eq!(
            indices
                .by_collateral
                .find(&(PriceOrd(order.collateralization()), id)),
            Some(&id)
        );
    }

    #[test]
    fn force_settlement_and_collateral_bid_indices() {
        let mut settlements = ForceSettlementIndices::new();
        let mut settlement = ForceSettlementObject::default();
        settlement.owner = AccountId::new(1).unwrap();
        settlement.balance = asset(10, 1);
        settlement.settlement_date = TimePointSec::new(5);
        let id = settlements.insert_object(settlement).unwrap();
        assert_eq!(
            settlements.by_account.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            settlements
                .by_expiration
                .find(&(AssetId::new(1).unwrap(), TimePointSec::new(5), id)),
            Some(&id)
        );

        let mut bids = CollateralBidIndices::new();
        let mut bid = CollateralBidObject::default();
        bid.bidder = AccountId::new(1).unwrap();
        bid.inv_swan_price = price(2, 3);
        let bid_id = bids.insert_object(bid).unwrap();
        assert_eq!(
            bids.by_account
                .find(&(AssetId::new(2).unwrap(), AccountId::new(1).unwrap())),
            Some(&bid_id)
        );

        // by_price orders the price descending within a debt asset.
        let mut better = CollateralBidObject::default();
        better.base.id = ObjectIdType::new(2, 17, 1).unwrap();
        better.bidder = AccountId::new(2).unwrap();
        better.inv_swan_price = price(4, 3);
        let better_id = bids.insert_object(better).unwrap();
        let order: Vec<_> = bids
            .by_price
            .keys()
            .map(|(_, (_, id))| *id)
            .collect();
        assert_eq!(order, vec![better_id, bid_id]);
    }

    #[test]
    fn price_ord_is_a_total_order() {
        let small = PriceOrd(price(1, 2));
        let large = PriceOrd(price(1, 1));
        assert!(small < large);
        // Cross-product equality: 2/4 == 1/2.
        let half = PriceOrd(price(1, 2));
        let two_quarters = PriceOrd(price(2, 4));
        assert_eq!(half, two_quarters);
    }
}
