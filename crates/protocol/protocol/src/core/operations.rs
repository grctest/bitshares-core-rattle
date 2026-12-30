//! The operation union, ported from
//! `libraries/protocol/include/graphene/protocol/operations.hpp` and
//! `libraries/protocol/operations.cpp`.
//!
//! `graphene::protocol::operation` is an `fc::static_variant` with 78
//! alternatives, in a fixed consensus order (`transfer` is 0 and
//! `limit_order_update` is 77). `fc_base::static_variant` is not used here:
//! its tuple implementations are bounded by arity, and the C++ tag numbers
//! must not shift, so [`Operation`] is a hand-written enum with the same tag
//! order, the same wire format (an `unsigned_int` tag then the payload) and
//! the same JSON form (`[which, value]`).
//!
//! [`OpWrapper`] is the `op_wrapper` that proposals use to nest operations.
//!
//! Two alternatives have no home in the imported crates yet and are ported
//! here, next to the union that needs them:
//!
//! - [`AssetIssueOperation`]: `protocol-asset` cannot hold it because it needs
//!   `memo_data`, which lives in `protocol-ops`, and `protocol-asset` may not
//!   depend on that crate.
//! - [`FbaDistributeOperation`]: from `fba.hpp`, a virtual operation.

use std::io::{Read, Write};

use fc_base::exception::Exception;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_io::raw::{StaticVariant, pack_static_variant, unpack_static_variant};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
use crate::types::config::{BLOCKCHAIN_PRECISION, MAX_SHARE_SUPPLY};
use crate::types::ids::AccountId;
use crate::types::object_id::ObjectIdType;

use crate::asset::asset_ops::{
    AssetClaimFeesOperation, AssetClaimPoolOperation, AssetCreateOperation,
    AssetFundFeePoolOperation, AssetGlobalSettleOperation, AssetPublishFeedOperation,
    AssetReserveOperation, AssetSettleCancelOperation, AssetSettleOperation,
    AssetUpdateBitassetOperation, AssetUpdateFeedProducersOperation, AssetUpdateIssuerOperation,
    AssetUpdateOperation,
};
use crate::asset::market::{
    BidCollateralOperation, CallOrderUpdateOperation, ExecuteBidOperation, FillOrderOperation,
    LimitOrderCancelOperation, LimitOrderCreateOperation, LimitOrderUpdateOperation,
};
use crate::auth::account::{
    AccountCreateOperation, AccountTransferOperation, AccountUpdateOperation,
    AccountUpgradeOperation, AccountWhitelistOperation,
};
use crate::auth::confidential::{
    BlindTransferOperation, TransferFromBlindOperation, TransferToBlindOperation,
};
use crate::auth::custom_authority::{
    CustomAuthorityCreateOperation, CustomAuthorityDeleteOperation, CustomAuthorityUpdateOperation,
};
use crate::ops::common::{OperationAuth, PublicKey};
use crate::ops::credit::{
    CreditDealExpiredOperation, CreditDealRepayOperation, CreditDealUpdateOperation,
    CreditOfferAcceptOperation, CreditOfferCreateOperation, CreditOfferDeleteOperation,
    CreditOfferUpdateOperation,
};
use crate::ops::governance::{
    CommitteeMemberCreateOperation, CommitteeMemberUpdateGlobalParametersOperation,
    CommitteeMemberUpdateOperation, WitnessCreateOperation, WitnessUpdateOperation,
    WorkerCreateOperation,
};
use crate::ops::htlc::{
    HtlcCreateOperation, HtlcExtendOperation, HtlcRedeemOperation, HtlcRedeemedOperation,
    HtlcRefundOperation,
};
use crate::ops::liquidity_pool::{
    LiquidityPoolCreateOperation, LiquidityPoolDeleteOperation, LiquidityPoolDepositOperation,
    LiquidityPoolExchangeOperation, LiquidityPoolUpdateOperation, LiquidityPoolWithdrawOperation,
};
use crate::ops::memo::MemoData;
use crate::ops::misc::{
    AssertOperation, BalanceClaimOperation, TicketCreateOperation, TicketUpdateOperation,
};
use crate::ops::samet_fund::{
    SametFundBorrowOperation, SametFundCreateOperation, SametFundDeleteOperation,
    SametFundRepayOperation, SametFundUpdateOperation,
};
use crate::ops::transfer::{CustomOperation, OverrideTransferOperation, TransferOperation};
use crate::ops::vesting::{VestingBalanceCreateOperation, VestingBalanceWithdrawOperation};
use crate::ops::withdraw_permission::{
    WithdrawPermissionClaimOperation, WithdrawPermissionCreateOperation,
    WithdrawPermissionDeleteOperation, WithdrawPermissionUpdateOperation,
};

use crate::core::base::{
    Asset, Authority, BaseOperation, Extensions, FlatSet, ShareType, assert_with,
    calculate_data_fee, pack_size_of,
};
use crate::core::proposal::{ProposalCreateOperation, ProposalDeleteOperation, ProposalUpdateOperation};

/// `asset_issue_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetIssueFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for AssetIssueFeeParams {
    fn default() -> Self {
        AssetIssueFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: BLOCKCHAIN_PRECISION as u32,
        }
    }
}

impl crate::core::base::FeeParameters for AssetIssueFeeParams {
    fn fee(&self) -> u64 {
        self.fee
    }
}

/// `asset_issue_operation`: issue an asset to an account.
///
/// This lives here rather than in `protocol-asset` because it holds a
/// `memo_data`, which is `protocol-ops`'; see the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetIssueOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    pub asset_to_issue: Asset,
    pub issue_to_account: AccountId,
    pub memo: Option<MemoData>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(AssetIssueOperation {
    fee,
    issuer,
    asset_to_issue,
    issue_to_account,
    memo,
    extensions,
});

impl AssetIssueOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            self.asset_to_issue.amount.value() <= MAX_SHARE_SUPPLY,
            "asset amount exceeds the maximum share supply",
        )?;
        assert_with(
            self.asset_to_issue.amount > 0,
            "asset amount must be positive",
        )?;
        assert_with(
            self.asset_to_issue.asset_id != crate::types::ids::AssetId::default(),
            "asset id must not be zero",
        )?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`: the base fee plus the memo's data fee.
    pub fn calculate_fee(&self, params: &AssetIssueFeeParams) -> Result<ShareType, Exception> {
        let data_fee =
            calculate_data_fee(pack_size_of(&self.memo)?, params.price_per_kbyte as u64)?;
        let total = params
            .fee
            .checked_add(data_fee)
            .ok_or_else(|| Exception::from_kind(fc_base::exception::ExceptionKind::Overflow))?;
        Ok(fc_base::safe::Safe::new(total as i64))
    }
}

/// `fba_distribute_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbaDistributeFeeParams {}

/// `fba_distribute_operation`, a virtual operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FbaDistributeOperation {
    pub fee: Asset,
    pub account_id: AccountId,
    /// An implementation-space object id, so it is untyped here.
    pub fba_id: ObjectIdType,
    pub amount: ShareType,
}

crate::impl_op_codec!(FbaDistributeOperation {
    fee,
    account_id,
    fba_id,
    amount: share,
});

impl FbaDistributeOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account_id
    }

    /// `validate()`: the C++ asserts false; a virtual operation is never
    /// validated as a user operation.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(fc_base::exception::Exception::with_message(
            fc_base::exception::ExceptionKind::Assert,
            "fba_distribute_operation can not be validated",
        ))
    }

    /// `calculate_fee(fee_params_t)`: always zero.
    pub fn calculate_fee(&self, _params: &FbaDistributeFeeParams) -> Result<ShareType, Exception> {
        Ok(fc_base::safe::Safe::new(0))
    }
}

/// `op_wrapper`: an operation nested inside a proposal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpWrapper {
    pub op: Operation,
}

impl Pack for OpWrapper {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.op.pack(stream, depth)
    }
}

impl Unpack for OpWrapper {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(OpWrapper {
            op: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for OpWrapper {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("op", self.op.to_variant(max_depth - 1)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for OpWrapper {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let op = match object.get("op") {
            Some(item) => Operation::from_variant(item, max_depth - 1)?,
            None => Operation::default(),
        };
        Ok(OpWrapper { op })
    }
}

/// The C++ alternative list: variant name, tag, payload type.
///
/// Every macro below expands this same list so that the tag order can only be
/// written once.
macro_rules! with_operation_variants {
    ($callback:ident) => {
        $callback! {
            (Transfer, 0, TransferOperation),
            (LimitOrderCreate, 1, LimitOrderCreateOperation),
            (LimitOrderCancel, 2, LimitOrderCancelOperation),
            (CallOrderUpdate, 3, CallOrderUpdateOperation),
            (FillOrder, 4, FillOrderOperation),
            (AccountCreate, 5, AccountCreateOperation),
            (AccountUpdate, 6, AccountUpdateOperation),
            (AccountWhitelist, 7, AccountWhitelistOperation),
            (AccountUpgrade, 8, AccountUpgradeOperation),
            (AccountTransfer, 9, AccountTransferOperation),
            (AssetCreate, 10, AssetCreateOperation),
            (AssetUpdate, 11, AssetUpdateOperation),
            (AssetUpdateBitasset, 12, AssetUpdateBitassetOperation),
            (AssetUpdateFeedProducers, 13, AssetUpdateFeedProducersOperation),
            (AssetIssue, 14, AssetIssueOperation),
            (AssetReserve, 15, AssetReserveOperation),
            (AssetFundFeePool, 16, AssetFundFeePoolOperation),
            (AssetSettle, 17, AssetSettleOperation),
            (AssetGlobalSettle, 18, AssetGlobalSettleOperation),
            (AssetPublishFeed, 19, AssetPublishFeedOperation),
            (WitnessCreate, 20, WitnessCreateOperation),
            (WitnessUpdate, 21, WitnessUpdateOperation),
            (ProposalCreate, 22, ProposalCreateOperation),
            (ProposalUpdate, 23, ProposalUpdateOperation),
            (ProposalDelete, 24, ProposalDeleteOperation),
            (WithdrawPermissionCreate, 25, WithdrawPermissionCreateOperation),
            (WithdrawPermissionUpdate, 26, WithdrawPermissionUpdateOperation),
            (WithdrawPermissionClaim, 27, WithdrawPermissionClaimOperation),
            (WithdrawPermissionDelete, 28, WithdrawPermissionDeleteOperation),
            (CommitteeMemberCreate, 29, CommitteeMemberCreateOperation),
            (CommitteeMemberUpdate, 30, CommitteeMemberUpdateOperation),
            (CommitteeMemberUpdateGlobalParameters, 31, CommitteeMemberUpdateGlobalParametersOperation),
            (VestingBalanceCreate, 32, VestingBalanceCreateOperation),
            (VestingBalanceWithdraw, 33, VestingBalanceWithdrawOperation),
            (WorkerCreate, 34, WorkerCreateOperation),
            (Custom, 35, CustomOperation),
            (Assert, 36, AssertOperation),
            (BalanceClaim, 37, BalanceClaimOperation),
            (OverrideTransfer, 38, OverrideTransferOperation),
            (TransferToBlind, 39, TransferToBlindOperation),
            (BlindTransfer, 40, BlindTransferOperation),
            (TransferFromBlind, 41, TransferFromBlindOperation),
            (AssetSettleCancel, 42, AssetSettleCancelOperation),
            (AssetClaimFees, 43, AssetClaimFeesOperation),
            (FbaDistribute, 44, FbaDistributeOperation),
            (BidCollateral, 45, BidCollateralOperation),
            (ExecuteBid, 46, ExecuteBidOperation),
            (AssetClaimPool, 47, AssetClaimPoolOperation),
            (AssetUpdateIssuer, 48, AssetUpdateIssuerOperation),
            (HtlcCreate, 49, HtlcCreateOperation),
            (HtlcRedeem, 50, HtlcRedeemOperation),
            (HtlcRedeemed, 51, HtlcRedeemedOperation),
            (HtlcExtend, 52, HtlcExtendOperation),
            (HtlcRefund, 53, HtlcRefundOperation),
            (CustomAuthorityCreate, 54, CustomAuthorityCreateOperation),
            (CustomAuthorityUpdate, 55, CustomAuthorityUpdateOperation),
            (CustomAuthorityDelete, 56, CustomAuthorityDeleteOperation),
            (TicketCreate, 57, TicketCreateOperation),
            (TicketUpdate, 58, TicketUpdateOperation),
            (LiquidityPoolCreate, 59, LiquidityPoolCreateOperation),
            (LiquidityPoolDelete, 60, LiquidityPoolDeleteOperation),
            (LiquidityPoolDeposit, 61, LiquidityPoolDepositOperation),
            (LiquidityPoolWithdraw, 62, LiquidityPoolWithdrawOperation),
            (LiquidityPoolExchange, 63, LiquidityPoolExchangeOperation),
            (SametFundCreate, 64, SametFundCreateOperation),
            (SametFundDelete, 65, SametFundDeleteOperation),
            (SametFundUpdate, 66, SametFundUpdateOperation),
            (SametFundBorrow, 67, SametFundBorrowOperation),
            (SametFundRepay, 68, SametFundRepayOperation),
            (CreditOfferCreate, 69, CreditOfferCreateOperation),
            (CreditOfferDelete, 70, CreditOfferDeleteOperation),
            (CreditOfferUpdate, 71, CreditOfferUpdateOperation),
            (CreditOfferAccept, 72, CreditOfferAcceptOperation),
            (CreditDealRepay, 73, CreditDealRepayOperation),
            (CreditDealExpired, 74, CreditDealExpiredOperation),
            (LiquidityPoolUpdate, 75, LiquidityPoolUpdateOperation),
            (CreditDealUpdate, 76, CreditDealUpdateOperation),
            (LimitOrderUpdate, 77, LimitOrderUpdateOperation),
        }
    };
}

/// Define the union and the traits that only depend on the variant list.
macro_rules! define_operation {
    ($(($variant:ident, $tag:expr, $ty:ty)),* $(,)?) => {
        /// `graphene::protocol::operation`: the 78-alternative union.
        #[derive(Clone, Debug, PartialEq)]
        pub enum Operation {
            $(
                #[doc = concat!("Tag ", stringify!($tag), ": `", stringify!($ty), "`.")]
                $variant($ty),
            )*
        }

        impl Default for Operation {
            /// `fc::static_variant`'s default: the first alternative.
            fn default() -> Self {
                Operation::Transfer(Default::default())
            }
        }

        impl Operation {
            /// `which()`: the C++ alternative index.
            pub fn which(&self) -> u64 {
                match self {
                    $(Operation::$variant(_) => $tag,)*
                }
            }

            /// `static_variant::count()`.
            pub fn count() -> usize {
                [$(stringify!($variant)),*].len()
            }

            /// The Rust variant name, for diagnostics.
            pub fn variant_name(&self) -> &'static str {
                match self {
                    $(Operation::$variant(_) => stringify!($variant),)*
                }
            }

            /// One default value of every alternative, in tag order.
            pub fn all_variants() -> Vec<Operation> {
                vec![$(Operation::$variant(Default::default())),*]
            }

            /// `fee_payer()` of the active alternative.
            pub fn fee_payer(&self) -> AccountId {
                match self {
                    $(Operation::$variant(value) => value.fee_payer(),)*
                }
            }

            /// `validate()` of the active alternative.
            pub fn validate(&self) -> Result<(), Exception> {
                match self {
                    $(Operation::$variant(value) => value.validate(),)*
                }
            }
        }

        impl StaticVariant for Operation {
            fn which(&self) -> u64 {
                Operation::which(self)
            }

            fn pack_body<W: Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                match self {
                    $(Operation::$variant(value) => Pack::pack(value, stream, depth),)*
                }
            }

            fn unpack_body<R: Read + ?Sized>(
                which: u64,
                stream: &mut R,
                depth: u32,
            ) -> Result<Self, PackError> {
                match which {
                    $($tag => Ok(Operation::$variant(Unpack::unpack(stream, depth)?)),)*
                    other => Err(PackError::UnknownWhich(other)),
                }
            }
        }

        impl Pack for Operation {
            fn pack<W: Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                pack_static_variant(stream, self, depth)
            }
        }

        impl Unpack for Operation {
            fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
                unpack_static_variant(stream, depth)
            }
        }

        impl ToVariant for Operation {
            fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                check_max_depth(max_depth)?;
                let body = match self {
                    $(Operation::$variant(value) => value.to_variant(max_depth - 1)?,)*
                };
                Ok(Variant::Array(vec![
                    Variant::Int64(self.which() as i64),
                    body,
                ]))
            }
        }

        impl FromVariant for Operation {
            fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
                check_max_depth(max_depth)?;
                let array = value.get_array()?;
                // `fc::from_variant(static_variant)`: a short array leaves the
                // default value.
                if array.len() < 2 {
                    return Ok(Operation::default());
                }
                let which = array[0].as_uint64()?;
                match which {
                    $($tag => Ok(Operation::$variant(FromVariant::from_variant(
                        &array[1],
                        max_depth - 1,
                    )?)),)*
                    other => Err(VariantError::IndexOutOfBounds {
                        index: other as usize,
                        len: Operation::count(),
                    }),
                }
            }
        }
    };
}

with_operation_variants!(define_operation);

impl BaseOperation for Operation {
    fn fee_payer(&self) -> AccountId {
        Operation::fee_payer(self)
    }

    fn validate(&self) -> Result<(), Exception> {
        Operation::validate(self)
    }

    fn get_required_active_authorities(&self, active: &mut FlatSet<AccountId>) {
        match self {
            Operation::AccountCreate(op) => op.get_required_active_authorities(active),
            Operation::AccountUpdate(op) => op.get_required_active_authorities(active),
            // `asset_update_issuer_operation` overrides this to do nothing.
            Operation::AssetUpdateIssuer(_) => {}
            Operation::Custom(op) => OperationAuth::get_required_active_authorities(op, active),
            Operation::ProposalUpdate(op) => op.get_required_active_authorities(active),
            _ => {}
        }
    }

    fn get_required_owner_authorities(&self, owner: &mut FlatSet<AccountId>) {
        match self {
            Operation::AccountUpdate(op) => op.get_required_owner_authorities(owner),
            Operation::AssetUpdateIssuer(op) => {
                for id in op.get_required_owner_authorities().iter() {
                    owner.insert(*id);
                }
            }
            Operation::ProposalUpdate(op) => op.get_required_owner_authorities(owner),
            _ => {}
        }
    }

    fn get_required_authorities(&self, other: &mut Vec<Authority>) {
        match self {
            Operation::BalanceClaim(op) => OperationAuth::get_required_authorities(op, other),
            Operation::BlindTransfer(op) => op.get_required_authorities(other),
            Operation::TransferFromBlind(op) => op.get_required_authorities(other),
            Operation::ProposalUpdate(op) => op.get_required_authorities(other),
            _ => {}
        }
    }
}

/// `operation_validate(op)`.
pub fn operation_validate(op: &Operation) -> Result<(), Exception> {
    op.validate()
}

/// `operation_get_required_authorities(...)`: append the fee payer and the
/// operation's own authorities.
///
/// The custom-operation overload skips the operation's own auths (but keeps
/// the fee payer) when `ignore_custom_operation_required_auths` is set.
pub fn operation_get_required_authorities(
    op: &Operation,
    active: &mut FlatSet<AccountId>,
    owner: &mut FlatSet<AccountId>,
    other: &mut Vec<Authority>,
    ignore_custom_operation_required_auths: bool,
) {
    active.insert(op.fee_payer());
    if ignore_custom_operation_required_auths && matches!(op, Operation::Custom(_)) {
        return;
    }
    op.get_required_active_authorities(active);
    op.get_required_owner_authorities(owner);
    op.get_required_authorities(other);
}

/// `op_wrapper`'s `public_key_type` re-export, for the proposal's key
/// approvals.
pub type KeyType = PublicKey;

/// `Extensions` of the union's payloads.
pub type OperationExtensions = Extensions;

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::{FromVariant, ToVariant};
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::{AssetId, ProposalId};

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    #[test]
    fn every_alternative_has_its_cpp_tag_and_round_trips() {
        let variants = Operation::all_variants();
        assert_eq!(variants.len(), 78);
        assert_eq!(Operation::count(), 78);
        for (tag, op) in variants.iter().enumerate() {
            assert_eq!(op.which(), tag as u64, "{}", op.variant_name());
            let bytes = pack(op).unwrap();
            // Every tag is below 128, so the unsigned_int tag is one byte and
            // precedes the payload.
            assert_eq!(bytes[0] as u64, tag as u64, "{}", op.variant_name());
            assert_eq!(&unpack::<Operation>(&bytes).unwrap(), op);

            let variant = op.to_variant(200).unwrap();
            let array = variant.get_array().unwrap();
            assert_eq!(array.len(), 2);
            assert_eq!(array[0].as_uint64().unwrap(), tag as u64);
            assert_eq!(&Operation::from_variant(&variant, 200).unwrap(), op);
        }
    }

    #[test]
    fn the_default_is_the_first_alternative() {
        assert_eq!(
            Operation::default(),
            Operation::Transfer(Default::default())
        );
        assert_eq!(Operation::default().which(), 0);
    }

    #[test]
    fn specific_tags_match_the_cpp_order() {
        // Spot checks across operations.hpp's list.
        assert_eq!(Operation::Transfer(Default::default()).which(), 0);
        assert_eq!(Operation::LimitOrderCreate(Default::default()).which(), 1);
        assert_eq!(Operation::AccountCreate(Default::default()).which(), 5);
        assert_eq!(Operation::AssetIssue(Default::default()).which(), 14);
        assert_eq!(Operation::ProposalCreate(Default::default()).which(), 22);
        assert_eq!(Operation::ProposalUpdate(Default::default()).which(), 23);
        assert_eq!(Operation::ProposalDelete(Default::default()).which(), 24);
        assert_eq!(Operation::Custom(Default::default()).which(), 35);
        assert_eq!(Operation::BlindTransfer(Default::default()).which(), 40);
        assert_eq!(Operation::FbaDistribute(Default::default()).which(), 44);
        assert_eq!(Operation::HtlcRedeemed(Default::default()).which(), 51);
        assert_eq!(
            Operation::CustomAuthorityCreate(Default::default()).which(),
            54
        );
        assert_eq!(Operation::CreditDealExpired(Default::default()).which(), 74);
        assert_eq!(Operation::CreditDealUpdate(Default::default()).which(), 76);
        assert_eq!(Operation::LimitOrderUpdate(Default::default()).which(), 77);
    }

    #[test]
    fn validate_dispatches_to_the_alternative() {
        let good = Operation::Transfer(TransferOperation {
            fee: asset(1),
            from: account(1),
            to: account(2),
            amount: asset(5),
            ..TransferOperation::default()
        });
        assert!(good.validate().is_ok());

        let bad = Operation::Transfer(TransferOperation {
            from: account(1),
            to: account(1),
            ..TransferOperation::default()
        });
        assert!(bad.validate().is_err());

        // A custom operation needs a positive fee.
        assert!(
            Operation::Custom(CustomOperation::default())
                .validate()
                .is_err()
        );
        // A virtual fba operation never validates.
        assert!(
            Operation::FbaDistribute(FbaDistributeOperation::default())
                .validate()
                .is_err()
        );
        // An empty proposal is invalid.
        assert!(
            Operation::ProposalCreate(Default::default())
                .validate()
                .is_err()
        );
    }

    #[test]
    fn asset_issue_validation_and_fee() {
        let issued = Asset::new(5, AssetId::new(1).unwrap());
        let mut op = AssetIssueOperation {
            fee: asset(1),
            issuer: account(1),
            asset_to_issue: issued,
            issue_to_account: account(2),
            ..AssetIssueOperation::default()
        };
        assert!(op.validate().is_ok());

        op.asset_to_issue = Asset::new(0, AssetId::new(1).unwrap());
        assert!(op.validate().is_err());
        op.asset_to_issue = Asset::new(5, AssetId::new(0).unwrap());
        assert!(op.validate().is_err());
        op.asset_to_issue = Asset::new(-1, AssetId::new(1).unwrap());
        assert!(op.validate().is_err());
        op.asset_to_issue = Asset::new(MAX_SHARE_SUPPLY + 1, AssetId::new(1).unwrap());
        assert!(op.validate().is_err());
        op.asset_to_issue = issued;
        op.fee = asset(-1);
        assert!(op.validate().is_err());

        op.fee = asset(1);
        let params = AssetIssueFeeParams::default();
        // The optional memo packs a presence byte even when empty.
        let memo_size = pack_size_of(&op.memo).unwrap();
        assert_eq!(
            op.calculate_fee(&params).unwrap().get(),
            (params.fee + memo_size * params.price_per_kbyte as u64 / 1024) as i64
        );
        op.memo = Some(MemoData::default());
        let memo_size = pack_size_of(&op.memo).unwrap();
        assert_eq!(
            op.calculate_fee(&params).unwrap().get(),
            (params.fee + memo_size * params.price_per_kbyte as u64 / 1024) as i64
        );
    }

    #[test]
    fn fba_distribute_fields_and_fee() {
        let op = FbaDistributeOperation {
            fee: asset(0),
            account_id: account(4),
            fba_id: ObjectIdType::new(1, 7, 9).unwrap(),
            amount: ShareType::new(11),
        };
        assert_eq!(op.fee_payer(), account(4));
        assert_eq!(
            op.calculate_fee(&FbaDistributeFeeParams {}).unwrap().get(),
            0
        );
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<FbaDistributeOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn authority_collection_inserts_the_fee_payer() {
        let op = Operation::Transfer(TransferOperation {
            from: account(3),
            ..TransferOperation::default()
        });
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(&op, &mut active, &mut owner, &mut other, false);
        assert_eq!(active.as_slice(), &[account(3)]);
        assert!(owner.is_empty());
        assert!(other.is_empty());
    }

    #[test]
    fn account_update_owner_and_active() {
        let mut op = AccountUpdateOperation {
            account: account(7),
            ..AccountUpdateOperation::default()
        };
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(
            &Operation::AccountUpdate(op.clone()),
            &mut active,
            &mut owner,
            &mut other,
            false,
        );
        // No owner update: only active.
        assert_eq!(active.as_slice(), &[account(7)]);
        assert!(owner.is_empty());

        op.owner = Some(Authority::new());
        active.clear();
        operation_get_required_authorities(
            &Operation::AccountUpdate(op),
            &mut active,
            &mut owner,
            &mut other,
            false,
        );
        // The fee payer is active, and the owner hook also adds the account.
        assert_eq!(active.as_slice(), &[account(7)]);
        assert_eq!(owner.as_slice(), &[account(7)]);
    }

    #[test]
    fn account_create_adds_the_buyback_issuer() {
        use crate::auth::account::{AccountCreateExt, BuybackAccountOptions};
        use crate::auth::compat::Extension;

        let mut ext = AccountCreateExt::default();
        ext.buyback_options = Some(BuybackAccountOptions {
            asset_to_buy: AssetId::default(),
            asset_to_buy_issuer: account(9),
            markets: FlatSet::new(),
        });
        let op = Operation::AccountCreate(AccountCreateOperation {
            registrar: account(1),
            extensions: Extension { value: ext },
            ..AccountCreateOperation::default()
        });
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(&op, &mut active, &mut owner, &mut other, false);
        assert_eq!(active.as_slice(), &[account(1), account(9)]);
    }

    #[test]
    fn custom_operation_can_ignore_its_auths() {
        let mut op = CustomOperation {
            payer: account(1),
            ..CustomOperation::default()
        };
        op.required_auths.insert(account(2));
        op.required_auths.insert(account(3));

        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(
            &Operation::Custom(op.clone()),
            &mut active,
            &mut owner,
            &mut other,
            false,
        );
        assert_eq!(active.as_slice(), &[account(1), account(2), account(3)]);

        active.clear();
        operation_get_required_authorities(
            &Operation::Custom(op),
            &mut active,
            &mut owner,
            &mut other,
            true,
        );
        assert_eq!(active.as_slice(), &[account(1)]);
    }

    #[test]
    fn balance_claim_adds_a_one_of_key_authority() {
        let op = Operation::BalanceClaim(BalanceClaimOperation {
            deposit_to_account: account(1),
            ..BalanceClaimOperation::default()
        });
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(&op, &mut active, &mut owner, &mut other, false);
        assert_eq!(active.as_slice(), &[account(1)]);
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].weight_threshold, 1);
    }

    #[test]
    fn asset_update_issuer_requires_the_owner() {
        let op = Operation::AssetUpdateIssuer(AssetUpdateIssuerOperation {
            issuer: account(5),
            ..AssetUpdateIssuerOperation::default()
        });
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(&op, &mut active, &mut owner, &mut other, false);
        assert_eq!(active.as_slice(), &[account(5)]);
        assert_eq!(owner.as_slice(), &[account(5)]);
    }

    #[test]
    fn proposal_update_collects_every_approval_kind() {
        use crate::ops::common::PublicKey;
        let mut op = ProposalUpdateOperation {
            fee_paying_account: account(1),
            proposal: ProposalId::new(2).unwrap(),
            ..ProposalUpdateOperation::default()
        };
        op.active_approvals_to_add.insert(account(2));
        op.owner_approvals_to_add.insert(account(3));
        op.key_approvals_to_add.insert(PublicKey::new([0x02; 33]));

        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(
            &Operation::ProposalUpdate(op),
            &mut active,
            &mut owner,
            &mut other,
            false,
        );
        assert_eq!(active.as_slice(), &[account(1), account(2)]);
        assert_eq!(owner.as_slice(), &[account(3)]);
        assert_eq!(other.len(), 1);
    }

    #[test]
    fn op_wrapper_wire_and_variant() {
        let wrapper = OpWrapper {
            op: Operation::Transfer(TransferOperation::default()),
        };
        let bytes = pack(&wrapper).unwrap();
        assert_eq!(bytes[0], 0); // transfer tag
        assert_eq!(unpack::<OpWrapper>(&bytes).unwrap(), wrapper);

        let variant = wrapper.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 1);
        assert_eq!(OpWrapper::from_variant(&variant, 20).unwrap(), wrapper);
        // A missing member leaves the default operation.
        let empty = Variant::Object(fc_base::variant_object::VariantObject::new());
        assert_eq!(
            OpWrapper::from_variant(&empty, 20).unwrap(),
            OpWrapper::default()
        );
    }

    #[test]
    fn malformed_input_is_rejected() {
        // Unknown tag.
        assert!(matches!(
            unpack::<Operation>(&[78]),
            Err(PackError::UnknownWhich(78))
        ));
        // Truncated payload.
        let op = Operation::Transfer(TransferOperation::default());
        let bytes = pack(&op).unwrap();
        assert!(unpack::<Operation>(&bytes[..bytes.len() - 1]).is_err());
        // Empty input.
        assert!(unpack::<Operation>(&[]).is_err());

        // Variant: unknown tag and a non-array.
        let unknown = Variant::Array(vec![Variant::Int64(78), Variant::Null]);
        assert!(matches!(
            Operation::from_variant(&unknown, 20),
            Err(VariantError::IndexOutOfBounds { index: 78, .. })
        ));
        assert!(Operation::from_variant(&Variant::Int64(1), 20).is_err());
        // A short array is the default.
        let short = Variant::Array(vec![Variant::Int64(0)]);
        assert_eq!(
            Operation::from_variant(&short, 20).unwrap(),
            Operation::default()
        );
    }
}
