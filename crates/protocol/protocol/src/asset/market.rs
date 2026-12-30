//! Market operation types, ported from
//! `libraries/protocol/include/graphene/protocol/market.hpp` and
//! `libraries/protocol/market.cpp`.
//!
//! The operations here are plain structs: the C++ `base_operation` virtual
//! interface (`fee_payer`, `validate`, `calculate_fee`) becomes inherent
//! methods plus the [`crate::core::base::BaseOperation`] implementation in the
//! operation union.
//!
//! `extensions_type` and `extension<T>` come from [`crate::asset::ext`]. The
//! `time_point_sec` fields keep the `fc_base::time::TimePointSec` type, and
//! their wire form (a `uint32_t` of seconds) is written inside the operation's
//! own [`Pack`] implementation because `fc-io` has no `Pack` for it yet.

use std::io::{Read, Write};

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_base::time::TimePointSec;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_io::raw::{StaticVariant, pack_static_variant, unpack_static_variant};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::{AccountId, AssetId, LimitOrderId};
use crate::types::object_id::ObjectIdType;

use crate::asset::asset::{Asset, Price, ShareType, assert_exception, asset_div};
use crate::asset::ext::{Extension, ExtensionValue, Extensions};

/// `GRAPHENE_100_PERCENT`.
const ONE_HUNDRED_PERCENT: u16 = 10_000;

/// A `fc::time_point_sec` from its variant form.
fn time_point_sec_from_variant(
    value: &Variant,
    _max_depth: u32,
) -> Result<TimePointSec, VariantError> {
    TimePointSec::from_variant(value).map_err(|_| VariantError::BadCast {
        from: value.get_type(),
        to: "time_point_sec",
    })
}

/// `create_take_profit_order_action`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateTakeProfitOrderAction {
    /// Asset used to pay the operation fee.
    pub fee_asset_id: AssetId,
    /// How far the take-profit price differs from the original order, in
    /// hundredths of a percent.
    pub spread_percent: u16,
    /// How much of the order to sell, in hundredths of a percent.
    pub size_percent: u16,
    /// How long the order stays on the market.
    pub expiration_seconds: u32,
    /// Whether to create another take-profit order when this one is matched.
    pub repeat: bool,
    /// Reserved for future use.
    pub extensions: Extensions,
}

impl Default for CreateTakeProfitOrderAction {
    /// The C++ member initializer: `size_percent = GRAPHENE_100_PERCENT`.
    fn default() -> Self {
        CreateTakeProfitOrderAction {
            fee_asset_id: AssetId::default(),
            spread_percent: 0,
            size_percent: ONE_HUNDRED_PERCENT,
            expiration_seconds: 0,
            repeat: false,
            extensions: Extensions::new(),
        }
    }
}

impl CreateTakeProfitOrderAction {
    /// The C++ default `size_percent`: `GRAPHENE_100_PERCENT`.
    pub const DEFAULT_SIZE_PERCENT: u16 = ONE_HUNDRED_PERCENT;

    /// A default action, with `size_percent` at 100%.
    pub fn new() -> Self {
        Self::default()
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.spread_percent == 0 {
            return Err(assert_exception("The spread percentage must be positive"));
        }
        if self.size_percent == 0 {
            return Err(assert_exception("The size percentage must be positive"));
        }
        if self.size_percent > ONE_HUNDRED_PERCENT {
            return Err(assert_exception("The size percentage must not exceed 100%"));
        }
        if self.expiration_seconds == 0 {
            return Err(assert_exception("The expiration seconds must be positive"));
        }
        Ok(())
    }
}

crate::impl_reflected!(CreateTakeProfitOrderAction {
    fee_asset_id,
    spread_percent,
    size_percent,
    expiration_seconds,
    repeat,
    extensions,
});

/// `limit_order_auto_action`, a `static_variant` with one alternative.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LimitOrderAutoAction {
    /// Tag 0.
    CreateTakeProfitOrder(CreateTakeProfitOrderAction),
}

impl LimitOrderAutoAction {
    /// `which()`.
    pub fn which(&self) -> u64 {
        match self {
            LimitOrderAutoAction::CreateTakeProfitOrder(_) => 0,
        }
    }

    /// `validate()`, through the C++ visitor.
    pub fn validate(&self) -> Result<(), Exception> {
        match self {
            LimitOrderAutoAction::CreateTakeProfitOrder(action) => action.validate(),
        }
    }
}

impl Default for LimitOrderAutoAction {
    fn default() -> Self {
        LimitOrderAutoAction::CreateTakeProfitOrder(CreateTakeProfitOrderAction::new())
    }
}

impl StaticVariant for LimitOrderAutoAction {
    fn which(&self) -> u64 {
        self.which()
    }

    fn pack_body<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        match self {
            LimitOrderAutoAction::CreateTakeProfitOrder(action) => action.pack(stream, depth),
        }
    }

    fn unpack_body<R: Read + ?Sized>(
        which: u64,
        stream: &mut R,
        depth: u32,
    ) -> Result<Self, PackError> {
        match which {
            0 => Ok(LimitOrderAutoAction::CreateTakeProfitOrder(
                CreateTakeProfitOrderAction::unpack(stream, depth)?,
            )),
            other => Err(PackError::UnknownWhich(other)),
        }
    }
}

impl Pack for LimitOrderAutoAction {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        pack_static_variant(stream, self, depth)
    }
}

impl Unpack for LimitOrderAutoAction {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        unpack_static_variant(stream, depth)
    }
}

impl ToVariant for LimitOrderAutoAction {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let body = match self {
            LimitOrderAutoAction::CreateTakeProfitOrder(action) => {
                action.to_variant(max_depth - 1)?
            }
        };
        Ok(Variant::Array(vec![
            // `static_variant::to_variant` stores `which()`, an int64_t.
            Variant::Int64(self.which() as i64),
            body,
        ]))
    }
}

impl FromVariant for LimitOrderAutoAction {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let array = value.get_array()?;
        if array.len() < 2 {
            return Ok(LimitOrderAutoAction::CreateTakeProfitOrder(
                CreateTakeProfitOrderAction::new(),
            ));
        }
        let which = array[0].as_uint64()?;
        match which {
            0 => Ok(LimitOrderAutoAction::CreateTakeProfitOrder(
                CreateTakeProfitOrderAction::from_variant(&array[1], max_depth - 1)?,
            )),
            other => Err(VariantError::IndexOutOfBounds {
                index: other as usize,
                len: 1,
            }),
        }
    }
}

/// `limit_order_create_operation::options_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitOrderCreateOptions {
    /// Automatic actions when the order is filled or partially filled.
    pub on_fill: Option<Vec<LimitOrderAutoAction>>,
}

impl ExtensionValue for LimitOrderCreateOptions {
    const FIELD_NAMES: &'static [&'static str] = &["on_fill"];

    fn field_is_valid(&self, index: usize) -> bool {
        index == 0 && self.on_fill.is_some()
    }

    fn field_pack<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        if index == 0 {
            if let Some(value) = &self.on_fill {
                fc_io::varint::UnsignedInt(0).pack(stream, depth)?;
                value.pack(stream, depth)?;
            }
        }
        Ok(())
    }

    fn field_unpack<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError> {
        if index == 0 {
            self.on_fill = Some(Vec::unpack(stream, depth)?);
        }
        Ok(())
    }

    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        if index == 0 {
            return self.on_fill.to_variant(max_depth).map(Some);
        }
        Ok(None)
    }

    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        if index == 0 {
            self.on_fill = Some(Vec::<LimitOrderAutoAction>::from_variant(value, max_depth)?);
        }
        Ok(())
    }
}

/// `limit_order_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LimitOrderCreateFeeParams {
    pub fee: u64,
}

impl Default for LimitOrderCreateFeeParams {
    fn default() -> Self {
        LimitOrderCreateFeeParams {
            fee: 5 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `limit_order_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LimitOrderUpdateFeeParams {
    pub fee: u64,
}

impl Default for LimitOrderUpdateFeeParams {
    fn default() -> Self {
        LimitOrderUpdateFeeParams {
            fee: (BLOCKCHAIN_PRECISION * 3) / 8,
        }
    }
}

/// `limit_order_cancel_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct LimitOrderCancelFeeParams {
    pub fee: u64,
}

/// `call_order_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallOrderUpdateFeeParams {
    pub fee: u64,
}

impl Default for CallOrderUpdateFeeParams {
    fn default() -> Self {
        CallOrderUpdateFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `bid_collateral_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BidCollateralFeeParams {
    pub fee: u64,
}

impl Default for BidCollateralFeeParams {
    fn default() -> Self {
        BidCollateralFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `fill_order_operation::fee_params_t`, empty because it is virtual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct FillOrderFeeParams {}

/// `execute_bid_operation::fee_params_t`, empty because it is virtual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExecuteBidFeeParams {}

crate::impl_reflected!(LimitOrderCreateFeeParams { fee });
crate::impl_reflected!(LimitOrderUpdateFeeParams { fee });
crate::impl_reflected!(LimitOrderCancelFeeParams { fee });
crate::impl_reflected!(CallOrderUpdateFeeParams { fee });
crate::impl_reflected!(BidCollateralFeeParams { fee });
crate::impl_reflected!(FillOrderFeeParams {});
crate::impl_reflected!(ExecuteBidFeeParams {});

/// `limit_order_create_operation`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitOrderCreateOperation {
    pub fee: Asset,
    pub seller: AccountId,
    pub amount_to_sell: Asset,
    pub min_to_receive: Asset,
    /// The order is removed from the books if not filled by then.
    pub expiration: TimePointSec,
    /// If set, the entire order must be filled or the operation is rejected.
    pub fill_or_kill: bool,
    pub extensions: Extension<LimitOrderCreateOptions>,
}

impl Default for LimitOrderCreateOperation {
    /// The C++ member initializer: `expiration = time_point_sec::maximum()`.
    fn default() -> Self {
        LimitOrderCreateOperation {
            fee: Asset::default(),
            seller: AccountId::default(),
            amount_to_sell: Asset::default(),
            min_to_receive: Asset::default(),
            expiration: TimePointSec::maximum(),
            fill_or_kill: false,
            extensions: Extension::new(),
        }
    }
}

impl LimitOrderCreateOperation {
    /// The default expiration: `time_point_sec::maximum()`.
    pub fn default_expiration() -> TimePointSec {
        TimePointSec::maximum()
    }

    /// `get_market()`: the two asset ids, in ascending order.
    pub fn get_market(&self) -> (AssetId, AssetId) {
        if self.amount_to_sell.asset_id.to_object_id() < self.min_to_receive.asset_id.to_object_id()
        {
            (self.amount_to_sell.asset_id, self.min_to_receive.asset_id)
        } else {
            (self.min_to_receive.asset_id, self.amount_to_sell.asset_id)
        }
    }

    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.seller
    }

    /// `get_price()`: `amount_to_sell / min_to_receive`.
    pub fn get_price(&self) -> Result<Price, Exception> {
        asset_div(&self.amount_to_sell, &self.min_to_receive)
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.amount_to_sell.asset_id == self.min_to_receive.asset_id {
            return Err(assert_exception(
                "amount_to_sell and min_to_receive must be different assets",
            ));
        }
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.amount_to_sell.amount <= 0 {
            return Err(assert_exception("amount_to_sell must be positive"));
        }
        if self.min_to_receive.amount <= 0 {
            return Err(assert_exception("min_to_receive must be positive"));
        }
        if let Some(actions) = &self.extensions.value.on_fill {
            // Note: an empty on_fill action list is allowed.
            for action in actions {
                action.validate()?;
            }
        }
        Ok(())
    }

    /// The base `calculate_fee`: the fee parameter itself, as a checked
    /// `share_type`.
    pub fn calculate_fee(
        &self,
        params: &LimitOrderCreateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

impl Pack for LimitOrderCreateOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.seller.pack(stream, child)?;
        self.amount_to_sell.pack(stream, child)?;
        self.min_to_receive.pack(stream, child)?;
        self.expiration.sec_since_epoch().pack(stream, child)?;
        self.fill_or_kill.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for LimitOrderCreateOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(LimitOrderCreateOperation {
            fee: Asset::unpack(stream, child)?,
            seller: AccountId::unpack(stream, child)?,
            amount_to_sell: Asset::unpack(stream, child)?,
            min_to_receive: Asset::unpack(stream, child)?,
            expiration: TimePointSec::new(u32::unpack(stream, child)?),
            fill_or_kill: bool::unpack(stream, child)?,
            extensions: Extension::unpack(stream, child)?,
        })
    }
}

impl ToVariant for LimitOrderCreateOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("fee", self.fee.to_variant(max_depth - 1)?);
        object.push("seller", self.seller.to_variant(max_depth - 1)?);
        object.push(
            "amount_to_sell",
            self.amount_to_sell.to_variant(max_depth - 1)?,
        );
        object.push(
            "min_to_receive",
            self.min_to_receive.to_variant(max_depth - 1)?,
        );
        object.push("expiration", self.expiration.to_variant(max_depth - 1)?);
        object.push("fill_or_kill", self.fill_or_kill.to_variant(max_depth - 1)?);
        object.push("extensions", self.extensions.to_variant(max_depth - 1)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for LimitOrderCreateOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = LimitOrderCreateOperation::default();
        if let Some(item) = object.get("fee") {
            result.fee = Asset::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("seller") {
            result.seller = AccountId::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("amount_to_sell") {
            result.amount_to_sell = Asset::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("min_to_receive") {
            result.min_to_receive = Asset::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("expiration") {
            result.expiration = time_point_sec_from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("fill_or_kill") {
            result.fill_or_kill = bool::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("extensions") {
            result.extensions = Extension::from_variant(item, max_depth - 1)?;
        }
        Ok(result)
    }
}

/// `limit_order_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitOrderUpdateOperation {
    pub fee: Asset,
    pub seller: AccountId,
    pub order: LimitOrderId,
    pub new_price: Option<Price>,
    pub delta_amount_to_sell: Option<Asset>,
    pub new_expiration: Option<TimePointSec>,
    /// Automatic actions when the order is filled or partially filled.
    pub on_fill: Option<Vec<LimitOrderAutoAction>>,
    pub extensions: Extensions,
}

impl LimitOrderUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.seller
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("Fee must not be negative"));
        }
        if self.new_price.is_none()
            && self.delta_amount_to_sell.is_none()
            && self.new_expiration.is_none()
            && self.on_fill.is_none()
        {
            return Err(assert_exception(
                "Cannot update limit order if nothing is specified to update",
            ));
        }
        if let Some(price) = &self.new_price {
            price.validate(false)?;
        }
        if let Some(amount) = &self.delta_amount_to_sell {
            if amount.amount == 0 {
                return Err(assert_exception("Cannot change limit order amount by zero"));
            }
        }
        if let Some(actions) = &self.on_fill {
            for action in actions {
                action.validate()?;
            }
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LimitOrderUpdateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

impl Pack for LimitOrderUpdateOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.seller.pack(stream, child)?;
        self.order.pack(stream, child)?;
        self.new_price.pack(stream, child)?;
        self.delta_amount_to_sell.pack(stream, child)?;
        match &self.new_expiration {
            Some(value) => {
                true.pack(stream, child)?;
                value.sec_since_epoch().pack(stream, child)?;
            }
            None => false.pack(stream, child)?,
        }
        self.on_fill.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for LimitOrderUpdateOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let fee = Asset::unpack(stream, child)?;
        let seller = AccountId::unpack(stream, child)?;
        let order = LimitOrderId::unpack(stream, child)?;
        let new_price = Option::<Price>::unpack(stream, child)?;
        let delta_amount_to_sell = Option::<Asset>::unpack(stream, child)?;
        let new_expiration = if bool::unpack(stream, child)? {
            Some(TimePointSec::new(u32::unpack(stream, child)?))
        } else {
            None
        };
        let on_fill = Option::<Vec<LimitOrderAutoAction>>::unpack(stream, child)?;
        let extensions = Extensions::unpack(stream, child)?;
        Ok(LimitOrderUpdateOperation {
            fee,
            seller,
            order,
            new_price,
            delta_amount_to_sell,
            new_expiration,
            on_fill,
            extensions,
        })
    }
}

impl ToVariant for LimitOrderUpdateOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("fee", self.fee.to_variant(max_depth - 1)?);
        object.push("seller", self.seller.to_variant(max_depth - 1)?);
        object.push("order", self.order.to_variant(max_depth - 1)?);
        object.push("new_price", self.new_price.to_variant(max_depth - 1)?);
        object.push(
            "delta_amount_to_sell",
            self.delta_amount_to_sell.to_variant(max_depth - 1)?,
        );
        object.push(
            "new_expiration",
            self.new_expiration.to_variant(max_depth - 1)?,
        );
        object.push("on_fill", self.on_fill.to_variant(max_depth - 1)?);
        object.push("extensions", self.extensions.to_variant(max_depth - 1)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for LimitOrderUpdateOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = LimitOrderUpdateOperation::default();
        if let Some(item) = object.get("fee") {
            result.fee = Asset::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("seller") {
            result.seller = AccountId::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("order") {
            result.order = LimitOrderId::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("new_price") {
            result.new_price = Option::<Price>::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("delta_amount_to_sell") {
            result.delta_amount_to_sell = Option::<Asset>::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("new_expiration") {
            result.new_expiration = match Option::<Variant>::from_variant(item, max_depth - 1)? {
                Some(inner) => Some(time_point_sec_from_variant(&inner, max_depth - 1)?),
                None => None,
            };
        }
        if let Some(item) = object.get("on_fill") {
            result.on_fill =
                Option::<Vec<LimitOrderAutoAction>>::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("extensions") {
            result.extensions = Extensions::from_variant(item, max_depth - 1)?;
        }
        Ok(result)
    }
}

/// `limit_order_cancel_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitOrderCancelOperation {
    pub fee: Asset,
    pub order: LimitOrderId,
    /// Must be `order->seller`.
    pub fee_paying_account: AccountId,
    pub extensions: Extensions,
}

impl LimitOrderCancelOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.fee_paying_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LimitOrderCancelFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(LimitOrderCancelOperation {
    fee,
    fee_paying_account,
    order,
    extensions,
});

/// `call_order_update_operation::options_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallOrderUpdateOptions {
    /// Maximum collateral ratio to maintain when selling collateral on a
    /// margin call.
    pub target_collateral_ratio: Option<u16>,
}

impl ExtensionValue for CallOrderUpdateOptions {
    const FIELD_NAMES: &'static [&'static str] = &["target_collateral_ratio"];

    fn field_is_valid(&self, index: usize) -> bool {
        index == 0 && self.target_collateral_ratio.is_some()
    }

    fn field_pack<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        if index == 0 {
            if let Some(value) = self.target_collateral_ratio {
                fc_io::varint::UnsignedInt(0).pack(stream, depth)?;
                value.pack(stream, depth)?;
            }
        }
        Ok(())
    }

    fn field_unpack<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError> {
        if index == 0 {
            self.target_collateral_ratio = Some(u16::unpack(stream, depth)?);
        }
        Ok(())
    }

    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        if index == 0 {
            return self.target_collateral_ratio.to_variant(max_depth).map(Some);
        }
        Ok(None)
    }

    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        if index == 0 {
            self.target_collateral_ratio = Some(u16::from_variant(value, max_depth)?);
        }
        Ok(())
    }
}

/// `call_order_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallOrderUpdateOperation {
    pub fee: Asset,
    /// Pays the fee, collateral and cover.
    pub funding_account: AccountId,
    pub delta_collateral: Asset,
    /// Negative to issue new debt.
    pub delta_debt: Asset,
    pub extensions: Extension<CallOrderUpdateOptions>,
}

impl CallOrderUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.funding_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.delta_collateral.asset_id == self.delta_debt.asset_id {
            return Err(assert_exception(
                "delta_collateral and delta_debt must be different assets",
            ));
        }
        if self.delta_collateral.amount == 0 && self.delta_debt.amount == 0 {
            return Err(assert_exception(
                "delta_collateral and delta_debt cannot both be zero",
            ));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &CallOrderUpdateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(CallOrderUpdateOperation {
    fee,
    funding_account,
    delta_collateral,
    delta_debt,
    extensions,
});

/// `fill_order_operation`, a virtual operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillOrderOperation {
    pub order_id: ObjectIdType,
    pub account_id: AccountId,
    pub pays: Asset,
    pub receives: Asset,
    /// Paid by the receiving account.
    pub fee: Asset,
    pub fill_price: Price,
    pub is_maker: bool,
}

impl Default for FillOrderOperation {
    /// The C++ member initializer: `is_maker = true`.
    fn default() -> Self {
        FillOrderOperation {
            order_id: ObjectIdType::default(),
            account_id: AccountId::default(),
            pays: Asset::default(),
            receives: Asset::default(),
            fee: Asset::default(),
            fill_price: Price::default(),
            is_maker: true,
        }
    }
}

impl FillOrderOperation {
    /// The C++ constructor.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        order_id: ObjectIdType,
        account_id: AccountId,
        pays: Asset,
        receives: Asset,
        fee: Asset,
        fill_price: Price,
        is_maker: bool,
    ) -> Self {
        FillOrderOperation {
            order_id,
            account_id,
            pays,
            receives,
            fee,
            fill_price,
            is_maker,
        }
    }

    /// `get_market()`.
    pub fn get_market(&self) -> (AssetId, AssetId) {
        if self.pays.asset_id.to_object_id() < self.receives.asset_id.to_object_id() {
            (self.pays.asset_id, self.receives.asset_id)
        } else {
            (self.receives.asset_id, self.pays.asset_id)
        }
    }

    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account_id
    }

    /// `validate()`: a virtual operation can never appear in a transaction.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(assert_exception("virtual operation"))
    }

    /// `calculate_fee`: virtual operations are free.
    pub fn calculate_fee(&self, _params: &FillOrderFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

crate::impl_reflected!(FillOrderOperation {
    fee,
    order_id,
    account_id,
    pays,
    receives,
    fill_price,
    is_maker,
});

/// `bid_collateral_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BidCollateralOperation {
    pub fee: Asset,
    /// Pays the fee and the additional collateral.
    pub bidder: AccountId,
    pub additional_collateral: Asset,
    pub debt_covered: Asset,
    pub extensions: Extensions,
}

impl BidCollateralOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.bidder
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if !(self.debt_covered.amount == 0
            || (self.debt_covered.amount > 0 && self.additional_collateral.amount > 0))
        {
            return Err(assert_exception(
                "debt_covered must be zero, or both amounts must be positive",
            ));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &BidCollateralFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(BidCollateralOperation {
    fee,
    bidder,
    additional_collateral,
    debt_covered,
    extensions,
});

/// `execute_bid_operation`, a virtual operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecuteBidOperation {
    pub bidder: AccountId,
    pub debt: Asset,
    pub collateral: Asset,
    pub fee: Asset,
}

impl ExecuteBidOperation {
    /// The C++ constructor.
    pub fn new(bidder: AccountId, debt: Asset, collateral: Asset) -> Self {
        ExecuteBidOperation {
            bidder,
            debt,
            collateral,
            fee: Asset::default(),
        }
    }

    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.bidder
    }

    /// `validate()`: a virtual operation.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(assert_exception("virtual operation"))
    }

    /// `calculate_fee`: virtual operations are free.
    pub fn calculate_fee(&self, _params: &ExecuteBidFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

crate::impl_reflected!(ExecuteBidOperation {
    fee,
    bidder,
    debt,
    collateral,
});

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::to_variant;
    use fc_io::raw::{pack, unpack};
    use crate::types::config::MAX_SHARE_SUPPLY;
    use crate::types::ids::AssetId as Id;

    fn aid(instance: u64) -> AssetId {
        Id::new(instance).unwrap()
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, aid(id))
    }

    #[test]
    fn take_profit_order_validation() {
        let mut action = CreateTakeProfitOrderAction::new();
        action.spread_percent = 100;
        action.expiration_seconds = 60;
        action.validate().unwrap();
        assert_eq!(action.size_percent, 10_000);

        action.spread_percent = 0;
        assert!(action.validate().is_err());
        action.spread_percent = 1;
        action.size_percent = 0;
        assert!(action.validate().is_err());
        action.size_percent = 10_001;
        assert!(action.validate().is_err());
        action.size_percent = 1;
        action.expiration_seconds = 0;
        assert!(action.validate().is_err());
    }

    #[test]
    fn take_profit_order_serialization() {
        let action = CreateTakeProfitOrderAction {
            fee_asset_id: aid(3),
            spread_percent: 0x0102,
            size_percent: 0x0304,
            expiration_seconds: 0x0506_0708,
            repeat: true,
            extensions: Extensions::new(),
        };
        let bytes = pack(&action).unwrap();
        assert_eq!(
            bytes,
            vec![3, 0x02, 0x01, 0x04, 0x03, 0x08, 0x07, 0x06, 0x05, 1, 0]
        );
        assert_eq!(
            unpack::<CreateTakeProfitOrderAction>(&bytes).unwrap(),
            action
        );

        let variant = to_variant(&action, 200).unwrap();
        assert_eq!(
            CreateTakeProfitOrderAction::from_variant(&variant, 200).unwrap(),
            action
        );
    }

    #[test]
    fn auto_action_is_a_tagged_variant() {
        let action =
            LimitOrderAutoAction::CreateTakeProfitOrder(CreateTakeProfitOrderAction::new());
        let bytes = pack(&action).unwrap();
        assert_eq!(bytes[0], 0);
        assert_eq!(unpack::<LimitOrderAutoAction>(&bytes).unwrap(), action);
        let variant = to_variant(&action, 200).unwrap();
        let array = variant.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 0);
        assert_eq!(
            LimitOrderAutoAction::from_variant(&variant, 200).unwrap(),
            action
        );
        assert!(unpack::<LimitOrderAutoAction>(&[1]).is_err());
    }

    #[test]
    fn limit_order_create_validation() {
        let mut op = LimitOrderCreateOperation::default();
        op.amount_to_sell = asset(10, 1);
        op.min_to_receive = asset(20, 2);
        op.validate().unwrap();

        op.amount_to_sell = asset(10, 2);
        assert!(op.validate().is_err());
        op.amount_to_sell = asset(0, 1);
        assert!(op.validate().is_err());
        op.amount_to_sell = asset(-1, 1);
        assert!(op.validate().is_err());
        op.amount_to_sell = asset(1, 1);
        op.min_to_receive = asset(0, 2);
        assert!(op.validate().is_err());
        op.min_to_receive = asset(1, 2);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn limit_order_create_on_fill_validation() {
        let mut op = LimitOrderCreateOperation::default();
        op.amount_to_sell = asset(10, 1);
        op.min_to_receive = asset(20, 2);
        let mut action = CreateTakeProfitOrderAction::new();
        action.spread_percent = 10;
        action.expiration_seconds = 10;
        op.extensions.value.on_fill =
            Some(vec![LimitOrderAutoAction::CreateTakeProfitOrder(action)]);
        op.validate().unwrap();
        op.extensions.value.on_fill = Some(vec![LimitOrderAutoAction::CreateTakeProfitOrder(
            CreateTakeProfitOrderAction::new(),
        )]);
        assert!(op.validate().is_err());
        // An empty list is allowed.
        op.extensions.value.on_fill = Some(Vec::new());
        op.validate().unwrap();
    }

    #[test]
    fn limit_order_create_serialization_is_exact() {
        let op = LimitOrderCreateOperation {
            fee: asset(5, 0),
            seller: account(7),
            amount_to_sell: asset(100, 1),
            min_to_receive: asset(200, 2),
            expiration: TimePointSec::new(0x0102_0304),
            fill_or_kill: true,
            extensions: Extension::new(),
        };
        let bytes = pack(&op).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&5i64.to_le_bytes());
        expected.push(0); // fee asset id
        expected.push(7); // seller
        expected.extend_from_slice(&100i64.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&200i64.to_le_bytes());
        expected.push(2);
        expected.extend_from_slice(&0x0102_0304u32.to_le_bytes());
        expected.push(1);
        expected.push(0); // empty extensions
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<LimitOrderCreateOperation>(&bytes).unwrap(), op);

        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            LimitOrderCreateOperation::from_variant(&variant, 200).unwrap(),
            op
        );
        assert_eq!(op.expiration, TimePointSec::new(0x0102_0304),);
        assert_eq!(op.get_market(), (aid(1), aid(2)));
        assert_eq!(
            op.get_price().unwrap(),
            Price::new(asset(100, 1), asset(200, 2))
        );
        assert_eq!(op.fee_payer(), account(7));
        assert_eq!(
            op.calculate_fee(&LimitOrderCreateFeeParams::default())
                .unwrap()
                .get(),
            500_000
        );
    }

    #[test]
    fn limit_order_update_validation() {
        let mut op = LimitOrderUpdateOperation::default();
        assert!(op.validate().is_err());
        op.new_price = Some(Price::new(asset(1, 1), asset(2, 2)));
        op.validate().unwrap();
        op.new_price = Some(Price::new(asset(0, 1), asset(2, 2)));
        assert!(op.validate().is_err());
        op.new_price = None;
        op.delta_amount_to_sell = Some(asset(0, 1));
        assert!(op.validate().is_err());
        op.delta_amount_to_sell = Some(asset(1, 1));
        op.validate().unwrap();
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn limit_order_update_serialization() {
        let op = LimitOrderUpdateOperation {
            fee: asset(1, 0),
            seller: account(2),
            order: LimitOrderId::new(3).unwrap(),
            new_price: Some(Price::new(asset(4, 1), asset(5, 2))),
            delta_amount_to_sell: Some(asset(6, 1)),
            new_expiration: Some(TimePointSec::new(7)),
            on_fill: Some(vec![LimitOrderAutoAction::CreateTakeProfitOrder(
                CreateTakeProfitOrderAction::new(),
            )]),
            extensions: Extensions::new(),
        };
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<LimitOrderUpdateOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            LimitOrderUpdateOperation::from_variant(&variant, 200).unwrap(),
            op
        );
        // A missing expiration packs as a bare false.
        let op = LimitOrderUpdateOperation::default();
        let bytes = pack(&op).unwrap();
        assert_eq!(bytes[bytes.len() - 2], 0);
    }

    #[test]
    fn limit_order_cancel() {
        let op = LimitOrderCancelOperation {
            fee: asset(1, 0),
            order: LimitOrderId::new(2).unwrap(),
            fee_paying_account: account(3),
            extensions: Extensions::new(),
        };
        op.validate().unwrap();
        assert_eq!(op.fee_payer(), account(3));
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<LimitOrderCancelOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            LimitOrderCancelOperation::from_variant(&variant, 200).unwrap(),
            op
        );
        let mut bad = op.clone();
        bad.fee = asset(-1, 0);
        assert!(bad.validate().is_err());
    }

    #[test]
    fn call_order_update() {
        let mut op = CallOrderUpdateOperation::default();
        op.delta_collateral = asset(10, 1);
        op.delta_debt = asset(-20, 2);
        op.validate().unwrap();
        op.extensions.value.target_collateral_ratio = Some(2000);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<CallOrderUpdateOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            CallOrderUpdateOperation::from_variant(&variant, 200).unwrap(),
            op
        );

        op.delta_debt = asset(-20, 1);
        assert!(op.validate().is_err());
        op.delta_debt = asset(0, 2);
        op.delta_collateral = asset(0, 1);
        assert!(op.validate().is_err());
        op.delta_collateral = asset(0, 1);
        op.delta_debt = asset(0, 2);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn fill_order_and_execute_bid_are_virtual() {
        let fill = FillOrderOperation::new(
            ObjectIdType::new(1, 7, 9).unwrap(),
            account(1),
            asset(2, 3),
            asset(4, 5),
            asset(0, 0),
            Price::new(asset(2, 3), asset(4, 5)),
            true,
        );
        assert!(fill.validate().is_err());
        assert_eq!(fill.fee_payer(), account(1));
        assert_eq!(fill.get_market(), (aid(3), aid(5)));
        assert_eq!(fill.calculate_fee(&FillOrderFeeParams {}).unwrap().get(), 0);
        let bytes = pack(&fill).unwrap();
        assert_eq!(unpack::<FillOrderOperation>(&bytes).unwrap(), fill);
        let variant = to_variant(&fill, 200).unwrap();
        assert_eq!(
            FillOrderOperation::from_variant(&variant, 200).unwrap(),
            fill
        );

        let execute = ExecuteBidOperation::new(account(1), asset(2, 3), asset(4, 5));
        assert!(execute.validate().is_err());
        assert_eq!(execute.fee_payer(), account(1));
        assert_eq!(
            execute
                .calculate_fee(&ExecuteBidFeeParams {})
                .unwrap()
                .get(),
            0
        );
        let bytes = pack(&execute).unwrap();
        assert_eq!(unpack::<ExecuteBidOperation>(&bytes).unwrap(), execute);
        let variant = to_variant(&execute, 200).unwrap();
        assert_eq!(
            ExecuteBidOperation::from_variant(&variant, 200).unwrap(),
            execute
        );
    }

    #[test]
    fn bid_collateral() {
        let mut op = BidCollateralOperation::default();
        op.validate().unwrap();
        op.debt_covered = asset(10, 1);
        assert!(op.validate().is_err());
        op.additional_collateral = asset(10, 2);
        op.validate().unwrap();
        op.debt_covered = asset(-1, 1);
        assert!(op.validate().is_err());
        op.debt_covered = asset(10, 1);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = asset(1, 0);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<BidCollateralOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            BidCollateralOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn fee_params_defaults_match_the_cpp() {
        assert_eq!(LimitOrderCreateFeeParams::default().fee, 500_000);
        assert_eq!(LimitOrderUpdateFeeParams::default().fee, 37_500);
        assert_eq!(LimitOrderCancelFeeParams::default().fee, 0);
        assert_eq!(CallOrderUpdateFeeParams::default().fee, 2_000_000);
        assert_eq!(BidCollateralFeeParams::default().fee, 2_000_000);
        let _ = MAX_SHARE_SUPPLY;
        let bytes = pack(&LimitOrderCreateFeeParams::default()).unwrap();
        assert_eq!(bytes, 500_000u64.to_le_bytes().to_vec());
        assert_eq!(
            unpack::<LimitOrderCreateFeeParams>(&bytes).unwrap(),
            LimitOrderCreateFeeParams::default()
        );
        let variant = to_variant(&LimitOrderCreateFeeParams::default(), 200).unwrap();
        assert_eq!(
            variant
                .get_object()
                .unwrap()
                .index("fee")
                .unwrap()
                .as_uint64()
                .unwrap(),
            500_000
        );
        assert_eq!(
            LimitOrderCreateFeeParams::from_variant(&variant, 200).unwrap(),
            LimitOrderCreateFeeParams::default()
        );
        assert_eq!(pack(&FillOrderFeeParams {}).unwrap(), Vec::<u8>::new());
    }
}
