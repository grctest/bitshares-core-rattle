//! The market-history database objects and their indices.
//!
//! Port of the object declarations from
//! `libraries/plugins/market_history/include/graphene/market_history/market_history_plugin.hpp`:
//! `bucket_key`, `bucket_object`, `history_key`, `order_history_object`,
//! `market_ticker_object` and `market_ticker_meta_object`, with their
//! `FC_REFLECT` field order (which is the wire order).
//!
//! The space id is 5 (`MARKET_HISTORY_SPACE_ID`); the types are 0 to 3 here
//! and 4 to 6 in [`crate::lp_objects`].
//!
//! `boost::multi_index` indices become `multi_index!` fields. A composite key
//! with a `std::greater` component is a tuple holding `std::cmp::Reverse` of
//! that component, exactly as in `chain-core`.

use std::cmp::Reverse;
use std::hash::Hash;

use chain_core::helpers::{ShareType, TimePointSec, Uint128};
use chain_core::prelude::*;
use protocol::asset::asset::{asset_div, Asset, Price};
use protocol::asset::market::FillOrderOperation;
use protocol::types::ids::AssetId;

/// `MARKET_HISTORY_SPACE_ID`.
pub const MARKET_HISTORY_SPACE_ID: u8 = 5;

/// `market_history_object_type` values.
pub const ORDER_HISTORY_OBJECT_TYPE: u8 = 0;
pub const BUCKET_OBJECT_TYPE: u8 = 1;
pub const MARKET_TICKER_OBJECT_TYPE: u8 = 2;
pub const MARKET_TICKER_META_OBJECT_TYPE: u8 = 3;

chain_core::chain_struct! {
    eq
    /// `bucket_key`: the bucket's market, width and opening time.
    pub struct BucketKey {
        base: AssetId,
        quote: AssetId,
        seconds: u32 = 0,
        open: TimePointSec,
    }
}

// Every field is Copy; `chain_struct!` only derives Clone.
impl Copy for BucketKey {}

impl Ord for BucketKey {
    /// `std::tie( a.base, a.quote, a.seconds, a.open ) < ...`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (&self.base, &self.quote, self.seconds, self.open).cmp(&(
            &other.base,
            &other.quote,
            other.seconds,
            other.open,
        ))
    }
}

impl PartialOrd for BucketKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::hash::Hash for BucketKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.base, self.quote, self.seconds, self.open).hash(state);
    }
}

/// The id kind of [`OrderHistoryObject`]: `5.0.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrderHistoryKind;

impl ObjectIdKind for OrderHistoryKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = ORDER_HISTORY_OBJECT_TYPE;
    const NAME: &'static str = "order_history";
}

/// The id kind of [`BucketObject`]: `5.1.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BucketKind;

impl ObjectIdKind for BucketKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = BUCKET_OBJECT_TYPE;
    const NAME: &'static str = "bucket";
}

/// The id kind of [`MarketTickerObject`]: `5.2.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarketTickerKind;

impl ObjectIdKind for MarketTickerKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = MARKET_TICKER_OBJECT_TYPE;
    const NAME: &'static str = "market_ticker";
}

/// The id kind of [`MarketTickerMetaObject`]: `5.3.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarketTickerMetaKind;

impl ObjectIdKind for MarketTickerMetaKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = MARKET_TICKER_META_OBJECT_TYPE;
    const NAME: &'static str = "market_ticker_meta";
}

chain_core::chain_struct! {
    eq
    /// `history_key`: the market and a per-market sequence number.
    pub struct HistoryKey {
        base: AssetId,
        quote: AssetId,
        sequence: i64 = 0,
    }
}

// Every field is Copy; `chain_struct!` only derives Clone.
impl Copy for HistoryKey {}

impl Ord for HistoryKey {
    /// `std::tie( a.base, a.quote, a.sequence ) < ...`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (&self.base, &self.quote, self.sequence).cmp(&(
            &other.base,
            &other.quote,
            other.sequence,
        ))
    }
}

impl PartialOrd for HistoryKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::hash::Hash for HistoryKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.base, self.quote, self.sequence).hash(state);
    }
}

chain_core::chain_object! {
    /// `order_history_object`: one matched order of a market.
    pub struct OrderHistoryObject: OrderHistoryKind {
        key: HistoryKey,
        time: TimePointSec,
        op: FillOrderOperation,
    }
}

chain_core::chain_object! {
    /// `bucket_object`: the price and volume summary of one time bucket.
    pub struct BucketObject: BucketKind {
        key: BucketKey,
        high_base: ShareType,
        high_quote: ShareType,
        low_base: ShareType,
        low_quote: ShareType,
        open_base: ShareType,
        open_quote: ShareType,
        close_base: ShareType,
        close_quote: ShareType,
        base_volume: ShareType,
        quote_volume: ShareType,
    }
}

impl BucketObject {
    /// `high()`: the highest price seen in the bucket.
    pub fn high(&self) -> Price {
        asset_div(
            &Asset::new(self.high_base, self.key.base),
            &Asset::new(self.high_quote, self.key.quote),
        )
        .expect("a bucket's base and quote assets differ")
    }

    /// `low()`: the lowest price seen in the bucket.
    pub fn low(&self) -> Price {
        asset_div(
            &Asset::new(self.low_base, self.key.base),
            &Asset::new(self.low_quote, self.key.quote),
        )
        .expect("a bucket's base and quote assets differ")
    }
}

chain_core::chain_object! {
    /// `market_ticker_object`: the last and 24h-rolling prices and volumes of
    /// a market.
    ///
    /// The C++ members are `base` and `quote`; they are `base_asset` and
    /// `quote_asset` here because `chain_object!` already declares the object
    /// base as `base`. The wire order is unchanged.
    pub struct MarketTickerObject: MarketTickerKind {
        base_asset: AssetId,
        quote_asset: AssetId,
        last_day_base: ShareType,
        last_day_quote: ShareType,
        latest_base: ShareType,
        latest_quote: ShareType,
        base_volume: Uint128,
        quote_volume: Uint128,
    }
}

chain_core::chain_object! {
    /// `market_ticker_meta_object`: the rolling minimum order-history entry.
    pub struct MarketTickerMetaObject: MarketTickerMetaKind {
        rolling_min_order_his_id: ObjectIdType,
        skip_min_order_his_id: bool = false,
    }
}

/// The key of `by_market`: the market's two asset ids.
pub type MarketKey = (AssetId, AssetId);

/// The key of `by_market_time`: base, quote, newest time first, sequence.
pub type MarketTimeKey = (AssetId, AssetId, Reverse<TimePointSec>, i64);

chain_core::index_spec!(
    ByHistoryKey for OrderHistoryObject: HistoryKey,
    OrderedUnique,
    "by_key",
    |o| o.key.clone()
);

chain_core::index_spec!(
    ByMarketTime for OrderHistoryObject: MarketTimeKey,
    OrderedUnique,
    "by_market_time",
    |o| (o.key.base, o.key.quote, Reverse(o.time), o.key.sequence)
);

chain_core::prelude::multi_index! {
    /// `order_history_multi_index_type`.
    pub struct OrderHistoryIndices for OrderHistoryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_key: ordered_unique<HistoryKey> = ByHistoryKey,
        by_market_time: ordered_unique<MarketTimeKey> = ByMarketTime,
    }
}

/// `history_index`.
db_core::concrete_generic_index!(HistoryIndex, OrderHistoryObject, OrderHistoryIndices);

chain_core::index_spec!(
    ByBucketKey for BucketObject: BucketKey,
    OrderedUnique,
    "by_key",
    |o| o.key.clone()
);

chain_core::prelude::multi_index! {
    /// `bucket_object_multi_index_type`.
    pub struct BucketIndices for BucketObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_key: ordered_unique<BucketKey> = ByBucketKey,
    }
}

/// `bucket_index`.
db_core::concrete_generic_index!(BucketIndex, BucketObject, BucketIndices);

chain_core::index_spec!(
    ByTickerMarket for MarketTickerObject: MarketKey,
    OrderedUnique,
    "by_market",
    |o| (o.base_asset, o.quote_asset)
);

chain_core::index_spec!(
    ByTickerVolume for MarketTickerObject: Uint128,
    OrderedNonUnique,
    "by_volume",
    |o| o.base_volume
);

chain_core::prelude::multi_index! {
    /// `market_ticker_obj_mlti_idx_type`.
    pub struct MarketTickerIndices for MarketTickerObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_volume: ordered_non_unique<Uint128> = ByTickerVolume,
        by_market: ordered_unique<MarketKey> = ByTickerMarket,
    }
}

/// `market_ticker_index`.
db_core::concrete_generic_index!(MarketTickerIndex, MarketTickerObject, MarketTickerIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use protocol::types::object_id::ObjectIdType;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn bucket_key(seconds: u32, open: u32) -> BucketKey {
        BucketKey {
            base: asset(1),
            quote: asset(2),
            seconds,
            open: TimePointSec::new(open),
        }
    }

    #[test]
    fn ids() {
        assert_eq!(OrderHistoryObject::default().base.id.to_string(), "5.0.0");
        assert_eq!(BucketObject::default().base.id.to_string(), "5.1.0");
        assert_eq!(MarketTickerObject::default().base.id.to_string(), "5.2.0");
        assert_eq!(
            MarketTickerMetaObject::default().base.id.to_string(),
            "5.3.0"
        );
    }

    #[test]
    fn bucket_key_orders_lexicographically() {
        let mut keys = vec![
            bucket_key(300, 10),
            bucket_key(60, 20),
            bucket_key(60, 10),
            BucketKey {
                base: asset(0),
                ..bucket_key(60, 0)
            },
        ];
        keys.sort();
        assert_eq!(keys[0].base, asset(0));
        assert_eq!(keys[1], bucket_key(60, 10));
        assert_eq!(keys[2], bucket_key(60, 20));
        assert_eq!(keys[3], bucket_key(300, 10));
    }

    #[test]
    fn history_key_orders_lexicographically() {
        let key = |base, quote, sequence| HistoryKey {
            base: asset(base),
            quote: asset(quote),
            sequence,
        };
        let mut keys = vec![key(2, 1, 5), key(1, 2, 9), key(1, 1, 3), key(1, 1, 1)];
        keys.sort();
        assert_eq!(keys[0], key(1, 1, 1));
        assert_eq!(keys[1], key(1, 1, 3));
        assert_eq!(keys[2], key(1, 2, 9));
        assert_eq!(keys[3], key(2, 1, 5));
    }

    #[test]
    fn bucket_object_round_trips() {
        let mut object = BucketObject::default();
        object.base.id = ObjectIdType::new(5, 1, 2).unwrap();
        object.key = bucket_key(60, 100);
        object.high_base = 3;
        object.high_quote = 2;
        object.low_base = 1;
        object.low_quote = 2;
        object.base_volume = 7;

        let bytes = pack(&object).unwrap();
        let restored: BucketObject = unpack(&bytes).unwrap();
        assert_eq!(restored, object);

        let variant = object.to_variant(3).unwrap();
        let restored = <BucketObject as FromVariant>::from_variant(&variant, 3).unwrap();
        assert_eq!(restored, object);
    }

    #[test]
    fn bucket_high_and_low_are_prices() {
        let mut object = BucketObject::default();
        object.key = bucket_key(60, 0);
        object.high_base = 4;
        object.high_quote = 2;
        object.low_base = 1;
        object.low_quote = 2;
        assert_eq!(object.high(), Price::new(Asset::new(4, asset(1)), Asset::new(2, asset(2))));
        assert_eq!(object.low(), Price::new(Asset::new(1, asset(1)), Asset::new(2, asset(2))));
    }

    #[test]
    fn order_history_indices_order_by_market_then_newest_time() {
        let mut indices = OrderHistoryIndices::new();
        let mut object = OrderHistoryObject::default();
        object.key = HistoryKey {
            base: asset(1),
            quote: asset(2),
            sequence: 1,
        };
        object.time = TimePointSec::new(100);
        indices.insert_object(object.clone()).unwrap();

        object.base.id = ObjectIdType::new(5, 0, 1).unwrap();
        object.key.sequence = 2;
        object.time = TimePointSec::new(200);
        indices.insert_object(object.clone()).unwrap();

        object.base.id = ObjectIdType::new(5, 0, 2).unwrap();
        object.key.sequence = 0;
        object.time = TimePointSec::new(100);
        indices.insert_object(object).unwrap();

        let times: Vec<_> = indices
            .by_market_time
            .keys()
            .map(|key| key.2.0.sec_since_epoch())
            .collect();
        assert_eq!(times, vec![200, 100, 100]);
    }

    #[test]
    fn market_ticker_indices() {
        let mut indices = MarketTickerIndices::new();
        let mut ticker = MarketTickerObject::default();
        ticker.base_asset = asset(1);
        ticker.quote_asset = asset(2);
        ticker.base_volume = Uint128::new(5);
        indices.insert_object(ticker.clone()).unwrap();

        ticker.base.id = ObjectIdType::new(5, 2, 1).unwrap();
        ticker.base_asset = asset(2);
        ticker.quote_asset = asset(1);
        indices.insert_object(ticker).unwrap();

        assert_eq!(
            indices.by_market.find(&(asset(1), asset(2))).copied(),
            Some(ObjectIdType::new(5, 2, 0).unwrap())
        );
        assert_eq!(indices.by_volume.find(&Uint128::new(5)).unwrap().len(), 2);
    }
}

db_core::concrete_simple_index!(MarketTickerMetaSimpleIndex, MarketTickerMetaObject);
