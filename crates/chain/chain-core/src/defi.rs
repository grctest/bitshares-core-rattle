//! DeFi objects: liquidity pools, same-transaction funds and credit
//! offers/deals.
//!
//! Ported from `liquidity_pool_object.hpp`, `samet_fund_object.hpp` and
//! `credit_offer_object.hpp` with their reflection in `small_objects.cpp`.

use std::cmp::Reverse;

use chain_types::impl_ids::CreditDealSummaryKind;
use protocol::types::ids::{
    AccountId, AssetId, CreditDealKind, CreditOfferId, CreditOfferKind, LiquidityPoolKind,
    SametFundKind,
};
use protocol::types::object_id::ObjectIdType;
use protocol::asset::asset::Price;

use crate::helpers::{ShareType, TimePointSec, Uint128};
use crate::prelude::*;

crate::chain_object! {
    /// `liquidity_pool_object`.
    pub struct LiquidityPoolObject: LiquidityPoolKind {
        asset_a: AssetId,
        asset_b: AssetId,
        balance_a: ShareType,
        balance_b: ShareType,
        share_asset: AssetId,
        taker_fee_percent: u16 = 0,
        withdrawal_fee_percent: u16 = 0,
        virtual_value: Uint128,
    }
}

impl LiquidityPoolObject {
    /// `update_virtual_value()`: `balance_a * balance_b` as a 128-bit value.
    pub fn update_virtual_value(&mut self) {
        self.virtual_value =
            Uint128::new((self.balance_a as u128).wrapping_mul(self.balance_b as u128));
    }
}

crate::index_spec!(ByPoolShareAsset for LiquidityPoolObject: AssetId, OrderedUnique, "by_share_asset", |o| o.share_asset);
crate::index_spec!(ByPoolAssetA for LiquidityPoolObject: (AssetId, ObjectIdType), OrderedUnique, "by_asset_a", |o| (o.asset_a, o.base.id));
crate::index_spec!(ByPoolAssetB for LiquidityPoolObject: (AssetId, ObjectIdType), OrderedUnique, "by_asset_b", |o| (o.asset_b, o.base.id));
crate::index_spec!(ByPoolAssets for LiquidityPoolObject: (AssetId, AssetId, ObjectIdType), OrderedUnique, "by_asset_ab", |o| (o.asset_a, o.asset_b, o.base.id));

crate::prelude::multi_index! {
    /// `liquidity_pool_multi_index_type`.
    pub struct LiquidityPoolIndices for LiquidityPoolObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_share_asset: ordered_unique<AssetId> = ByPoolShareAsset,
        by_asset_a: ordered_unique<(AssetId, ObjectIdType)> = ByPoolAssetA,
        by_asset_b: ordered_unique<(AssetId, ObjectIdType)> = ByPoolAssetB,
        by_asset_ab: ordered_unique<(AssetId, AssetId, ObjectIdType)> = ByPoolAssets,
    }
}

/// `liquidity_pool_index`.
db_core::concrete_generic_index!(LiquidityPoolIndex, LiquidityPoolObject, LiquidityPoolIndices);

crate::chain_object! {
    /// `samet_fund_object`.
    pub struct SametFundObject: SametFundKind {
        owner_account: AccountId,
        asset_type: AssetId,
        balance: ShareType,
        fee_rate: u32 = 0,
        unpaid_amount: ShareType,
    }
}

/// The key of `by_unpaid`: unpaid amount descending, then id.
pub type SametFundUnpaidKey = (Reverse<ShareType>, ObjectIdType);

crate::index_spec!(BySametFundUnpaid for SametFundObject: SametFundUnpaidKey, OrderedUnique, "by_unpaid", |o| (Reverse(o.unpaid_amount), o.base.id));
crate::index_spec!(BySametFundOwner for SametFundObject: (AccountId, ObjectIdType), OrderedUnique, "by_owner", |o| (o.owner_account, o.base.id));
crate::index_spec!(BySametFundAsset for SametFundObject: (AssetId, ObjectIdType), OrderedUnique, "by_asset_type", |o| (o.asset_type, o.base.id));

crate::prelude::multi_index! {
    /// `samet_fund_multi_index_type`.
    pub struct SametFundIndices for SametFundObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_unpaid: ordered_unique<SametFundUnpaidKey> = BySametFundUnpaid,
        by_owner: ordered_unique<(AccountId, ObjectIdType)> = BySametFundOwner,
        by_asset_type: ordered_unique<(AssetId, ObjectIdType)> = BySametFundAsset,
    }
}

/// `samet_fund_index`.
db_core::concrete_generic_index!(SametFundIndex, SametFundObject, SametFundIndices);

crate::chain_object! {
    /// `credit_offer_object`.
    pub struct CreditOfferObject: CreditOfferKind {
        owner_account: AccountId,
        asset_type: AssetId,
        total_balance: ShareType,
        current_balance: ShareType,
        fee_rate: u32 = 0,
        max_duration_seconds: u32 = 0,
        min_deal_amount: ShareType,
        enabled: bool = false,
        auto_disable_time: TimePointSec,
        acceptable_collateral: FlatMap<AssetId, Price>,
        acceptable_borrowers: FlatMap<AccountId, ShareType>,
    }
}

crate::index_spec!(ByCreditOfferAutoDisable for CreditOfferObject: (bool, TimePointSec, ObjectIdType), OrderedUnique, "by_auto_disable_time", |o| (o.enabled, o.auto_disable_time, o.base.id));
crate::index_spec!(ByCreditOfferOwner for CreditOfferObject: (AccountId, ObjectIdType), OrderedUnique, "by_owner", |o| (o.owner_account, o.base.id));
crate::index_spec!(ByCreditOfferAsset for CreditOfferObject: (AssetId, ObjectIdType), OrderedUnique, "by_asset_type", |o| (o.asset_type, o.base.id));

crate::prelude::multi_index! {
    /// `credit_offer_multi_index_type`.
    pub struct CreditOfferIndices for CreditOfferObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_auto_disable_time: ordered_unique<(bool, TimePointSec, ObjectIdType)> = ByCreditOfferAutoDisable,
        by_owner: ordered_unique<(AccountId, ObjectIdType)> = ByCreditOfferOwner,
        by_asset_type: ordered_unique<(AssetId, ObjectIdType)> = ByCreditOfferAsset,
    }
}

/// `credit_offer_index`.
db_core::concrete_generic_index!(CreditOfferIndex, CreditOfferObject, CreditOfferIndices);

crate::chain_object! {
    /// `credit_deal_object`.
    pub struct CreditDealObject: CreditDealKind {
        borrower: AccountId,
        offer_id: CreditOfferId,
        offer_owner: AccountId,
        debt_asset: AssetId,
        debt_amount: ShareType,
        collateral_asset: AssetId,
        collateral_amount: ShareType,
        fee_rate: u32 = 0,
        latest_repay_time: TimePointSec,
        auto_repay: u8,
    }
}

crate::index_spec!(ByCreditDealRepayTime for CreditDealObject: (TimePointSec, ObjectIdType), OrderedUnique, "by_latest_repay_time", |o| (o.latest_repay_time, o.base.id));
crate::index_spec!(ByCreditDealOffer for CreditDealObject: (CreditOfferId, ObjectIdType), OrderedUnique, "by_offer_id", |o| (o.offer_id, o.base.id));
crate::index_spec!(ByCreditDealOfferOwner for CreditDealObject: (AccountId, ObjectIdType), OrderedUnique, "by_offer_owner", |o| (o.offer_owner, o.base.id));
crate::index_spec!(ByCreditDealBorrower for CreditDealObject: (AccountId, ObjectIdType), OrderedUnique, "by_borrower", |o| (o.borrower, o.base.id));
crate::index_spec!(ByCreditDealDebtAsset for CreditDealObject: (AssetId, ObjectIdType), OrderedUnique, "by_debt_asset", |o| (o.debt_asset, o.base.id));
crate::index_spec!(ByCreditDealCollateralAsset for CreditDealObject: (AssetId, ObjectIdType), OrderedUnique, "by_collateral_asset", |o| (o.collateral_asset, o.base.id));

crate::prelude::multi_index! {
    /// `credit_deal_multi_index_type`.
    pub struct CreditDealIndices for CreditDealObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_latest_repay_time: ordered_unique<(TimePointSec, ObjectIdType)> = ByCreditDealRepayTime,
        by_offer_id: ordered_unique<(CreditOfferId, ObjectIdType)> = ByCreditDealOffer,
        by_offer_owner: ordered_unique<(AccountId, ObjectIdType)> = ByCreditDealOfferOwner,
        by_borrower: ordered_unique<(AccountId, ObjectIdType)> = ByCreditDealBorrower,
        by_debt_asset: ordered_unique<(AssetId, ObjectIdType)> = ByCreditDealDebtAsset,
        by_collateral_asset: ordered_unique<(AssetId, ObjectIdType)> = ByCreditDealCollateralAsset,
    }
}

/// `credit_deal_index`.
db_core::concrete_generic_index!(CreditDealIndex, CreditDealObject, CreditDealIndices);

crate::chain_object! {
    /// `credit_deal_summary_object`.
    pub struct CreditDealSummaryObject: CreditDealSummaryKind {
        borrower: AccountId,
        offer_id: CreditOfferId,
        offer_owner: AccountId,
        debt_asset: AssetId,
        total_debt_amount: ShareType,
    }
}

crate::index_spec!(ByDealSummaryOfferBorrower for CreditDealSummaryObject: (CreditOfferId, AccountId), OrderedUnique, "by_offer_borrower", |o| (o.offer_id, o.borrower));

crate::prelude::multi_index! {
    /// `credit_deal_summary_index_type`.
    pub struct CreditDealSummaryIndices for CreditDealSummaryObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_offer_borrower: ordered_unique<(CreditOfferId, AccountId)> = ByDealSummaryOfferBorrower,
    }
}

/// `credit_deal_summary_index`.
db_core::concrete_generic_index!(CreditDealSummaryIndex, CreditDealSummaryObject, CreditDealSummaryIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn default_ids() {
        assert_eq!(LiquidityPoolObject::default().base.id.to_string(), "1.19.0");
        assert_eq!(SametFundObject::default().base.id.to_string(), "1.20.0");
        assert_eq!(CreditOfferObject::default().base.id.to_string(), "1.21.0");
        assert_eq!(CreditDealObject::default().base.id.to_string(), "1.22.0");
        assert_eq!(
            CreditDealSummaryObject::default().base.id.to_string(),
            "2.18.0"
        );
    }

    #[test]
    fn liquidity_pool_indices_and_virtual_value() {
        let mut pool = LiquidityPoolObject::default();
        pool.asset_a = AssetId::new(1).unwrap();
        pool.asset_b = AssetId::new(2).unwrap();
        pool.balance_a = 3;
        pool.balance_b = 4;
        pool.share_asset = AssetId::new(3).unwrap();
        pool.update_virtual_value();
        assert_eq!(pool.virtual_value, Uint128::new(12));

        let mut indices = LiquidityPoolIndices::new();
        let id = indices.insert_object(pool.clone()).unwrap();
        assert_eq!(indices.by_share_asset.find(&AssetId::new(3).unwrap()), Some(&id));
        assert_eq!(
            indices.by_asset_ab.find(&(AssetId::new(1).unwrap(), AssetId::new(2).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_asset_a.find(&(AssetId::new(1).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_asset_b.find(&(AssetId::new(2).unwrap(), id)),
            Some(&id)
        );

        let bytes = pack(&pool).unwrap();
        assert_eq!(unpack::<LiquidityPoolObject>(&bytes).unwrap(), pool);
        let variant = pool.to_variant(5).unwrap();
        assert_eq!(
            <LiquidityPoolObject as FromVariant>::from_variant(&variant, 5).unwrap(),
            pool
        );
    }

    #[test]
    fn samet_fund_unpaid_descends() {
        let mut indices = SametFundIndices::new();
        let mut small = SametFundObject::default();
        small.unpaid_amount = 5;
        let small_id = indices.insert_object(small).unwrap();
        let mut large = SametFundObject::default();
        large.base.id = ObjectIdType::new(1, 20, 1).unwrap();
        large.unpaid_amount = 9;
        let large_id = indices.insert_object(large).unwrap();
        let ids: Vec<_> = indices.by_unpaid.keys().map(|(_, id)| *id).collect();
        assert_eq!(ids, vec![large_id, small_id]);

        // by_owner and by_asset_type include the object id.
        assert_eq!(
            indices.by_owner.find(&(AccountId::default(), small_id)),
            Some(&small_id)
        );
        assert_eq!(
            indices.by_asset_type.find(&(AssetId::default(), small_id)),
            Some(&small_id)
        );
    }

    #[test]
    fn credit_offer_indices() {
        let mut offer = CreditOfferObject::default();
        offer.owner_account = AccountId::new(1).unwrap();
        offer.asset_type = AssetId::new(2).unwrap();
        offer.auto_disable_time = TimePointSec::new(10);
        offer
            .acceptable_collateral
            .insert(AssetId::new(3).unwrap(), Price::default());
        offer
            .acceptable_borrowers
            .insert(AccountId::new(4).unwrap(), 100);

        let mut indices = CreditOfferIndices::new();
        let id = indices.insert_object(offer.clone()).unwrap();
        assert_eq!(
            indices.by_auto_disable_time.find(&(false, TimePointSec::new(10), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_owner.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_asset_type.find(&(AssetId::new(2).unwrap(), id)),
            Some(&id)
        );

        let bytes = pack(&offer).unwrap();
        assert_eq!(unpack::<CreditOfferObject>(&bytes).unwrap(), offer);
        let variant = offer.to_variant(10).unwrap();
        assert_eq!(
            <CreditOfferObject as FromVariant>::from_variant(&variant, 10).unwrap(),
            offer
        );
    }

    #[test]
    fn credit_deal_and_summary_indices() {
        let mut deal = CreditDealObject::default();
        deal.borrower = AccountId::new(1).unwrap();
        deal.offer_id = CreditOfferId::new(2).unwrap();
        deal.offer_owner = AccountId::new(3).unwrap();
        deal.debt_asset = AssetId::new(4).unwrap();
        deal.collateral_asset = AssetId::new(5).unwrap();
        deal.latest_repay_time = TimePointSec::new(6);

        let mut indices = CreditDealIndices::new();
        let id = indices.insert_object(deal.clone()).unwrap();
        assert_eq!(
            indices.by_borrower.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_offer_id.find(&(CreditOfferId::new(2).unwrap(), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_latest_repay_time.find(&(TimePointSec::new(6), id)),
            Some(&id)
        );

        let mut summary = CreditDealSummaryObject::default();
        summary.borrower = AccountId::new(1).unwrap();
        summary.offer_id = CreditOfferId::new(2).unwrap();
        let mut summary_indices = CreditDealSummaryIndices::new();
        let summary_id = summary_indices.insert_object(summary).unwrap();
        assert_eq!(
            summary_indices
                .by_offer_borrower
                .find(&(CreditOfferId::new(2).unwrap(), AccountId::new(1).unwrap())),
            Some(&summary_id)
        );
    }
}
