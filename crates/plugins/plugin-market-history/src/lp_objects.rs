//! The liquidity-pool history objects and their indices.
//!
//! Port of `liquidity_pool_history_object`, `lp_ticker_meta_object` and
//! `liquidity_pool_ticker_object` from
//! `libraries/plugins/market_history/include/graphene/market_history/market_history_plugin.hpp`.
//!
//! They use the same space (5) as the market objects, with types 4, 5 and 6.
//! The composite keys of the C++ indices use `std::greater` components; those
//! are `std::cmp::Reverse` here.

use std::cmp::Reverse;

use chain_core::helpers::{ShareType, TimePointSec, Uint128};
use chain_core::history::OperationHistoryObject;
use chain_core::prelude::*;
use protocol::types::ids::LiquidityPoolId;

use crate::market_objects::MARKET_HISTORY_SPACE_ID;

/// `lp_history_object_type`.
pub const LP_HISTORY_OBJECT_TYPE: u8 = 4;
/// `lp_ticker_meta_object_type`.
pub const LP_TICKER_META_OBJECT_TYPE: u8 = 5;
/// `lp_ticker_object_type`.
pub const LP_TICKER_OBJECT_TYPE: u8 = 6;

/// The id kind of [`LiquidityPoolHistoryObject`]: `5.4.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiquidityPoolHistoryKind;

impl ObjectIdKind for LiquidityPoolHistoryKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = LP_HISTORY_OBJECT_TYPE;
    const NAME: &'static str = "liquidity_pool_history";
}

/// The id kind of [`LpTickerMetaObject`]: `5.5.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LpTickerMetaKind;

impl ObjectIdKind for LpTickerMetaKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = LP_TICKER_META_OBJECT_TYPE;
    const NAME: &'static str = "lp_ticker_meta";
}

/// The id kind of [`LiquidityPoolTickerObject`]: `5.6.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiquidityPoolTickerKind;

impl ObjectIdKind for LiquidityPoolTickerKind {
    const SPACE: u8 = MARKET_HISTORY_SPACE_ID;
    const TYPE: u8 = LP_TICKER_OBJECT_TYPE;
    const NAME: &'static str = "liquidity_pool_ticker";
}

/// `liquidity_pool_ticker_id_type`.
pub type LiquidityPoolTickerId = TypedObjectId<LiquidityPoolTickerKind>;

chain_core::chain_object! {
    /// `liquidity_pool_history_object`: one operation of a liquidity pool.
    pub struct LiquidityPoolHistoryObject: LiquidityPoolHistoryKind {
        pool: LiquidityPoolId,
        sequence: u64 = 0,
        time: TimePointSec,
        op_type: i64,
        op: OperationHistoryObject,
    }
}

chain_core::chain_object! {
    /// `lp_ticker_meta_object`: the rolling minimum LP history entry.
    pub struct LpTickerMetaObject: LpTickerMetaKind {
        rolling_min_lp_his_id: ObjectIdType,
        skip_min_lp_his_id: bool = false,
    }
}

chain_core::chain_object! {
    /// `liquidity_pool_ticker_object`: the 24h and total statistics of a pool.
    pub struct LiquidityPoolTickerObject: LiquidityPoolTickerKind {
        _24h_deposit_count: u32,
        _24h_deposit_amount_a: Uint128,
        _24h_deposit_amount_b: Uint128,
        _24h_deposit_share_amount: Uint128,
        _24h_withdrawal_count: u32,
        _24h_withdrawal_amount_a: Uint128,
        _24h_withdrawal_amount_b: Uint128,
        _24h_withdrawal_share_amount: Uint128,
        _24h_withdrawal_fee_a: Uint128,
        _24h_withdrawal_fee_b: Uint128,
        _24h_exchange_a2b_count: u32,
        _24h_exchange_a2b_amount_a: Uint128,
        _24h_exchange_a2b_amount_b: Uint128,
        _24h_exchange_b2a_count: u32,
        _24h_exchange_b2a_amount_a: Uint128,
        _24h_exchange_b2a_amount_b: Uint128,
        _24h_exchange_fee_a: Uint128,
        _24h_exchange_fee_b: Uint128,
        _24h_balance_delta_a: ShareType,
        _24h_balance_delta_b: ShareType,
        total_deposit_count: u64,
        total_deposit_amount_a: Uint128,
        total_deposit_amount_b: Uint128,
        total_deposit_share_amount: Uint128,
        total_withdrawal_count: u64,
        total_withdrawal_amount_a: Uint128,
        total_withdrawal_amount_b: Uint128,
        total_withdrawal_share_amount: Uint128,
        total_withdrawal_fee_a: Uint128,
        total_withdrawal_fee_b: Uint128,
        total_exchange_a2b_count: u64,
        total_exchange_a2b_amount_a: Uint128,
        total_exchange_a2b_amount_b: Uint128,
        total_exchange_b2a_count: u64,
        total_exchange_b2a_amount_a: Uint128,
        total_exchange_b2a_amount_b: Uint128,
        total_exchange_fee_a: Uint128,
        total_exchange_fee_b: Uint128,
    }
}

/// The key of `by_pool_seq`: pool, newest sequence first.
pub type PoolSeqKey = (LiquidityPoolId, Reverse<u64>);
/// The key of `by_pool_time`: pool, newest time first, newest sequence first.
pub type PoolTimeKey = (LiquidityPoolId, Reverse<TimePointSec>, Reverse<u64>);
/// The key of `by_pool_op_type_seq`.
pub type PoolOpTypeSeqKey = (LiquidityPoolId, i64, Reverse<u64>);
/// The key of `by_pool_op_type_time`.
pub type PoolOpTypeTimeKey = (LiquidityPoolId, i64, Reverse<TimePointSec>, Reverse<u64>);

chain_core::index_spec!(
    ByPoolSequence for LiquidityPoolHistoryObject: PoolSeqKey,
    OrderedUnique,
    "by_pool_seq",
    |o| (o.pool, Reverse(o.sequence))
);

chain_core::index_spec!(
    ByPoolTime for LiquidityPoolHistoryObject: PoolTimeKey,
    OrderedUnique,
    "by_pool_time",
    |o| (o.pool, Reverse(o.time), Reverse(o.sequence))
);

chain_core::index_spec!(
    ByPoolOpTypeSequence for LiquidityPoolHistoryObject: PoolOpTypeSeqKey,
    OrderedUnique,
    "by_pool_op_type_seq",
    |o| (o.pool, o.op_type, Reverse(o.sequence))
);

chain_core::index_spec!(
    ByPoolOpTypeTime for LiquidityPoolHistoryObject: PoolOpTypeTimeKey,
    OrderedUnique,
    "by_pool_op_type_time",
    |o| (o.pool, o.op_type, Reverse(o.time), Reverse(o.sequence))
);

chain_core::prelude::multi_index! {
    /// `lp_history_multi_index_type`.
    pub struct LiquidityPoolHistoryIndices for LiquidityPoolHistoryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_pool_seq: ordered_unique<PoolSeqKey> = ByPoolSequence,
        by_pool_time: ordered_unique<PoolTimeKey> = ByPoolTime,
        by_pool_op_type_seq: ordered_unique<PoolOpTypeSeqKey> = ByPoolOpTypeSequence,
        by_pool_op_type_time: ordered_unique<PoolOpTypeTimeKey> = ByPoolOpTypeTime,
    }
}

/// `liquidity_pool_history_index`.
db_core::concrete_generic_index!(LiquidityPoolHistoryIndex, LiquidityPoolHistoryObject, LiquidityPoolHistoryIndices);

chain_core::prelude::multi_index! {
    /// `lp_ticker_multi_index_type`: only `by_id`.
    pub struct LiquidityPoolTickerIndices for LiquidityPoolTickerObject {
        by_id: ordered_unique<ObjectIdType> = ById,
    }
}

/// `liquidity_pool_ticker_index`.
db_core::concrete_generic_index!(LiquidityPoolTickerIndex, LiquidityPoolTickerObject, LiquidityPoolTickerIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use chain_core::prelude::MultiIndex;
    use fc_io::raw::{pack, unpack};

    fn pool(instance: u64) -> LiquidityPoolId {
        LiquidityPoolId::new(instance).unwrap()
    }

    #[test]
    fn ids() {
        assert_eq!(
            LiquidityPoolHistoryObject::default().base.id.to_string(),
            "5.4.0"
        );
        assert_eq!(LpTickerMetaObject::default().base.id.to_string(), "5.5.0");
        assert_eq!(
            LiquidityPoolTickerObject::default().base.id.to_string(),
            "5.6.0"
        );
    }

    #[test]
    fn history_indices_order_newest_first() {
        let mut indices = LiquidityPoolHistoryIndices::new();
        let mut object = LiquidityPoolHistoryObject::default();
        object.pool = pool(1);
        object.sequence = 5;
        object.time = TimePointSec::new(100);
        indices.insert_object(object.clone()).unwrap();

        object.base.id = ObjectIdType::new(5, 4, 1).unwrap();
        object.sequence = 7;
        object.time = TimePointSec::new(200);
        indices.insert_object(object.clone()).unwrap();

        object.base.id = ObjectIdType::new(5, 4, 2).unwrap();
        object.sequence = 6;
        object.time = TimePointSec::new(150);
        indices.insert_object(object).unwrap();

        let sequences: Vec<_> = indices
            .by_pool_seq
            .keys()
            .map(|key| key.1 .0)
            .collect();
        assert_eq!(sequences, vec![7, 6, 5]);
        let times: Vec<_> = indices
            .by_pool_time
            .keys()
            .map(|key| key.1 .0.sec_since_epoch())
            .collect();
        assert_eq!(times, vec![200, 150, 100]);
    }

    #[test]
    fn ticker_object_round_trips() {
        let mut object = LiquidityPoolTickerObject::default();
        object.base.id = LiquidityPoolTickerId::new(3).unwrap().to_object_id();
        object._24h_deposit_count = 2;
        object._24h_deposit_amount_a = Uint128::new(10);
        object._24h_balance_delta_a = -4;
        object.total_deposit_count = 9;
        object.total_exchange_fee_b = Uint128::new(u128::MAX);

        let bytes = pack(&object).unwrap();
        let restored: LiquidityPoolTickerObject = unpack(&bytes).unwrap();
        assert_eq!(restored, object);

        let variant = object.to_variant(3).unwrap();
        let object_field = variant.get_object().unwrap();
        assert!(object_field.get("_24h_deposit_count").is_some());
        assert!(object_field.get("total_exchange_fee_b").is_some());
        let restored = <LiquidityPoolTickerObject as FromVariant>::from_variant(&variant, 3).unwrap();
        assert_eq!(restored, object);
    }
}

db_core::concrete_simple_index!(LpTickerMetaSimpleIndex, LpTickerMetaObject);
