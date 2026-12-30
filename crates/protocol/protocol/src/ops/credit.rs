//! Credit offer and credit deal operations, ported from
//! `libraries/protocol/include/graphene/protocol/credit_offer.hpp` and
//! `libraries/protocol/credit_offer.cpp`.
//!
//! The two `flat_map` fields need their C++ ordering and keep duplicate
//! handling: [`CollateralMap`] is a sorted vector of `(asset_id, price)` and
//! [`BorrowersMap`] of `(account_id, share_type)`, with `insert` keeping the
//! first value of a duplicate key like `boost::container::flat_map`.

use std::io::{Read, Write};

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use fc_io::varint::UnsignedInt;
use crate::asset::asset::Price;
use crate::types::config::{BLOCKCHAIN_PRECISION, FEE_RATE_DENOM, MAX_CREDIT_DEAL_SECS, MAX_SHARE_SUPPLY};
use crate::types::ids::{AccountId, AssetId, CreditDealId, CreditOfferId};

use crate::ops::common::{
    Asset, Extension, Extensions, ShareType, TimePointSec, assert_with, calculate_data_fee,
    pack_size_of, safe_error,
};

/// `flat_map<asset_id_type, price>` for acceptable collateral.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollateralMap {
    entries: Vec<(AssetId, Price)>,
}

impl CollateralMap {
    pub fn new() -> Self {
        CollateralMap::default()
    }

    /// `flat_map::insert`: keep the existing value of a duplicate key.
    pub fn insert(&mut self, key: AssetId, value: Price) {
        match self.entries.binary_search_by(|(entry, _)| entry.cmp(&key)) {
            Ok(_) => {}
            Err(position) => self.entries.insert(position, (key, value)),
        }
    }

    pub fn get(&self, key: &AssetId) -> Option<&Price> {
        self.entries
            .binary_search_by(|(entry, _)| entry.cmp(key))
            .ok()
            .map(|position| &self.entries[position].1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&AssetId, &Price)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn as_slice(&self) -> &[(AssetId, Price)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Pack for CollateralMap {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.entries.len() as u64).pack(stream, child)?;
        for (key, value) in &self.entries {
            key.pack(stream, child)?;
            value.pack(stream, child)?;
        }
        Ok(())
    }
}

impl Unpack for CollateralMap {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut map = CollateralMap::new();
        for _ in 0..size {
            let key = AssetId::unpack(stream, child)?;
            let value = Price::unpack(stream, child)?;
            map.insert(key, value);
        }
        Ok(map)
    }
}

impl ToVariant for CollateralMap {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let pair_depth = max_depth - 1;
        check_max_depth(pair_depth)?;
        let element_depth = pair_depth - 1;
        let mut items = Vec::with_capacity(self.entries.len());
        for (key, value) in &self.entries {
            items.push(Variant::Array(vec![
                key.to_variant(element_depth)?,
                value.to_variant(element_depth)?,
            ]));
        }
        Ok(Variant::Array(items))
    }
}

impl FromVariant for CollateralMap {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let pair_depth = max_depth - 1;
        check_max_depth(pair_depth)?;
        let element_depth = pair_depth - 1;
        let items = value.get_array()?;
        let mut map = CollateralMap::new();
        for item in items {
            let pair = item.get_array()?;
            if pair.len() < 2 {
                return Err(VariantError::IndexOutOfBounds {
                    index: 1,
                    len: pair.len(),
                });
            }
            map.insert(
                AssetId::from_variant(&pair[0], element_depth)?,
                Price::from_variant(&pair[1], element_depth)?,
            );
        }
        Ok(map)
    }
}

/// `flat_map<account_id_type, share_type>` for acceptable borrowers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BorrowersMap {
    entries: Vec<(AccountId, ShareType)>,
}

impl BorrowersMap {
    pub fn new() -> Self {
        BorrowersMap::default()
    }

    /// `flat_map::insert`: keep the existing value of a duplicate key.
    pub fn insert(&mut self, key: AccountId, value: ShareType) {
        match self.entries.binary_search_by(|(entry, _)| entry.cmp(&key)) {
            Ok(_) => {}
            Err(position) => self.entries.insert(position, (key, value)),
        }
    }

    pub fn get(&self, key: &AccountId) -> Option<&ShareType> {
        self.entries
            .binary_search_by(|(entry, _)| entry.cmp(key))
            .ok()
            .map(|position| &self.entries[position].1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&AccountId, &ShareType)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn as_slice(&self) -> &[(AccountId, ShareType)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Pack for BorrowersMap {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.entries.len() as u64).pack(stream, child)?;
        for (key, value) in &self.entries {
            key.pack(stream, child)?;
            value.get().pack(stream, child)?;
        }
        Ok(())
    }
}

impl Unpack for BorrowersMap {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut map = BorrowersMap::new();
        for _ in 0..size {
            let key = AccountId::unpack(stream, child)?;
            let value = Safe::new(i64::unpack(stream, child)?);
            map.insert(key, value);
        }
        Ok(map)
    }
}

impl ToVariant for BorrowersMap {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let pair_depth = max_depth - 1;
        check_max_depth(pair_depth)?;
        let element_depth = pair_depth - 1;
        let mut items = Vec::with_capacity(self.entries.len());
        for (key, value) in &self.entries {
            items.push(Variant::Array(vec![
                key.to_variant(element_depth)?,
                Variant::Int64(value.get()),
            ]));
        }
        Ok(Variant::Array(items))
    }
}

impl FromVariant for BorrowersMap {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let pair_depth = max_depth - 1;
        check_max_depth(pair_depth)?;
        let element_depth = pair_depth - 1;
        let items = value.get_array()?;
        let mut map = BorrowersMap::new();
        for item in items {
            let pair = item.get_array()?;
            if pair.len() < 2 {
                return Err(VariantError::IndexOutOfBounds {
                    index: 1,
                    len: pair.len(),
                });
            }
            map.insert(
                AccountId::from_variant(&pair[0], element_depth)?,
                Safe::new(pair[1].as_int64()?),
            );
        }
        Ok(map)
    }
}

/// `credit_offer_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditOfferCreateFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for CreditOfferCreateFeeParams {
    fn default() -> Self {
        CreditOfferCreateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
            price_per_kbyte: BLOCKCHAIN_PRECISION as u32,
        }
    }
}

/// `credit_offer_delete_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreditOfferDeleteFeeParams {
    pub fee: u64,
}

/// `credit_offer_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditOfferUpdateFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for CreditOfferUpdateFeeParams {
    fn default() -> Self {
        CreditOfferUpdateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
            price_per_kbyte: BLOCKCHAIN_PRECISION as u32,
        }
    }
}

/// `credit_offer_accept_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditOfferAcceptFeeParams {
    pub fee: u64,
}

impl Default for CreditOfferAcceptFeeParams {
    fn default() -> Self {
        CreditOfferAcceptFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `credit_deal_repay_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditDealRepayFeeParams {
    pub fee: u64,
}

impl Default for CreditDealRepayFeeParams {
    fn default() -> Self {
        CreditDealRepayFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `credit_deal_expired_operation::fee_params_t` (a virtual operation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreditDealExpiredFeeParams {}

/// `credit_deal_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditDealUpdateFeeParams {
    pub fee: u64,
}

impl Default for CreditDealUpdateFeeParams {
    fn default() -> Self {
        CreditDealUpdateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `credit_deal_auto_repayment_type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CreditDealAutoRepaymentType {
    /// Do not repay automatically.
    #[default]
    NoAutoRepayment = 0,
    /// Repay fully when the balance is sufficient.
    OnlyFullRepayment = 1,
    /// Repay as much as the balance allows.
    AllowPartialRepayment = 2,
}

impl CreditDealAutoRepaymentType {
    /// `CDAR_TYPE_COUNT`.
    pub const COUNT: u8 = 3;

    /// The numeric value.
    pub fn value(self) -> u8 {
        self as u8
    }
}

/// `validate_acceptable_collateral` from `credit_offer.cpp`.
fn validate_acceptable_collateral(
    acceptable_collateral: &CollateralMap,
    asset_type: Option<AssetId>,
) -> Result<(), Exception> {
    assert_with(
        !acceptable_collateral.is_empty(),
        "Acceptable collateral list should not be empty",
    )?;
    let asset_type = match asset_type {
        Some(id) => id,
        None => acceptable_collateral
            .as_slice()
            .first()
            .expect("not empty")
            .1
            .base
            .asset_id,
    };
    for (collateral_asset_type, collateral_price) in acceptable_collateral.iter() {
        assert_with(
            collateral_price.base.asset_id == asset_type,
            "Base asset ID in price of acceptable collateral should be same as offer asset type",
        )?;
        assert_with(
            collateral_price.quote.asset_id == *collateral_asset_type,
            "Quote asset ID in price of acceptable collateral should be same as collateral asset type",
        )?;
        collateral_price.validate(true)?;
    }
    Ok(())
}

/// `validate_acceptable_borrowers` from `credit_offer.cpp`.
fn validate_acceptable_borrowers(acceptable_borrowers: &BorrowersMap) -> Result<(), Exception> {
    for (_borrower, max_borrow_amount) in acceptable_borrowers.iter() {
        assert_with(
            *max_borrow_amount >= 0,
            "Maximum amount to borrow for acceptable borrowers should not be negative",
        )?;
        assert_with(
            *max_borrow_amount <= MAX_SHARE_SUPPLY,
            "Maximum amount to borrow for acceptable borrowers should not be greater than the maximum share supply",
        )?;
    }
    Ok(())
}

/// `credit_offer_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditOfferCreateOperation {
    pub fee: Asset,
    pub owner_account: AccountId,
    pub asset_type: AssetId,
    pub balance: ShareType,
    pub fee_rate: u32,
    pub max_duration_seconds: u32,
    pub min_deal_amount: ShareType,
    pub enabled: bool,
    pub auto_disable_time: TimePointSec,
    pub acceptable_collateral: CollateralMap,
    pub acceptable_borrowers: BorrowersMap,
    pub extensions: Extensions,
}

crate::impl_op_codec!(CreditOfferCreateOperation {
    fee,
    owner_account,
    asset_type,
    balance: share,
    fee_rate,
    max_duration_seconds,
    min_deal_amount: share,
    enabled,
    auto_disable_time,
    acceptable_collateral,
    acceptable_borrowers,
    extensions,
});

impl CreditOfferCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(self.balance > 0, "Balance should be positive")?;
        assert_with(
            self.max_duration_seconds as i64 <= MAX_CREDIT_DEAL_SECS,
            "Maximum duration should not be greater than the maximum",
        )?;
        assert_with(
            self.min_deal_amount >= 0,
            "Minimum deal amount should not be negative",
        )?;
        assert_with(
            self.min_deal_amount <= MAX_SHARE_SUPPLY,
            "Minimum deal amount should not be greater than the maximum share supply",
        )?;
        validate_acceptable_collateral(&self.acceptable_collateral, Some(self.asset_type))?;
        validate_acceptable_borrowers(&self.acceptable_borrowers)
    }

    /// `calculate_fee(fee_params_t)`: base fee plus the data fee.
    pub fn calculate_fee(
        &self,
        params: &CreditOfferCreateFeeParams,
    ) -> Result<ShareType, Exception> {
        let mut core = Safe::new(params.fee as i64);
        let data_fee = calculate_data_fee(pack_size_of(self)?, params.price_per_kbyte as u64)?;
        core = core.checked_add(Safe::new(data_fee as i64)).map_err(safe_error)?;
        Ok(core)
    }
}

/// `credit_offer_delete_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditOfferDeleteOperation {
    pub fee: Asset,
    pub owner_account: AccountId,
    pub offer_id: CreditOfferId,
    pub extensions: Extensions,
}

crate::impl_op_codec!(CreditOfferDeleteOperation {
    fee,
    owner_account,
    offer_id,
    extensions,
});

impl CreditOfferDeleteOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        Ok(())
    }
}

/// `credit_offer_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditOfferUpdateOperation {
    pub fee: Asset,
    pub owner_account: AccountId,
    pub offer_id: CreditOfferId,
    pub delta_amount: Option<Asset>,
    pub fee_rate: Option<u32>,
    pub max_duration_seconds: Option<u32>,
    pub min_deal_amount: Option<ShareType>,
    pub enabled: Option<bool>,
    pub auto_disable_time: Option<TimePointSec>,
    pub acceptable_collateral: Option<CollateralMap>,
    pub acceptable_borrowers: Option<BorrowersMap>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(CreditOfferUpdateOperation {
    fee,
    owner_account,
    offer_id,
    delta_amount,
    fee_rate,
    max_duration_seconds,
    min_deal_amount: opt_share,
    enabled,
    auto_disable_time,
    acceptable_collateral,
    acceptable_borrowers,
    extensions,
});

impl CreditOfferUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        let mut updating_something = false;

        if let Some(delta_amount) = &self.delta_amount {
            updating_something = true;
            assert_with(delta_amount.amount != 0, "Delta amount should not be zero")?;
        }
        if self.fee_rate.is_some() {
            updating_something = true;
        }
        if let Some(max_duration_seconds) = self.max_duration_seconds {
            updating_something = true;
            assert_with(
                max_duration_seconds as i64 <= MAX_CREDIT_DEAL_SECS,
                "Maximum duration should not be greater than the maximum",
            )?;
        }
        if let Some(min_deal_amount) = self.min_deal_amount {
            updating_something = true;
            assert_with(min_deal_amount >= 0, "Minimum deal amount should not be negative")?;
            assert_with(
                min_deal_amount <= MAX_SHARE_SUPPLY,
                "Minimum deal amount should not be greater than the maximum share supply",
            )?;
        }
        if self.enabled.is_some() {
            updating_something = true;
        }
        if self.auto_disable_time.is_some() {
            updating_something = true;
        }
        if let Some(acceptable_collateral) = &self.acceptable_collateral {
            updating_something = true;
            // The base asset ID is checked by the evaluator.
            validate_acceptable_collateral(acceptable_collateral, None)?;
        }
        if let Some(acceptable_borrowers) = &self.acceptable_borrowers {
            updating_something = true;
            validate_acceptable_borrowers(acceptable_borrowers)?;
        }

        assert_with(
            updating_something,
            "Should change something - at least one of the optional data fields should be present",
        )
    }

    /// `calculate_fee(fee_params_t)`: base fee plus the data fee.
    pub fn calculate_fee(
        &self,
        params: &CreditOfferUpdateFeeParams,
    ) -> Result<ShareType, Exception> {
        let mut core = Safe::new(params.fee as i64);
        let data_fee = calculate_data_fee(pack_size_of(self)?, params.price_per_kbyte as u64)?;
        core = core.checked_add(Safe::new(data_fee as i64)).map_err(safe_error)?;
        Ok(core)
    }
}

/// `credit_offer_accept_operation::ext`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreditOfferAcceptExt {
    /// After the core-2595 hard fork, whether and how to auto-repay.
    pub auto_repay: Option<u8>,
}

crate::extension_value!(CreditOfferAcceptExt, 0 => auto_repay);

/// `credit_offer_accept_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditOfferAcceptOperation {
    pub fee: Asset,
    pub borrower: AccountId,
    pub offer_id: CreditOfferId,
    pub borrow_amount: Asset,
    pub collateral: Asset,
    pub max_fee_rate: u32,
    pub min_duration_seconds: u32,
    pub extensions: Extension<CreditOfferAcceptExt>,
}

crate::impl_op_codec!(CreditOfferAcceptOperation {
    fee,
    borrower,
    offer_id,
    borrow_amount,
    collateral,
    max_fee_rate,
    min_duration_seconds,
    extensions,
});

impl CreditOfferAcceptOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.borrower
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.borrow_amount.amount > 0,
            "Amount to borrow should be positive",
        )?;
        assert_with(
            self.collateral.amount > 0,
            "Collateral amount should be positive",
        )?;
        if let Some(auto_repay) = self.extensions.value.auto_repay {
            assert_with(
                auto_repay < CreditDealAutoRepaymentType::COUNT,
                "auto_repay should be less than the number of types",
            )?;
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &CreditOfferAcceptFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `credit_deal_repay_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditDealRepayOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub deal_id: CreditDealId,
    pub repay_amount: Asset,
    pub credit_fee: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(CreditDealRepayOperation {
    fee,
    account,
    deal_id,
    repay_amount,
    credit_fee,
    extensions,
});

impl CreditDealRepayOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.repay_amount.amount > 0,
            "Amount to repay should be positive",
        )?;
        assert_with(
            self.credit_fee.amount >= 0,
            "Credit fee should not be negative",
        )?;
        assert_with(
            self.repay_amount.asset_id == self.credit_fee.asset_id,
            "Asset type of repay amount and credit fee should be the same",
        )?;
        Ok(())
    }
}

/// `credit_deal_expired_operation`: a virtual operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditDealExpiredOperation {
    /// Only for compatibility, unused.
    pub fee: Asset,
    pub deal_id: CreditDealId,
    pub offer_id: CreditOfferId,
    pub offer_owner: AccountId,
    pub borrower: AccountId,
    pub unpaid_amount: Asset,
    pub collateral: Asset,
    pub fee_rate: u32,
}

crate::impl_op_codec!(CreditDealExpiredOperation {
    fee,
    deal_id,
    offer_id,
    offer_owner,
    borrower,
    unpaid_amount,
    collateral,
    fee_rate,
});

impl CreditDealExpiredOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.borrower
    }

    /// `validate()`: virtual operations can not be validated.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(crate::ops::common::assert_exception("virtual operation"))
    }

    /// `calculate_fee()`: zero.
    pub fn calculate_fee(&self, _params: &CreditDealExpiredFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

/// `credit_deal_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreditDealUpdateOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub deal_id: CreditDealId,
    /// The specified automatic repayment type.
    pub auto_repay: u8,
    pub extensions: Extensions,
}

crate::impl_op_codec!(CreditDealUpdateOperation {
    fee,
    account,
    deal_id,
    auto_repay,
    extensions,
});

impl CreditDealUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.auto_repay < CreditDealAutoRepaymentType::COUNT,
            "auto_repay should be less than the number of types",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &CreditDealUpdateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `GRAPHENE_FEE_RATE_DENOM`, the fee-rate denominator documented on the
/// offer structures.
pub const CREDIT_FEE_RATE_DENOM: u32 = FEE_RATE_DENOM;

crate::impl_operation_auth!(
    CreditOfferCreateOperation,
    CreditOfferDeleteOperation,
    CreditOfferUpdateOperation,
    CreditOfferAcceptOperation,
    CreditDealRepayOperation,
    CreditDealExpiredOperation,
    CreditDealUpdateOperation,
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, AssetId::new(id).unwrap())
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn price(base_amount: i64, base_id: u64, quote_amount: i64, quote_id: u64) -> Price {
        Price::new(
            asset(base_amount, base_id),
            asset(quote_amount, quote_id),
        )
    }

    fn valid_create() -> CreditOfferCreateOperation {
        let mut collateral = CollateralMap::new();
        collateral.insert(AssetId::new(3).unwrap(), price(1, 1, 2, 3));
        CreditOfferCreateOperation {
            balance: Safe::new(100),
            min_deal_amount: Safe::new(1),
            max_duration_seconds: 100,
            asset_type: AssetId::new(1).unwrap(),
            acceptable_collateral: collateral,
            ..CreditOfferCreateOperation::default()
        }
    }

    #[test]
    fn create_validation_in_order() {
        let mut op = valid_create();
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), AccountId::default());

        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = Asset::default();
        op.balance = Safe::new(0);
        assert!(op.validate().is_err());
        op.balance = Safe::new(1);
        op.max_duration_seconds = MAX_CREDIT_DEAL_SECS as u32 + 1;
        assert!(op.validate().is_err());
        op.max_duration_seconds = 1;
        op.min_deal_amount = Safe::new(-1);
        assert!(op.validate().is_err());
        op.min_deal_amount = Safe::new(MAX_SHARE_SUPPLY + 1);
        assert!(op.validate().is_err());
        op.min_deal_amount = Safe::new(1);
        op.acceptable_collateral = CollateralMap::new();
        assert!(op.validate().is_err());
        op = valid_create();
        op.acceptable_borrowers.insert(account(1), Safe::new(-1));
        assert!(op.validate().is_err());
        op.acceptable_borrowers.insert(account(1), Safe::new(MAX_SHARE_SUPPLY + 1));
        assert!(op.validate().is_err());
    }

    #[test]
    fn collateral_validation_checks_ids_and_price() {
        let mut op = valid_create();
        // The base asset must be the offer asset type.
        op.acceptable_collateral = CollateralMap::new();
        op.acceptable_collateral
            .insert(AssetId::new(3).unwrap(), price(1, 2, 2, 3));
        assert!(op.validate().is_err());
        // The quote asset must be the map key.
        op = valid_create();
        op.acceptable_collateral = CollateralMap::new();
        op.acceptable_collateral
            .insert(AssetId::new(3).unwrap(), price(1, 1, 2, 4));
        assert!(op.validate().is_err());
        // The price must be valid.
        op = valid_create();
        op.acceptable_collateral = CollateralMap::new();
        op.acceptable_collateral
            .insert(AssetId::new(3).unwrap(), price(0, 1, 2, 3));
        assert!(op.validate().is_err());
    }

    #[test]
    fn update_validation_requires_a_change() {
        let mut op = CreditOfferUpdateOperation::default();
        assert!(op.validate().is_err());
        op.fee_rate = Some(1);
        assert!(op.validate().is_ok());
        op.delta_amount = Some(Asset::default());
        assert!(op.validate().is_err());
        op.delta_amount = Some(asset(1, 0));
        op.max_duration_seconds = Some(MAX_CREDIT_DEAL_SECS as u32 + 1);
        assert!(op.validate().is_err());
        op.max_duration_seconds = None;
        op.min_deal_amount = Some(Safe::new(-1));
        assert!(op.validate().is_err());
        op.min_deal_amount = Some(Safe::new(1));
        op.acceptable_borrowers = Some(BorrowersMap::new());
        assert!(op.validate().is_ok());
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn accept_repay_update_validation() {
        let mut accept = CreditOfferAcceptOperation::default();
        assert!(accept.validate().is_err()); // borrow amount is zero
        accept.borrow_amount = asset(1, 1);
        assert!(accept.validate().is_err()); // collateral is zero
        accept.collateral = asset(1, 2);
        assert!(accept.validate().is_ok());
        accept.extensions.value.auto_repay = Some(3);
        assert!(accept.validate().is_err());
        accept.extensions.value.auto_repay = Some(2);
        assert!(accept.validate().is_ok());
        assert_eq!(accept.fee_payer(), AccountId::default());
        accept.fee = asset(-1, 0);
        assert!(accept.validate().is_err());

        let mut repay = CreditDealRepayOperation {
            repay_amount: asset(1, 1),
            credit_fee: asset(1, 1),
            ..CreditDealRepayOperation::default()
        };
        assert!(repay.validate().is_ok());
        repay.credit_fee = asset(1, 2);
        assert!(repay.validate().is_err());
        repay.credit_fee = asset(-1, 1);
        assert!(repay.validate().is_err());
        repay.credit_fee = asset(1, 1);
        repay.repay_amount = asset(0, 1);
        assert!(repay.validate().is_err());
        assert_eq!(repay.fee_payer(), AccountId::default());

        let mut update = CreditDealUpdateOperation::default();
        assert!(update.validate().is_ok());
        update.auto_repay = 3;
        assert!(update.validate().is_err());
        update.auto_repay = 2;
        update.fee = asset(-1, 0);
        assert!(update.validate().is_err());
    }

    #[test]
    fn expired_is_virtual() {
        let op = CreditDealExpiredOperation::default();
        assert_eq!(op.fee_payer(), AccountId::default());
        assert!(op.validate().is_err());
        assert_eq!(op.calculate_fee(&CreditDealExpiredFeeParams {}).unwrap().get(), 0);
    }

    #[test]
    fn wire_and_variant_round_trips() {
        let op = valid_create();
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<CreditOfferCreateOperation>(&bytes).unwrap(), op);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = op.to_variant(30).unwrap();
        assert_eq!(
            CreditOfferCreateOperation::from_variant(&variant, 30).unwrap(),
            op
        );

        let mut accept = CreditOfferAcceptOperation {
            borrow_amount: asset(1, 1),
            collateral: asset(1, 2),
            ..CreditOfferAcceptOperation::default()
        };
        accept.extensions.value.auto_repay = Some(1);
        let bytes = pack(&accept).unwrap();
        assert_eq!(unpack::<CreditOfferAcceptOperation>(&bytes).unwrap(), accept);
    }

    #[test]
    fn maps_keep_the_cpp_sorting_and_duplicates() {
        let mut collateral = CollateralMap::new();
        collateral.insert(AssetId::new(5).unwrap(), price(1, 1, 1, 5));
        collateral.insert(AssetId::new(2).unwrap(), price(1, 1, 1, 2));
        collateral.insert(AssetId::new(5).unwrap(), price(9, 9, 9, 9));
        let keys: Vec<u64> = collateral.iter().map(|(key, _)| key.instance).collect();
        assert_eq!(keys, vec![2, 5]);
        assert_eq!(collateral.get(&AssetId::new(5).unwrap()).unwrap().base.amount.get(), 1);

        let bytes = pack(&collateral).unwrap();
        assert_eq!(unpack::<CollateralMap>(&bytes).unwrap(), collateral);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = collateral.to_variant(30).unwrap();
        assert_eq!(CollateralMap::from_variant(&variant, 30).unwrap(), collateral);

        let mut borrowers = BorrowersMap::new();
        borrowers.insert(account(3), Safe::new(7));
        borrowers.insert(account(1), Safe::new(8));
        let keys: Vec<u64> = borrowers.iter().map(|(key, _)| key.instance).collect();
        assert_eq!(keys, vec![1, 3]);
    }

    #[test]
    fn fees_match_the_cpp_formulas() {
        let op = valid_create();
        let params = CreditOfferCreateFeeParams::default();
        let size = fc_io::raw::pack_size(&op).unwrap() as u64;
        assert_eq!(
            op.calculate_fee(&params).unwrap().get(),
            (100_000 + size * 100_000 / 1024) as i64
        );

        let update = CreditOfferUpdateOperation {
            fee_rate: Some(1),
            ..CreditOfferUpdateOperation::default()
        };
        let params = CreditOfferUpdateFeeParams::default();
        let size = fc_io::raw::pack_size(&update).unwrap() as u64;
        assert_eq!(
            update.calculate_fee(&params).unwrap().get(),
            (100_000 + size * 100_000 / 1024) as i64
        );
    }

    #[test]
    fn remaining_operations_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};

        fn check<T>(op: &T)
        where
            T: fc_io::raw_fwd::Pack
                + fc_io::raw_fwd::Unpack
                + ToVariant
                + FromVariant
                + PartialEq
                + std::fmt::Debug,
        {
            let bytes = pack(op).unwrap();
            assert_eq!(&unpack::<T>(&bytes).unwrap(), op);
            let variant = op.to_variant(30).unwrap();
            assert_eq!(&T::from_variant(&variant, 30).unwrap(), op);
        }

        check(&CreditOfferDeleteOperation {
            fee: asset(1, 0),
            owner_account: account(2),
            offer_id: CreditOfferId::new(3).unwrap(),
            extensions: Extensions::new(),
        });
        check(&CreditOfferUpdateOperation {
            fee: asset(1, 0),
            owner_account: account(2),
            offer_id: CreditOfferId::new(3).unwrap(),
            delta_amount: Some(asset(4, 5)),
            fee_rate: Some(6),
            max_duration_seconds: Some(7),
            min_deal_amount: Some(Safe::new(8)),
            enabled: Some(true),
            auto_disable_time: Some(TimePointSec::new(9)),
            acceptable_collateral: None,
            acceptable_borrowers: None,
            extensions: Extensions::new(),
        });
        check(&CreditOfferAcceptOperation {
            fee: asset(1, 0),
            borrower: account(2),
            offer_id: CreditOfferId::new(3).unwrap(),
            borrow_amount: asset(4, 5),
            collateral: asset(6, 7),
            max_fee_rate: 8,
            min_duration_seconds: 9,
            extensions: Extension::new(),
        });
        check(&CreditDealRepayOperation {
            fee: asset(1, 0),
            account: account(2),
            deal_id: CreditDealId::new(3).unwrap(),
            repay_amount: asset(4, 5),
            credit_fee: asset(6, 5),
            extensions: Extensions::new(),
        });
        check(&CreditDealExpiredOperation {
            fee: asset(1, 0),
            deal_id: CreditDealId::new(2).unwrap(),
            offer_id: CreditOfferId::new(3).unwrap(),
            offer_owner: account(4),
            borrower: account(5),
            unpaid_amount: asset(6, 7),
            collateral: asset(8, 9),
            fee_rate: 10,
        });
        check(&CreditDealUpdateOperation {
            fee: asset(1, 0),
            account: account(2),
            deal_id: CreditDealId::new(3).unwrap(),
            auto_repay: 1,
            extensions: Extensions::new(),
        });

        assert_eq!(CreditOfferDeleteFeeParams::default().fee, 0);
        assert_eq!(CreditOfferAcceptFeeParams::default().fee, 100_000);
        assert_eq!(CreditDealRepayFeeParams::default().fee, 100_000);
        assert_eq!(CreditDealUpdateFeeParams::default().fee, 100_000);
        assert_eq!(CREDIT_FEE_RATE_DENOM, 1_000_000);
        assert_eq!(CreditDealAutoRepaymentType::COUNT, 3);
        assert_eq!(CreditDealAutoRepaymentType::default().value(), 0);
        assert_eq!(CreditDealAutoRepaymentType::AllowPartialRepayment.value(), 2);
    }
}
