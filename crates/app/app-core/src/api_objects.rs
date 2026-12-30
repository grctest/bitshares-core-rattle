//! Port of `libraries/app/include/graphene/app/api_objects.hpp` and
//! `libraries/app/api_objects.cpp`.
//!
//! These are the value types that the API methods return:
//!
//! | C++ | Here |
//! |---|---|
//! | `more_data` | [`MoreData`] |
//! | `full_account` | [`FullAccount`] |
//! | `order`, `order_book` | [`Order`], [`OrderBook`] |
//! | `market_ticker`, `market_volume`, `market_trade` | [`MarketTicker`], [`MarketVolume`], [`MarketTrade`] |
//! | `extended_asset_object` | [`ExtendedAssetObject`] |
//! | `extended_liquidity_pool_object` | [`ExtendedLiquidityPoolObject`] |
//! | `maybe_signed_block_header` | [`MaybeSignedBlockHeader`] |
//!
//! Each implements `ToVariant` with the field order of its `FC_REFLECT`, which
//! is the JSON the RPC layer sends.
//!
//! ## Market-history objects
//!
//! The `market_history` plugin crate owns the `market_ticker_object` index
//! and builds tickers through [`MarketTicker::new`] plus the
//! [`MarketTicker::from_ticker_fields`] body; `market_ticker::mto_id` is set
//! only when a ticker object exists. The C++ constructor from the object
//! itself is split into these two pieces because the plugin crate depends on
//! `app-core`.

use fc_base::variant::{check_max_depth, FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;

use chain_core::account::{AccountBalanceObject, AccountObject, AccountStatisticsObject};
use chain_core::asset::AssetObject;
use chain_core::defi::LiquidityPoolObject;
use chain_core::helpers::{ShareType, TimePointSec};
use chain_core::htlc::HtlcObject;
use chain_core::market::{CallOrderObject, ForceSettlementObject, LimitOrderObject};
use chain_core::proposal::ProposalObject;
use chain_core::vesting::VestingBalanceObject;
use chain_core::withdraw_permission::WithdrawPermissionObject;
use protocol::asset::asset::{Asset, Price};
use protocol::auth::compat::FlatSet;
use protocol::core::base::SignatureType;
use protocol::core::block::{BlockHeader, SignedBlockHeader};
use protocol::types::ids::{AccountId, AssetId, LimitOrderId};
use protocol::types::object_id::ObjectIdType;
use protocol::types::object_id::TypedObjectId;
use chain_core::prelude::AbstractObject;

use crate::util::price_diff_percent_string;

/// The C++ `maybe_signed_block_header`: a block header, optionally with the
/// witness signature.
///
/// The C++ derives from `block_header`; Rust has no struct inheritance, so the
/// header is a field and `ToVariant` flattens it exactly like
/// `FC_REFLECT_DERIVED`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaybeSignedBlockHeader {
    /// The inherited `block_header`.
    pub header: BlockHeader,
    /// `witness_signature`, present only when asked for.
    pub witness_signature: Option<SignatureType>,
}

impl MaybeSignedBlockHeader {
    /// `maybe_signed_block_header(bh, with_witness_signature)`.
    pub fn new(bh: &SignedBlockHeader, with_witness_signature: bool) -> Self {
        MaybeSignedBlockHeader {
            header: bh.header.clone(),
            witness_signature: if with_witness_signature {
                Some(bh.witness_signature)
            } else {
                None
            },
        }
    }
}

impl ToVariant for MaybeSignedBlockHeader {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let base = self.header.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push("witness_signature", self.witness_signature.to_variant(depth)?);
        Ok(result.as_variant())
    }
}

impl FromVariant for MaybeSignedBlockHeader {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let header = BlockHeader::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        let witness_signature = match object.get("witness_signature") {
            Some(item) => Option::<SignatureType>::from_variant(item, depth)?,
            None => None,
        };
        Ok(MaybeSignedBlockHeader {
            header,
            witness_signature,
        })
    }
}

/// The C++ `more_data`: which `full_account` lists were truncated by the API
/// limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MoreData {
    pub balances: bool,
    pub vesting_balances: bool,
    pub limit_orders: bool,
    pub call_orders: bool,
    pub settle_orders: bool,
    pub proposals: bool,
    pub assets: bool,
    pub withdraws_from: bool,
    pub withdraws_to: bool,
    pub htlcs_from: bool,
    pub htlcs_to: bool,
}

impl ToVariant for MoreData {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("balances", self.balances.to_variant(depth)?)
            .set("vesting_balances", self.vesting_balances.to_variant(depth)?)
            .set("limit_orders", self.limit_orders.to_variant(depth)?)
            .set("call_orders", self.call_orders.to_variant(depth)?)
            .set("settle_orders", self.settle_orders.to_variant(depth)?)
            .set("proposals", self.proposals.to_variant(depth)?)
            .set("assets", self.assets.to_variant(depth)?)
            .set("withdraws_from", self.withdraws_from.to_variant(depth)?)
            .set("withdraws_to", self.withdraws_to.to_variant(depth)?)
            .set("htlcs_from", self.htlcs_from.to_variant(depth)?)
            .set("htlcs_to", self.htlcs_to.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for MoreData {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = MoreData::default();
        fn field(
            object: &fc_base::variant_object::VariantObject,
            name: &str,
            target: &mut bool,
            depth: u32,
        ) -> Result<(), VariantError> {
            if let Some(item) = object.get(name) {
                *target = bool::from_variant(item, depth)?;
            }
            Ok(())
        }
        field(object, "balances", &mut result.balances, depth)?;
        field(object, "vesting_balances", &mut result.vesting_balances, depth)?;
        field(object, "limit_orders", &mut result.limit_orders, depth)?;
        field(object, "call_orders", &mut result.call_orders, depth)?;
        field(object, "settle_orders", &mut result.settle_orders, depth)?;
        field(object, "proposals", &mut result.proposals, depth)?;
        field(object, "assets", &mut result.assets, depth)?;
        field(object, "withdraws_from", &mut result.withdraws_from, depth)?;
        field(object, "withdraws_to", &mut result.withdraws_to, depth)?;
        field(object, "htlcs_from", &mut result.htlcs_from, depth)?;
        field(object, "htlcs_to", &mut result.htlcs_to, depth)?;
        Ok(result)
    }
}

/// The C++ `full_account`: everything `get_full_accounts` returns for one
/// account.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FullAccount {
    pub account: AccountObject,
    pub statistics: AccountStatisticsObject,
    pub registrar_name: String,
    pub referrer_name: String,
    pub lifetime_referrer_name: String,
    pub votes: Vec<Variant>,
    pub cashback_balance: Option<VestingBalanceObject>,
    pub balances: Vec<AccountBalanceObject>,
    pub vesting_balances: Vec<VestingBalanceObject>,
    pub limit_orders: Vec<LimitOrderObject>,
    pub call_orders: Vec<CallOrderObject>,
    pub settle_orders: Vec<ForceSettlementObject>,
    pub proposals: Vec<ProposalObject>,
    pub assets: Vec<AssetId>,
    pub withdraws_from: Vec<WithdrawPermissionObject>,
    pub withdraws_to: Vec<WithdrawPermissionObject>,
    pub htlcs_from: Vec<HtlcObject>,
    pub htlcs_to: Vec<HtlcObject>,
    pub more_data_available: MoreData,
}

impl ToVariant for FullAccount {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("account", self.account.to_variant(depth)?)
            .set("statistics", self.statistics.to_variant(depth)?)
            .set("registrar_name", self.registrar_name.to_variant(depth)?)
            .set("referrer_name", self.referrer_name.to_variant(depth)?)
            .set(
                "lifetime_referrer_name",
                self.lifetime_referrer_name.to_variant(depth)?,
            )
            .set("votes", self.votes.to_variant(depth)?)
            .set("cashback_balance", self.cashback_balance.to_variant(depth)?)
            .set("balances", self.balances.to_variant(depth)?)
            .set("vesting_balances", self.vesting_balances.to_variant(depth)?)
            .set("limit_orders", self.limit_orders.to_variant(depth)?)
            .set("call_orders", self.call_orders.to_variant(depth)?)
            .set("settle_orders", self.settle_orders.to_variant(depth)?)
            .set("proposals", self.proposals.to_variant(depth)?)
            .set("assets", self.assets.to_variant(depth)?)
            .set("withdraws_from", self.withdraws_from.to_variant(depth)?)
            .set("withdraws_to", self.withdraws_to.to_variant(depth)?)
            .set("htlcs_from", self.htlcs_from.to_variant(depth)?)
            .set("htlcs_to", self.htlcs_to.to_variant(depth)?)
            .set(
                "more_data_available",
                self.more_data_available.to_variant(depth)?,
            );
        Ok(Variant::Object(object.into_object()))
    }
}

/// The C++ `order`: one side of an order book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub price: String,
    pub quote: String,
    pub base: String,
    pub id: LimitOrderId,
    pub owner_id: AccountId,
    pub owner_name: String,
    pub expiration: TimePointSec,
}

impl Order {
    /// The C++ constructor.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        price: &str,
        quote: &str,
        base: &str,
        id: LimitOrderId,
        owner_id: AccountId,
        owner_name: &str,
        expiration: TimePointSec,
    ) -> Self {
        Order {
            price: price.to_string(),
            quote: quote.to_string(),
            base: base.to_string(),
            id,
            owner_id,
            owner_name: owner_name.to_string(),
            expiration,
        }
    }
}

impl ToVariant for Order {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("price", self.price.to_variant(depth)?)
            .set("quote", self.quote.to_variant(depth)?)
            .set("base", self.base.to_variant(depth)?)
            .set("id", self.id.to_variant(depth)?)
            .set("owner_id", self.owner_id.to_variant(depth)?)
            .set("owner_name", self.owner_name.to_variant(depth)?)
            .set("expiration", self.expiration.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for Order {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let string_field = |name: &str| -> Result<String, VariantError> {
            match object.get(name) {
                Some(item) => String::from_variant(item, depth),
                None => Ok(String::new()),
            }
        };
        Ok(Order {
            price: string_field("price")?,
            quote: string_field("quote")?,
            base: string_field("base")?,
            id: match object.get("id") {
                Some(item) => LimitOrderId::from_variant(item, depth)?,
                None => LimitOrderId::default(),
            },
            owner_id: match object.get("owner_id") {
                Some(item) => AccountId::from_variant(item, depth)?,
                None => AccountId::default(),
            },
            owner_name: string_field("owner_name")?,
            expiration: match object.get("expiration") {
                Some(item) => TimePointSec::from_variant(item, depth)?,
                None => TimePointSec::default(),
            },
        })
    }
}

/// The C++ `order_book`: bids and asks of one market.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrderBook {
    pub base: String,
    pub quote: String,
    pub bids: Vec<Order>,
    pub asks: Vec<Order>,
}

impl OrderBook {
    /// The C++ constructor: the names of the two assets.
    pub fn new(base: &str, quote: &str) -> Self {
        OrderBook {
            base: base.to_string(),
            quote: quote.to_string(),
            bids: Vec::new(),
            asks: Vec::new(),
        }
    }
}

impl ToVariant for OrderBook {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("base", self.base.to_variant(depth)?)
            .set("quote", self.quote.to_variant(depth)?)
            .set("bids", self.bids.to_variant(depth)?)
            .set("asks", self.asks.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for OrderBook {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        Ok(OrderBook {
            base: match object.get("base") {
                Some(item) => String::from_variant(item, depth)?,
                None => String::new(),
            },
            quote: match object.get("quote") {
                Some(item) => String::from_variant(item, depth)?,
                None => String::new(),
            },
            bids: match object.get("bids") {
                Some(item) => Vec::from_variant(item, depth)?,
                None => Vec::new(),
            },
            asks: match object.get("asks") {
                Some(item) => Vec::from_variant(item, depth)?,
                None => Vec::new(),
            },
        })
    }
}

/// The C++ `market_ticker`: the 24-hour summary of a market.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarketTicker {
    pub time: TimePointSec,
    pub base: String,
    pub quote: String,
    pub latest: String,
    pub lowest_ask: String,
    pub lowest_ask_base_size: String,
    pub lowest_ask_quote_size: String,
    pub highest_bid: String,
    pub highest_bid_base_size: String,
    pub highest_bid_quote_size: String,
    pub percent_change: String,
    pub base_volume: String,
    pub quote_volume: String,
    pub mto_id: Option<ObjectIdType>,
}

impl MarketTicker {
    /// `market_ticker(now, asset_base, asset_quote)`: the empty ticker that is
    /// returned when no ticker object exists for the market.
    pub fn new(now: TimePointSec, asset_base: &AssetObject, asset_quote: &AssetObject) -> Self {
        MarketTicker {
            time: now,
            base: asset_base.symbol.clone(),
            quote: asset_quote.symbol.clone(),
            latest: "0".to_string(),
            lowest_ask: "0".to_string(),
            lowest_ask_base_size: "0".to_string(),
            lowest_ask_quote_size: "0".to_string(),
            highest_bid: "0".to_string(),
            highest_bid_base_size: "0".to_string(),
            highest_bid_quote_size: "0".to_string(),
            percent_change: "0".to_string(),
            base_volume: "0".to_string(),
            quote_volume: "0".to_string(),
            mto_id: None,
        }
    }

    /// The body of the C++ constructor from a `market_ticker_object`, with
    /// the object's fields passed in directly by the market-history plugin
    /// (the object type lives in that higher crate).
    ///
    /// `base` and `quote` are the ticker's asset ids (the market pair, base
    /// first), `latest_base`/`latest_quote` and `last_day_base`/`last_day_quote`
    /// the trade amounts, and `base_volume`/`quote_volume` the 24-hour volumes.
    ///
    /// Fails where the C++ `price_to_string` throws: a malformed price.
    #[allow(clippy::too_many_arguments)]
    pub fn from_ticker_fields(
        now: TimePointSec,
        mto_id: ObjectIdType,
        asset_base: &AssetObject,
        asset_quote: &AssetObject,
        orders: &OrderBook,
        base: AssetId,
        quote: AssetId,
        latest_base: ShareType,
        latest_quote: ShareType,
        last_day_base: ShareType,
        last_day_quote: ShareType,
        base_volume: u128,
        quote_volume: u128,
    ) -> Result<Self, fc_base::exception::Exception> {
        let mut result = MarketTicker {
            time: now,
            base: asset_base.symbol.clone(),
            quote: asset_quote.symbol.clone(),
            mto_id: Some(mto_id),
            ..MarketTicker::default()
        };
        result.percent_change = "0".to_string();
        result.lowest_ask = "0".to_string();
        result.lowest_ask_base_size = "0".to_string();
        result.lowest_ask_quote_size = "0".to_string();
        result.highest_bid = "0".to_string();
        result.highest_bid_base_size = "0".to_string();
        result.highest_bid_quote_size = "0".to_string();

        let mut latest_price = Price::new(
            Asset::new(latest_base, base),
            Asset::new(latest_quote, quote),
        );
        if base != asset_base.get_id() {
            latest_price = latest_price.invert();
        }
        result.latest = crate::util::price_to_string_with_assets(
            &latest_price,
            asset_base,
            asset_quote,
        )?;

        if last_day_base != 0
            && last_day_quote != 0
            && (last_day_base != latest_base || last_day_quote != latest_quote)
        {
            let mut last_day_price = Price::new(
                Asset::new(last_day_base, base),
                Asset::new(last_day_quote, quote),
            );
            if base != asset_base.get_id() {
                last_day_price = last_day_price.invert();
            }
            result.percent_change =
                price_diff_percent_string(&last_day_price, &latest_price)?;
        }

        let (bv, qv) = if asset_base.get_id() == base {
            (base_volume, quote_volume)
        } else {
            (quote_volume, base_volume)
        };
        result.base_volume = crate::util::uint128_amount_to_string(bv, asset_base.precision);
        result.quote_volume = crate::util::uint128_amount_to_string(qv, asset_quote.precision);

        if let Some(ask) = orders.asks.first() {
            result.lowest_ask = ask.price.clone();
            result.lowest_ask_base_size = ask.base.clone();
            result.lowest_ask_quote_size = ask.quote.clone();
        }
        if let Some(bid) = orders.bids.first() {
            result.highest_bid = bid.price.clone();
            result.highest_bid_base_size = bid.base.clone();
            result.highest_bid_quote_size = bid.quote.clone();
        }
        Ok(result)
    }
}

impl ToVariant for MarketTicker {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("time", self.time.to_variant(depth)?)
            .set("base", self.base.to_variant(depth)?)
            .set("quote", self.quote.to_variant(depth)?)
            .set("latest", self.latest.to_variant(depth)?)
            .set("lowest_ask", self.lowest_ask.to_variant(depth)?)
            .set(
                "lowest_ask_base_size",
                self.lowest_ask_base_size.to_variant(depth)?,
            )
            .set(
                "lowest_ask_quote_size",
                self.lowest_ask_quote_size.to_variant(depth)?,
            )
            .set("highest_bid", self.highest_bid.to_variant(depth)?)
            .set(
                "highest_bid_base_size",
                self.highest_bid_base_size.to_variant(depth)?,
            )
            .set(
                "highest_bid_quote_size",
                self.highest_bid_quote_size.to_variant(depth)?,
            )
            .set("percent_change", self.percent_change.to_variant(depth)?)
            .set("base_volume", self.base_volume.to_variant(depth)?)
            .set("quote_volume", self.quote_volume.to_variant(depth)?)
            .set("mto_id", self.mto_id.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for MarketTicker {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let text = |name: &str| -> Result<String, VariantError> {
            match object.get(name) {
                Some(item) => String::from_variant(item, depth),
                None => Ok(String::new()),
            }
        };
        Ok(MarketTicker {
            time: match object.get("time") {
                Some(item) => TimePointSec::from_variant(item, depth)?,
                None => TimePointSec::default(),
            },
            base: text("base")?,
            quote: text("quote")?,
            latest: text("latest")?,
            lowest_ask: text("lowest_ask")?,
            lowest_ask_base_size: text("lowest_ask_base_size")?,
            lowest_ask_quote_size: text("lowest_ask_quote_size")?,
            highest_bid: text("highest_bid")?,
            highest_bid_base_size: text("highest_bid_base_size")?,
            highest_bid_quote_size: text("highest_bid_quote_size")?,
            percent_change: text("percent_change")?,
            base_volume: text("base_volume")?,
            quote_volume: text("quote_volume")?,
            mto_id: match object.get("mto_id") {
                Some(item) => Option::<ObjectIdType>::from_variant(item, depth)?,
                None => None,
            },
        })
    }
}

/// The C++ `market_volume`: the 24-hour volume of a market.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarketVolume {
    pub time: TimePointSec,
    pub base: String,
    pub quote: String,
    pub base_volume: String,
    pub quote_volume: String,
}

impl ToVariant for MarketVolume {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("time", self.time.to_variant(depth)?)
            .set("base", self.base.to_variant(depth)?)
            .set("quote", self.quote.to_variant(depth)?)
            .set("base_volume", self.base_volume.to_variant(depth)?)
            .set("quote_volume", self.quote_volume.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for MarketVolume {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let text = |name: &str| -> Result<String, VariantError> {
            match object.get(name) {
                Some(item) => String::from_variant(item, depth),
                None => Ok(String::new()),
            }
        };
        Ok(MarketVolume {
            time: match object.get("time") {
                Some(item) => TimePointSec::from_variant(item, depth)?,
                None => TimePointSec::default(),
            },
            base: text("base")?,
            quote: text("quote")?,
            base_volume: text("base_volume")?,
            quote_volume: text("quote_volume")?,
        })
    }
}

/// The C++ `market_trade`: one matched trade in a market.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketTrade {
    pub sequence: i64,
    pub date: TimePointSec,
    pub price: String,
    pub amount: String,
    pub value: String,
    pub type_: String,
    pub side1_account_id: AccountId,
    pub side2_account_id: AccountId,
}

impl Default for MarketTrade {
    fn default() -> Self {
        MarketTrade {
            sequence: 0,
            date: TimePointSec::default(),
            price: String::new(),
            amount: String::new(),
            value: String::new(),
            type_: String::new(),
            side1_account_id: AccountId::default(),
            side2_account_id: AccountId::default(),
        }
    }
}

impl ToVariant for MarketTrade {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("sequence", self.sequence.to_variant(depth)?)
            .set("date", self.date.to_variant(depth)?)
            .set("price", self.price.to_variant(depth)?)
            .set("amount", self.amount.to_variant(depth)?)
            .set("value", self.value.to_variant(depth)?)
            .set("type", self.type_.to_variant(depth)?)
            .set("side1_account_id", self.side1_account_id.to_variant(depth)?)
            .set("side2_account_id", self.side2_account_id.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for MarketTrade {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let text = |name: &str| -> Result<String, VariantError> {
            match object.get(name) {
                Some(item) => String::from_variant(item, depth),
                None => Ok(String::new()),
            }
        };
        Ok(MarketTrade {
            sequence: match object.get("sequence") {
                Some(item) => i64::from_variant(item, depth)?,
                None => 0,
            },
            date: match object.get("date") {
                Some(item) => TimePointSec::from_variant(item, depth)?,
                None => TimePointSec::default(),
            },
            price: text("price")?,
            amount: text("amount")?,
            value: text("value")?,
            type_: text("type")?,
            side1_account_id: match object.get("side1_account_id") {
                Some(item) => AccountId::from_variant(item, depth)?,
                None => AccountId::default(),
            },
            side2_account_id: match object.get("side2_account_id") {
                Some(item) => AccountId::from_variant(item, depth)?,
                None => AccountId::default(),
            },
        })
    }
}

/// The C++ `extended_asset_object`: an asset plus optional collateral totals
/// from the api-helper-indexes plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtendedAssetObject {
    /// The inherited `asset_object`.
    pub asset: AssetObject,
    pub total_in_collateral: Option<ShareType>,
    pub total_backing_collateral: Option<ShareType>,
}

impl ExtendedAssetObject {
    /// `extended_asset_object(a)`.
    pub fn new(asset: AssetObject) -> Self {
        ExtendedAssetObject {
            asset,
            total_in_collateral: None,
            total_backing_collateral: None,
        }
    }
}

impl ToVariant for ExtendedAssetObject {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let base = self.asset.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push("total_in_collateral", self.total_in_collateral.to_variant(depth)?);
        result.push(
            "total_backing_collateral",
            self.total_backing_collateral.to_variant(depth)?,
        );
        Ok(result.as_variant())
    }
}

impl FromVariant for ExtendedAssetObject {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let asset = AssetObject::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        Ok(ExtendedAssetObject {
            asset,
            total_in_collateral: match object.get("total_in_collateral") {
                Some(item) => Option::<ShareType>::from_variant(item, depth)?,
                None => None,
            },
            total_backing_collateral: match object.get("total_backing_collateral") {
                Some(item) => Option::<ShareType>::from_variant(item, depth)?,
                None => None,
            },
        })
    }
}

/// The C++ `extended_liquidity_pool_object`: a pool plus optional statistics
/// from the market-history plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtendedLiquidityPoolObject {
    /// The inherited `liquidity_pool_object`.
    pub pool: LiquidityPoolObject,
    /// `liquidity_pool_ticker_object`; the market-history plugin supplies
    /// this as JSON when statistics are requested, and `None` otherwise.
    pub statistics: Option<Variant>,
}

impl ExtendedLiquidityPoolObject {
    /// `extended_liquidity_pool_object(o)`.
    pub fn new(pool: LiquidityPoolObject) -> Self {
        ExtendedLiquidityPoolObject {
            pool,
            statistics: None,
        }
    }
}

impl ToVariant for ExtendedLiquidityPoolObject {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let base = self.pool.to_variant(depth + 1)?;
        let object = base.get_object()?;
        let mut result = MutableVariantObject::new();
        for entry in object.iter() {
            result.push(entry.key(), entry.value().clone());
        }
        result.push("statistics", self.statistics.to_variant(depth)?);
        Ok(result.as_variant())
    }
}

impl FromVariant for ExtendedLiquidityPoolObject {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let pool = LiquidityPoolObject::from_variant(value, depth + 1)?;
        let object = value.get_object()?;
        Ok(ExtendedLiquidityPoolObject {
            pool,
            statistics: match object.get("statistics") {
                Some(item) => Option::<Variant>::from_variant(item, depth)?,
                None => None,
            },
        })
    }
}

/// A helper shared by the id-carrying object structs: the typed id of the
/// object, as `object.get_id()` returns it.
pub trait HasObjectId<K: protocol::types::object_id::ObjectIdKind> {
    /// The typed id.
    fn object_id(&self) -> TypedObjectId<K>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::base::Extensions;
    use protocol::types::hash_types::{BlockIdType, ChecksumType};
    use protocol::types::ids::WitnessId;

    #[test]
    fn more_data_round_trips() {
        let mut more = MoreData::default();
        more.balances = true;
        more.htlcs_to = true;
        let variant = more.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 11);
        // `fc::variant::operator==` returns false for two booleans (it only
        // compares through conversions), so read the value instead.
        assert!(object.get("balances").unwrap().as_bool().unwrap());
        assert_eq!(more, MoreData::from_variant(&variant, 20).unwrap());
    }

    #[test]
    fn order_book_converts() {
        let mut book = OrderBook::new("BTS", "USD");
        book.bids.push(Order::new(
            "1.5",
            "10",
            "20",
            LimitOrderId::new(3).unwrap(),
            AccountId::new(4).unwrap(),
            "alice",
            TimePointSec::new(5),
        ));
        let variant = book.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.get("base").unwrap(), &Variant::String("BTS".to_string()));
        assert_eq!(OrderBook::from_variant(&variant, 20).unwrap(), book);
        // The order's JSON field names follow the C++ reflection order.
        let order_object = object.get("bids").unwrap().get_array().unwrap()[0]
            .get_object()
            .unwrap();
        let keys: Vec<_> = order_object.iter().map(|e| e.key().to_string()).collect();
        assert_eq!(
            keys,
            vec!["price", "quote", "base", "id", "owner_id", "owner_name", "expiration"]
        );
    }

    #[test]
    fn market_ticker_empty_constructor_zeros() {
        let now = TimePointSec::new(9);
        let base = AssetObject::default();
        let quote = AssetObject {
            symbol: "USD".to_string(),
            ..AssetObject::default()
        };
        let ticker = MarketTicker::new(now, &base, &quote);
        assert_eq!(ticker.time, now);
        assert_eq!(ticker.base, "");
        assert_eq!(ticker.quote, "USD");
        assert_eq!(ticker.latest, "0");
        assert_eq!(ticker.percent_change, "0");
        assert!(ticker.mto_id.is_none());
        let variant = ticker.to_variant(20).unwrap();
        assert_eq!(MarketTicker::from_variant(&variant, 20).unwrap(), ticker);
    }

    #[test]
    fn ticker_from_fields_computes_prices_and_volumes() {
        let mut base = AssetObject {
            symbol: "BTS".to_string(),
            precision: 0,
            ..AssetObject::default()
        };
        base.base.id = protocol::types::object_id::ObjectIdType::new(1, 3, 0).unwrap();
        let mut quote = AssetObject {
            symbol: "USD".to_string(),
            precision: 0,
            ..AssetObject::default()
        };
        quote.base.id = protocol::types::object_id::ObjectIdType::new(1, 3, 1).unwrap();
        let mut book = OrderBook::new("BTS", "USD");
        book.asks.push(Order::new(
            "3",
            "30",
            "10",
            LimitOrderId::new(1).unwrap(),
            AccountId::new(1).unwrap(),
            "bob",
            TimePointSec::new(4),
        ));

        let ticker = MarketTicker::from_ticker_fields(
            TimePointSec::new(9),
            ObjectIdType::new(1, 3, 5).unwrap(),
            &base,
            &quote,
            &book,
            base.get_id(),
            quote.get_id(),
            100,
            50,
            90,
            45,
            1000,
            500,
        )
        .unwrap();
        // 100 BTS / 50 USD = 2.
        assert_eq!(ticker.latest, "2");
        // The price changed from 2 to 2: no percent change is computed when
        // the amounts differ but the price is equal, so it is the diff string.
        assert_eq!(ticker.percent_change, "0");
        assert_eq!(ticker.base_volume, "1000");
        assert_eq!(ticker.quote_volume, "500");
        assert_eq!(ticker.lowest_ask, "3");
        assert_eq!(ticker.lowest_ask_quote_size, "30");
        assert_eq!(ticker.mto_id, Some(ObjectIdType::new(1, 3, 5).unwrap()));

        // Swapping the market order flips the volume fields.
        let ticker = MarketTicker::from_ticker_fields(
            TimePointSec::new(9),
            ObjectIdType::new(1, 3, 5).unwrap(),
            &base,
            &quote,
            &book,
            quote.get_id(),
            base.get_id(),
            100,
            50,
            90,
            45,
            1000,
            500,
        )
        .unwrap();
        assert_eq!(ticker.base_volume, "500");
        assert_eq!(ticker.quote_volume, "1000");
    }

    #[test]
    fn market_trade_defaults_match_the_cpp() {
        let trade = MarketTrade::default();
        assert_eq!(trade.sequence, 0);
        assert_eq!(trade.side1_account_id.to_string(), "1.2.0");
        assert_eq!(trade.type_, "");
        let variant = trade.to_variant(20).unwrap();
        assert_eq!(MarketTrade::from_variant(&variant, 20).unwrap(), trade);
    }

    #[test]
    fn maybe_signed_block_header_flattens_the_base() {
        let header = BlockHeader {
            previous: BlockIdType::default(),
            timestamp: TimePointSec::new(7),
            witness: WitnessId::new(2).unwrap(),
            transaction_merkle_root: ChecksumType::default(),
            extensions: Extensions::new(),
        };
        let signed = SignedBlockHeader {
            header: header.clone(),
            witness_signature: SignatureType::default(),
        };
        let with = MaybeSignedBlockHeader::new(&signed, true);
        assert!(with.witness_signature.is_some());
        let without = MaybeSignedBlockHeader::new(&signed, false);
        assert!(without.witness_signature.is_none());

        let variant = with.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        let keys: Vec<_> = object.iter().map(|e| e.key().to_string()).collect();
        assert_eq!(
            keys,
            vec![
                "previous",
                "timestamp",
                "witness",
                "transaction_merkle_root",
                "extensions",
                "witness_signature"
            ]
        );
        assert_eq!(
            MaybeSignedBlockHeader::from_variant(&variant, 20).unwrap(),
            with
        );
    }

    #[test]
    fn extended_asset_flattens_the_asset() {
        let mut object = ExtendedAssetObject::new(AssetObject::default());
        object.total_in_collateral = Some(12);
        let variant = object.to_variant(20).unwrap();
        let fields = variant.get_object().unwrap();
        assert!(fields.get("symbol").is_some());
        assert_eq!(fields.get("total_in_collateral").unwrap(), &Variant::Int64(12));
        assert_eq!(
            ExtendedAssetObject::from_variant(&variant, 20).unwrap(),
            object
        );
    }
}
