//! The fee schedule, ported from
//! `libraries/protocol/include/graphene/protocol/fee_schedule.hpp` and
//! `fee_schedule.cpp`, `fee_schedule_calc.cpp`,
//! `fee_schedule_serialization_pack.cpp`,
//! `fee_schedule_serialization_variant.cpp` and `fee_schedule_set_fee.cpp`.
//!
//! ## The union
//!
//! The C++ `fee_parameters` is the `static_variant` of every operation's
//! `fee_params_t`, in `operation` tag order (78 alternatives). Here it is the
//! hand-written [`FeeParameters`] enum, because `fc_base::static_variant`'s
//! tuple implementations do not reach 78 alternatives. Every alternative
//! carries its **global operation tag** (0 is transfer, 77 is
//! limit_order_update), so the wire format, the variant form and the
//! `flat_set` ordering are the C++ ones.
//!
//! Each fee parameter type lives next to its operation, in the operation's
//! module; this file only declares the union, the per-type `FeeParam` bridge
//! and the operation wiring. The field lists below are the C++
//! `FC_REFLECT(...)` lists, which are also the wire order.
//!
//! `fee_schedule::calculate_fee(operation)` visits the operation; the Rust
//! port has `FeeSchedule::calculate_fee_operation` over the [`Operation`]
//! union, and [`FeeSchedule::calculate_fee`] for one ported operation. The
//! `fee_helper` special cases (`bid_collateral`, `asset_update_issuer`,
//! `asset_claim_pool`, `ticket_create`, `ticket_update`, and the fee-per-kb
//! input of `htlc_create`) are [`OperationFee::cget`] overrides, and the
//! `calc_fee_visitor` special cases for `asset_create` and `htlc_create` are
//! [`OperationFee::calculate_fee_with_schedule`] overrides.
//!
//! ## Serialization
//!
//! `fee_schedule` reflects `(parameters)(scale)`: the parameter set is packed
//! as a vector of `static_variant` values (an `unsigned_int` tag then the
//! parameter body), followed by `scale` as a `uint32_t`. The variant form is
//! an object with `parameters` (an array of `[tag, body]` pairs) and `scale`.

use std::collections::BTreeSet;
use std::io::{Read, Write};

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use fc_io::varint::UnsignedInt;
use crate::types::config::{HUNDRED_PERCENT, MAX_FEE_STABILIZATION_ITERATION, MAX_SHARE_SUPPLY};
use crate::types::ids::AssetId;

use crate::asset::asset::{Asset, Price, ShareType, assert_exception};
use crate::asset::asset_ops::{
    AssetClaimFeesFeeParams, AssetClaimFeesOperation, AssetClaimPoolFeeParams,
    AssetClaimPoolOperation, AssetCreateFeeParams, AssetCreateOperation,
    AssetFundFeePoolFeeParams, AssetFundFeePoolOperation, AssetGlobalSettleFeeParams,
    AssetGlobalSettleOperation, AssetPublishFeedFeeParams, AssetPublishFeedOperation,
    AssetReserveFeeParams, AssetReserveOperation, AssetSettleCancelFeeParams,
    AssetSettleCancelOperation, AssetSettleFeeParams, AssetSettleOperation,
    AssetUpdateBitassetFeeParams, AssetUpdateBitassetOperation, AssetUpdateFeeParams,
    AssetUpdateFeedProducersFeeParams, AssetUpdateFeedProducersOperation,
    AssetUpdateIssuerFeeParams, AssetUpdateIssuerOperation, AssetUpdateOperation,
    IdSet,
};
use crate::asset::ext::{Extension, ExtensionValue};
use crate::asset::market::{
    BidCollateralFeeParams, BidCollateralOperation, CallOrderUpdateFeeParams,
    CallOrderUpdateOperation, ExecuteBidFeeParams, ExecuteBidOperation, FillOrderFeeParams,
    FillOrderOperation, LimitOrderCancelFeeParams, LimitOrderCancelOperation,
    LimitOrderCreateFeeParams, LimitOrderCreateOperation, LimitOrderUpdateFeeParams,
    LimitOrderUpdateOperation,
};
use crate::auth::account::{
    AccountCreateFeeParams, AccountCreateOperation, AccountTransferFeeParams,
    AccountTransferOperation, AccountUpdateFeeParams, AccountUpdateOperation,
    AccountUpgradeFeeParams, AccountUpgradeOperation, AccountWhitelistFeeParams,
    AccountWhitelistOperation,
};
use crate::auth::confidential::{
    BlindTransferFeeParams, BlindTransferOperation, TransferFromBlindFeeParams,
    TransferFromBlindOperation, TransferToBlindFeeParams, TransferToBlindOperation,
};
use crate::auth::custom_authority::{
    CustomAuthorityCreateOperation, CustomAuthorityDeleteFeeParams,
    CustomAuthorityDeleteOperation, CustomAuthorityFeeParams, CustomAuthorityUpdateFeeParams,
    CustomAuthorityUpdateOperation,
};
use crate::core::operations::{
    AssetIssueFeeParams, AssetIssueOperation, FbaDistributeFeeParams, FbaDistributeOperation,
    Operation,
};
use crate::core::proposal::{
    ProposalCreateFeeParams, ProposalCreateOperation, ProposalDeleteFeeParams,
    ProposalDeleteOperation, ProposalUpdateFeeParams, ProposalUpdateOperation,
};
use crate::ops::credit::{
    CreditDealExpiredFeeParams, CreditDealExpiredOperation, CreditDealRepayFeeParams,
    CreditDealRepayOperation, CreditDealUpdateFeeParams, CreditDealUpdateOperation,
    CreditOfferAcceptFeeParams, CreditOfferAcceptOperation, CreditOfferCreateFeeParams,
    CreditOfferCreateOperation, CreditOfferDeleteFeeParams, CreditOfferDeleteOperation,
    CreditOfferUpdateFeeParams, CreditOfferUpdateOperation,
};
use crate::ops::governance::{
    CommitteeMemberCreateFeeParams, CommitteeMemberCreateOperation,
    CommitteeMemberUpdateFeeParams, CommitteeMemberUpdateGlobalParametersFeeParams,
    CommitteeMemberUpdateGlobalParametersOperation, CommitteeMemberUpdateOperation,
    WitnessCreateFeeParams, WitnessCreateOperation, WitnessUpdateFeeParams,
    WitnessUpdateOperation, WorkerCreateFeeParams, WorkerCreateOperation,
};
use crate::ops::htlc::{
    HtlcCreateFeeParams, HtlcCreateOperation, HtlcExtendFeeParams, HtlcExtendOperation,
    HtlcRedeemFeeParams, HtlcRedeemOperation, HtlcRedeemedFeeParams, HtlcRedeemedOperation,
    HtlcRefundFeeParams, HtlcRefundOperation,
};
use crate::ops::liquidity_pool::{
    LiquidityPoolCreateFeeParams, LiquidityPoolCreateOperation, LiquidityPoolDeleteFeeParams,
    LiquidityPoolDeleteOperation, LiquidityPoolDepositFeeParams, LiquidityPoolDepositOperation,
    LiquidityPoolExchangeFeeParams, LiquidityPoolExchangeOperation, LiquidityPoolUpdateFeeParams,
    LiquidityPoolUpdateOperation, LiquidityPoolWithdrawFeeParams, LiquidityPoolWithdrawOperation,
};
use crate::ops::misc::{
    AssertFeeParams, AssertOperation, BalanceClaimFeeParams, BalanceClaimOperation,
    TicketCreateFeeParams, TicketCreateOperation, TicketUpdateFeeParams, TicketUpdateOperation,
};
use crate::ops::samet_fund::{
    SametFundBorrowFeeParams, SametFundBorrowOperation, SametFundCreateFeeParams,
    SametFundCreateOperation, SametFundDeleteFeeParams, SametFundDeleteOperation,
    SametFundRepayFeeParams, SametFundRepayOperation, SametFundUpdateFeeParams,
    SametFundUpdateOperation,
};
use crate::ops::transfer::{
    CustomFeeParams, CustomOperation, OverrideTransferFeeParams, OverrideTransferOperation,
    TransferFeeParams, TransferOperation,
};
use crate::ops::vesting::{
    VestingBalanceCreateFeeParams, VestingBalanceCreateOperation, VestingBalanceWithdrawFeeParams,
    VestingBalanceWithdrawOperation,
};
use crate::ops::withdraw_permission::{
    WithdrawPermissionClaimFeeParams, WithdrawPermissionClaimOperation,
    WithdrawPermissionCreateFeeParams, WithdrawPermissionCreateOperation,
    WithdrawPermissionDeleteFeeParams, WithdrawPermissionDeleteOperation,
    WithdrawPermissionUpdateFeeParams, WithdrawPermissionUpdateOperation,
};

/// A value that can be reset to all zeros, the C++ `memset((char*)&op, 0,
/// sizeof(op))` of `zero_all_fees`.
///
/// The C++ overwrites the bytes, which for non-trivial members is only
/// defined for the types that the protocol actually uses; here each type
/// resets to its zero value instead.
pub trait Zero {
    fn zero(&mut self);
}

macro_rules! zero_number {
    ($($ty:ty),* $(,)?) => {
        $(impl Zero for $ty {
            fn zero(&mut self) { *self = 0; }
        })*
    };
}

zero_number!(u8, u16, u32, u64, i64);
impl Zero for bool {
    fn zero(&mut self) {
        *self = false;
    }
}
impl Zero for String {
    fn zero(&mut self) {
        self.clear();
    }
}
impl Zero for ShareType {
    fn zero(&mut self) {
        *self = Safe::new(0);
    }
}
impl Zero for Asset {
    fn zero(&mut self) {
        *self = Asset::default();
    }
}
impl<T> Zero for Option<T> {
    fn zero(&mut self) {
        *self = None;
    }
}
impl<T: ExtensionValue> Zero for Extension<T> {
    fn zero(&mut self) {
        *self = Extension::new();
    }
}
impl<K: crate::types::object_id::ObjectIdKind> Zero for IdSet<K> {
    fn zero(&mut self) {
        self.clear();
    }
}

/// A member type of a fee parameter. The fee parameter structs use plain
/// numbers and `share_type`, so this bridges both to the four serialization
/// traits.
trait FeeField: Sized {
    fn field_pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32)
    -> Result<(), PackError>;
    fn field_unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError>;
    fn field_to_variant(&self, max_depth: u32) -> Result<Variant, VariantError>;
    fn field_from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError>;
}

macro_rules! fee_field_number {
    ($($ty:ty),* $(,)?) => {
        $(impl FeeField for $ty {
            fn field_pack<W: Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                Pack::pack(self, stream, depth)
            }

            fn field_unpack<R: Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> Result<Self, PackError> {
                Unpack::unpack(stream, depth)
            }

            fn field_to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                ToVariant::to_variant(self, max_depth)
            }

            fn field_from_variant(
                value: &Variant,
                max_depth: u32,
            ) -> Result<Self, VariantError> {
                FromVariant::from_variant(value, max_depth)
            }
        })*
    };
}

fee_field_number!(u64, u32, i64);

impl FeeField for ShareType {
    fn field_pack<W: Write + ?Sized>(
        &self,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        self.get().field_pack(stream, depth)
    }

    fn field_unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(Safe::new(i64::field_unpack(stream, depth)?))
    }

    fn field_to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        self.get().field_to_variant(max_depth)
    }

    fn field_from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        Ok(Safe::new(i64::field_from_variant(value, max_depth)?))
    }
}

/// One alternative of `fee_parameters`.
pub trait FeeParam: Sized + Clone + Default {
    /// The `operation` tag, which is the `static_variant` index.
    const OPERATION_TAG: u64;

    /// Pack the parameter body, after the tag.
    fn pack_body<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError>;

    /// Unpack the parameter body.
    fn unpack_body<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError>;

    /// The parameter as a variant object.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError>;

    /// Read the parameter from a variant object.
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError>;

    /// Reset every member to zero.
    fn zero(&mut self);

    /// Find this parameter in the union.
    fn downcast(parameters: &FeeParameters) -> Option<&Self>;

    /// Put this parameter into the union.
    fn wrap(self) -> FeeParameters;
}

/// Define the fee parameter union and everything that depends only on its
/// alternative list.
///
/// Each entry is `Variant @ tag => OperationType, FeeParamType { fields }`,
/// where the fields are the C++ `FC_REFLECT` members in declaration order.
/// The variant name is also the `Operation` alternative's name, so the list
/// drives the operation-level dispatch too.
macro_rules! fee_parameters {
    ($(
        $variant:ident @ $tag:literal => $op:ty, $ty:ident { $($field:ident),* $(,)? }
    ),* $(,)?) => {
        /// The C++ `fee_parameters` static variant: one alternative per
        /// operation, in operation tag order.
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum FeeParameters {
            $(
                #[doc = concat!("`", stringify!($ty), "` (operation tag ", stringify!($tag), ").")]
                $variant($ty),
            )*
        }

        impl Default for FeeParameters {
            /// `fc::static_variant`'s default: the first alternative.
            fn default() -> Self {
                FeeParameters::all_defaults()
                    .into_iter()
                    .next()
                    .expect("there is at least one alternative")
            }
        }

        impl FeeParameters {
            /// The `operation` tag, `which()`.
            pub fn tag(&self) -> u64 {
                match self {
                    $(FeeParameters::$variant(_) => $tag,)*
                }
            }

            /// `static_variant::which()`: the same as [`FeeParameters::tag`].
            pub fn which(&self) -> u64 {
                self.tag()
            }

            /// `static_variant::count()`.
            pub fn count() -> usize {
                <Self as CountAlternatives>::COUNT
            }

            /// One default value of every alternative, in tag order.
            pub fn all_defaults() -> Vec<FeeParameters> {
                vec![$(FeeParameters::$variant(<$ty>::default())),*]
            }

            /// Pack as the C++ `static_variant`: the tag, then the value.
            pub fn pack<W: Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                let child = check_depth(depth)?;
                UnsignedInt(self.tag()).pack(stream, child)?;
                match self {
                    $(FeeParameters::$variant(value) => value.pack_body(stream, child),)*
                }
            }

            /// Unpack the tag and the value.
            pub fn unpack<R: Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> Result<Self, PackError> {
                let child = check_depth(depth)?;
                let which = UnsignedInt::unpack(stream, child)?.0;
                match which {
                    $($tag => Ok(FeeParameters::$variant(<$ty>::unpack_body(stream, child)?)),)*
                    other => Err(PackError::UnknownWhich(other)),
                }
            }

            /// Reset the contained parameter to zero.
            pub fn zero(&mut self) {
                match self {
                    $(FeeParameters::$variant(value) => value.zero(),)*
                }
            }

            /// The C++ `static_variant::to_variant`: `[tag, value]`.
            pub fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                check_max_depth(max_depth)?;
                let body = match self {
                    $(FeeParameters::$variant(value) => FeeParam::to_variant(value, max_depth - 1)?,)*
                };
                Ok(Variant::Array(vec![
                    // `static_variant::to_variant` stores `which()`, an int64_t.
                    Variant::Int64(self.tag() as i64),
                    body,
                ]))
            }

            /// The C++ `static_variant::from_variant`.
            ///
            /// A short array leaves the C++ default (tag 0, transfer).
            pub fn from_variant(
                value: &Variant,
                max_depth: u32,
            ) -> Result<Self, VariantError> {
                check_max_depth(max_depth)?;
                let array = value.get_array()?;
                if array.len() < 2 {
                    return Ok(FeeParameters::all_defaults()
                        .into_iter()
                        .next()
                        .expect("there is at least one alternative"));
                }
                let which = array[0].as_uint64()?;
                match which {
                    $($tag => Ok(FeeParameters::$variant(FeeParam::from_variant(
                        &array[1],
                        max_depth - 1,
                    )?)),)*
                    other => Err(VariantError::IndexOutOfBounds {
                        index: other as usize,
                        len: <Self as CountAlternatives>::COUNT,
                    }),
                }
            }
        }

        impl CountAlternatives for FeeParameters {
            const COUNT: usize = [$(stringify!($variant)),*].len();
        }

        impl PartialOrd for FeeParameters {
            /// The C++ `static_variant::operator<` compares only `which()`.
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }

        impl Ord for FeeParameters {
            /// The C++ `type_lt`: by tag only. Combined with the derived
            /// `PartialEq` (tag and value), this is exactly the C++
            /// `static_variant` split between `<` and `==`, which the
            /// `flat_set` relies on.
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                self.tag().cmp(&other.tag())
            }
        }

        impl FeeSchedule {
            /// `calculate_fee(const operation&)`.
            pub fn calculate_fee_operation(
                &self,
                op: &Operation,
            ) -> Result<Asset, Exception> {
                self.calculate_fee(op)
            }

            /// `calculate_fee(const operation&, const price&)`.
            pub fn calculate_fee_operation_with_core_exchange_rate(
                &self,
                op: &Operation,
                core_exchange_rate: &Price,
            ) -> Result<Asset, Exception> {
                self.calculate_fee_with_core_exchange_rate(op, core_exchange_rate)
            }

            /// `set_fee(operation&, const price&)`.
            pub fn set_fee_operation(
                &self,
                op: &mut Operation,
                core_exchange_rate: &Price,
            ) -> Result<Asset, Exception> {
                self.set_fee(op, core_exchange_rate)
            }
        }

        impl OperationFee for Operation {
            type Params = FeeParameters;

            fn calculate_fee(
                &self,
                params: &Self::Params,
            ) -> Result<ShareType, Exception> {
                match (self, params) {
                    $(
                        (Operation::$variant(op), FeeParameters::$variant(param)) => {
                            OperationFee::calculate_fee(op, param)
                        }
                    )*
                    _ => Err(assert_exception(
                        "fee parameter does not match the operation",
                    )),
                }
            }

            fn fee(&self) -> Asset {
                match self {
                    $(Operation::$variant(value) => OperationFee::fee(value),)*
                }
            }

            fn set_fee(&mut self, fee: Asset) {
                match self {
                    $(Operation::$variant(value) => OperationFee::set_fee(value, fee.clone()),)*
                }
            }

            fn calculate_fee_with_schedule(
                &self,
                schedule: &FeeSchedule,
            ) -> Result<ShareType, Exception> {
                match self {
                    $(
                        Operation::$variant(value) => {
                            OperationFee::calculate_fee_with_schedule(value, schedule)
                        }
                    )*
                }
            }
        }

        $(
            impl FeeParam for $ty {
                const OPERATION_TAG: u64 = $tag;

                fn pack_body<W: Write + ?Sized>(
                    &self,
                    stream: &mut W,
                    depth: u32,
                ) -> Result<(), PackError> {
                    let child = check_depth(depth)?;
                    $(FeeField::field_pack(&self.$field, stream, child)?;)*
                    Ok(())
                }

                fn unpack_body<R: Read + ?Sized>(
                    stream: &mut R,
                    depth: u32,
                ) -> Result<Self, PackError> {
                    let child = check_depth(depth)?;
                    Ok($ty {
                        $($field: FeeField::field_unpack(stream, child)?,)*
                    })
                }

                fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                    check_max_depth(max_depth)?;
                    let child = max_depth - 1;
                    #[allow(unused_mut)]
                    let mut object =
                        ::fc_base::variant_object::MutableVariantObject::new();
                    $(
                        object.push(
                            stringify!($field),
                            FeeField::field_to_variant(&self.$field, child)?,
                        );
                    )*
                    Ok(Variant::Object(object.into_object()))
                }

                fn from_variant(
                    value: &Variant,
                    max_depth: u32,
                ) -> Result<Self, VariantError> {
                    check_max_depth(max_depth)?;
                    let child = max_depth - 1;
                    let object = value.get_object()?;
                    let mut result = <$ty>::default();
                    $(
                        if let Some(item) = object.get(stringify!($field)) {
                            result.$field = FeeField::field_from_variant(item, child)?;
                        }
                    )*
                    Ok(result)
                }

                fn zero(&mut self) {
                    $(Zero::zero(&mut self.$field);)*
                }

                fn downcast(parameters: &FeeParameters) -> Option<&Self> {
                    match parameters {
                        FeeParameters::$variant(value) => Some(value),
                        _ => None,
                    }
                }

                fn wrap(self) -> FeeParameters {
                    FeeParameters::$variant(self)
                }
            }
        )*

        /// The alternative of an operation, by its tag.
        #[cfg(test)]
        fn default_fee_parameter(op: &Operation) -> Option<FeeParameters> {
            match op {
                $(Operation::$variant(_) => Some(FeeParameters::$variant(<$ty>::default())),)*
            }
        }

        /// The active alternative's fee, as the protocol asset.
        #[cfg(test)]
        fn current_fee(op: &Operation) -> Asset {
            match op {
                $(Operation::$variant(value) => OperationFee::fee(value),)*
            }
        }

        /// Every alternative: its tag, typed lookup, wire form, variant form
        /// and zeroed value.
        #[cfg(test)]
        fn check_all_fee_alternatives(schedule: &FeeSchedule) {
            let mut zeroed = FeeSchedule::get_default();
            zeroed.zero_all_fees();
            $(
                {
                    assert_eq!(<$ty>::OPERATION_TAG, $tag);
                    assert_eq!(schedule.get::<$ty>(), Some(&<$ty>::default()), "tag {}", $tag);
                    assert!(schedule.exists::<$ty>(), "tag {}", $tag);

                    let parameter = FeeParameters::$variant(<$ty>::default());
                    assert_eq!(parameter.tag(), $tag);

                    let bytes = {
                        let mut out = Vec::new();
                        parameter.pack(&mut out, 100).unwrap();
                        out
                    };
                    // Every tag is below 128, so the unsigned_int tag is one
                    // byte.
                    assert_eq!(bytes[0] as u64, $tag);
                    assert_eq!(
                        ::fc_io::raw::unpack::<FeeParameters>(&bytes).unwrap(),
                        parameter
                    );

                    let variant = parameter.to_variant(200).unwrap();
                    assert_eq!(
                        variant.get_array().unwrap()[0].as_uint64().unwrap(),
                        $tag
                    );
                    assert_eq!(
                        FeeParameters::from_variant(&variant, 200).unwrap(),
                        parameter
                    );

                    let mut expected = <$ty>::default();
                    $(Zero::zero(&mut expected.$field);)*
                    assert_eq!(zeroed.get::<$ty>(), Some(&expected), "tag {}", $tag);
                }
            )*
        }

        /// The `Operation` alternative's payload has the union alternative's
        /// parameter type. A mismatch is a compile error.
        #[cfg(test)]
        fn operation_params_match_fee_parameters() {
            fn same<T>(_: T, _: T) {}
            $(same(
                <<$op as OperationFee>::Params as Default>::default(),
                <$ty>::default(),
            );)*
        }
    };
}

/// The number of fee parameter alternatives.
pub trait CountAlternatives {
    const COUNT: usize;
}

fee_parameters! {
    Transfer @ 0 => TransferOperation, TransferFeeParams { fee, price_per_kbyte },
    LimitOrderCreate @ 1 => LimitOrderCreateOperation, LimitOrderCreateFeeParams { fee },
    LimitOrderCancel @ 2 => LimitOrderCancelOperation, LimitOrderCancelFeeParams { fee },
    CallOrderUpdate @ 3 => CallOrderUpdateOperation, CallOrderUpdateFeeParams { fee },
    FillOrder @ 4 => FillOrderOperation, FillOrderFeeParams {},
    AccountCreate @ 5 => AccountCreateOperation, AccountCreateFeeParams { basic_fee, premium_fee, price_per_kbyte },
    AccountUpdate @ 6 => AccountUpdateOperation, AccountUpdateFeeParams { fee, price_per_kbyte },
    AccountWhitelist @ 7 => AccountWhitelistOperation, AccountWhitelistFeeParams { fee },
    AccountUpgrade @ 8 => AccountUpgradeOperation, AccountUpgradeFeeParams { membership_annual_fee, membership_lifetime_fee },
    AccountTransfer @ 9 => AccountTransferOperation, AccountTransferFeeParams { fee },
    AssetCreate @ 10 => AssetCreateOperation, AssetCreateFeeParams { symbol3, symbol4, long_symbol, price_per_kbyte },
    AssetUpdate @ 11 => AssetUpdateOperation, AssetUpdateFeeParams { fee, price_per_kbyte },
    AssetUpdateBitasset @ 12 => AssetUpdateBitassetOperation, AssetUpdateBitassetFeeParams { fee },
    AssetUpdateFeedProducers @ 13 => AssetUpdateFeedProducersOperation, AssetUpdateFeedProducersFeeParams { fee },
    AssetIssue @ 14 => AssetIssueOperation, AssetIssueFeeParams { fee, price_per_kbyte },
    AssetReserve @ 15 => AssetReserveOperation, AssetReserveFeeParams { fee },
    AssetFundFeePool @ 16 => AssetFundFeePoolOperation, AssetFundFeePoolFeeParams { fee },
    AssetSettle @ 17 => AssetSettleOperation, AssetSettleFeeParams { fee },
    AssetGlobalSettle @ 18 => AssetGlobalSettleOperation, AssetGlobalSettleFeeParams { fee },
    AssetPublishFeed @ 19 => AssetPublishFeedOperation, AssetPublishFeedFeeParams { fee },
    WitnessCreate @ 20 => WitnessCreateOperation, WitnessCreateFeeParams { fee },
    WitnessUpdate @ 21 => WitnessUpdateOperation, WitnessUpdateFeeParams { fee },
    ProposalCreate @ 22 => ProposalCreateOperation, ProposalCreateFeeParams { fee, price_per_kbyte },
    ProposalUpdate @ 23 => ProposalUpdateOperation, ProposalUpdateFeeParams { fee, price_per_kbyte },
    ProposalDelete @ 24 => ProposalDeleteOperation, ProposalDeleteFeeParams { fee },
    WithdrawPermissionCreate @ 25 => WithdrawPermissionCreateOperation, WithdrawPermissionCreateFeeParams { fee },
    WithdrawPermissionUpdate @ 26 => WithdrawPermissionUpdateOperation, WithdrawPermissionUpdateFeeParams { fee },
    WithdrawPermissionClaim @ 27 => WithdrawPermissionClaimOperation, WithdrawPermissionClaimFeeParams { fee, price_per_kbyte },
    WithdrawPermissionDelete @ 28 => WithdrawPermissionDeleteOperation, WithdrawPermissionDeleteFeeParams { fee },
    CommitteeMemberCreate @ 29 => CommitteeMemberCreateOperation, CommitteeMemberCreateFeeParams { fee },
    CommitteeMemberUpdate @ 30 => CommitteeMemberUpdateOperation, CommitteeMemberUpdateFeeParams { fee },
    CommitteeMemberUpdateGlobalParameters @ 31 => CommitteeMemberUpdateGlobalParametersOperation, CommitteeMemberUpdateGlobalParametersFeeParams { fee },
    VestingBalanceCreate @ 32 => VestingBalanceCreateOperation, VestingBalanceCreateFeeParams { fee },
    VestingBalanceWithdraw @ 33 => VestingBalanceWithdrawOperation, VestingBalanceWithdrawFeeParams { fee },
    WorkerCreate @ 34 => WorkerCreateOperation, WorkerCreateFeeParams { fee },
    Custom @ 35 => CustomOperation, CustomFeeParams { fee, price_per_kbyte },
    Assert @ 36 => AssertOperation, AssertFeeParams { fee },
    BalanceClaim @ 37 => BalanceClaimOperation, BalanceClaimFeeParams {},
    OverrideTransfer @ 38 => OverrideTransferOperation, OverrideTransferFeeParams { fee, price_per_kbyte },
    TransferToBlind @ 39 => TransferToBlindOperation, TransferToBlindFeeParams { fee, price_per_output },
    BlindTransfer @ 40 => BlindTransferOperation, BlindTransferFeeParams { fee, price_per_output },
    TransferFromBlind @ 41 => TransferFromBlindOperation, TransferFromBlindFeeParams { fee },
    AssetSettleCancel @ 42 => AssetSettleCancelOperation, AssetSettleCancelFeeParams {},
    AssetClaimFees @ 43 => AssetClaimFeesOperation, AssetClaimFeesFeeParams { fee },
    FbaDistribute @ 44 => FbaDistributeOperation, FbaDistributeFeeParams {},
    BidCollateral @ 45 => BidCollateralOperation, BidCollateralFeeParams { fee },
    ExecuteBid @ 46 => ExecuteBidOperation, ExecuteBidFeeParams {},
    AssetClaimPool @ 47 => AssetClaimPoolOperation, AssetClaimPoolFeeParams { fee },
    AssetUpdateIssuer @ 48 => AssetUpdateIssuerOperation, AssetUpdateIssuerFeeParams { fee },
    HtlcCreate @ 49 => HtlcCreateOperation, HtlcCreateFeeParams { fee, fee_per_day },
    HtlcRedeem @ 50 => HtlcRedeemOperation, HtlcRedeemFeeParams { fee, fee_per_kb },
    HtlcRedeemed @ 51 => HtlcRedeemedOperation, HtlcRedeemedFeeParams {},
    HtlcExtend @ 52 => HtlcExtendOperation, HtlcExtendFeeParams { fee, fee_per_day },
    HtlcRefund @ 53 => HtlcRefundOperation, HtlcRefundFeeParams {},
    CustomAuthorityCreate @ 54 => CustomAuthorityCreateOperation, CustomAuthorityFeeParams { basic_fee, price_per_byte },
    CustomAuthorityUpdate @ 55 => CustomAuthorityUpdateOperation, CustomAuthorityUpdateFeeParams { basic_fee, price_per_byte },
    CustomAuthorityDelete @ 56 => CustomAuthorityDeleteOperation, CustomAuthorityDeleteFeeParams { fee },
    TicketCreate @ 57 => TicketCreateOperation, TicketCreateFeeParams { fee },
    TicketUpdate @ 58 => TicketUpdateOperation, TicketUpdateFeeParams { fee },
    LiquidityPoolCreate @ 59 => LiquidityPoolCreateOperation, LiquidityPoolCreateFeeParams { fee },
    LiquidityPoolDelete @ 60 => LiquidityPoolDeleteOperation, LiquidityPoolDeleteFeeParams { fee },
    LiquidityPoolDeposit @ 61 => LiquidityPoolDepositOperation, LiquidityPoolDepositFeeParams { fee },
    LiquidityPoolWithdraw @ 62 => LiquidityPoolWithdrawOperation, LiquidityPoolWithdrawFeeParams { fee },
    LiquidityPoolExchange @ 63 => LiquidityPoolExchangeOperation, LiquidityPoolExchangeFeeParams { fee },
    SametFundCreate @ 64 => SametFundCreateOperation, SametFundCreateFeeParams { fee },
    SametFundDelete @ 65 => SametFundDeleteOperation, SametFundDeleteFeeParams { fee },
    SametFundUpdate @ 66 => SametFundUpdateOperation, SametFundUpdateFeeParams { fee },
    SametFundBorrow @ 67 => SametFundBorrowOperation, SametFundBorrowFeeParams { fee },
    SametFundRepay @ 68 => SametFundRepayOperation, SametFundRepayFeeParams { fee },
    CreditOfferCreate @ 69 => CreditOfferCreateOperation, CreditOfferCreateFeeParams { fee, price_per_kbyte },
    CreditOfferDelete @ 70 => CreditOfferDeleteOperation, CreditOfferDeleteFeeParams { fee },
    CreditOfferUpdate @ 71 => CreditOfferUpdateOperation, CreditOfferUpdateFeeParams { fee, price_per_kbyte },
    CreditOfferAccept @ 72 => CreditOfferAcceptOperation, CreditOfferAcceptFeeParams { fee },
    CreditDealRepay @ 73 => CreditDealRepayOperation, CreditDealRepayFeeParams { fee },
    CreditDealExpired @ 74 => CreditDealExpiredOperation, CreditDealExpiredFeeParams {},
    LiquidityPoolUpdate @ 75 => LiquidityPoolUpdateOperation, LiquidityPoolUpdateFeeParams { fee },
    CreditDealUpdate @ 76 => CreditDealUpdateOperation, CreditDealUpdateFeeParams { fee },
    LimitOrderUpdate @ 77 => LimitOrderUpdateOperation, LimitOrderUpdateFeeParams { fee },
}

/// An operation that a fee schedule can charge.
///
/// The [`Operation`] union implements this too, with [`FeeParameters`] as its
/// parameter, so `FeeSchedule::calculate_fee` and `FeeSchedule::set_fee` accept
/// either one operation or the whole union.
pub trait OperationFee {
    /// The operation's `fee_params_t` (the whole union for [`Operation`]).
    type Params;

    /// The operation's `calculate_fee`.
    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception>;

    /// The operation's `fee` member, as the protocol asset.
    fn fee(&self) -> Asset;

    /// Set the operation's `fee` member; the `set_fee_visitor`.
    fn set_fee(&mut self, fee: Asset);

    /// The C++ `fee_helper<Operation>::cget(parameters)`: the parameter that
    /// the fee calculation uses.
    fn cget(schedule: &FeeSchedule) -> Self::Params
    where
        Self::Params: FeeParam,
    {
        schedule.get::<Self::Params>().cloned().unwrap_or_default()
    }

    /// The C++ `calc_fee_visitor` for this operation: look the parameter up,
    /// then calculate the fee.
    ///
    /// Every implementation with a `FeeParam` parameter uses
    /// [`scheduled_fee`]; the union dispatches to its alternative.
    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception>;
}

/// The default `calculate_fee_with_schedule`: `cget`, then `calculate_fee`.
fn scheduled_fee<Op: OperationFee>(
    op: &Op,
    schedule: &FeeSchedule,
) -> Result<ShareType, Exception>
where
    Op::Params: FeeParam,
{
    op.calculate_fee(&Op::cget(schedule))
}

/// Convert a fee member to `share_type` like the C++ implicit conversion:
/// an unsigned value is range-checked.
trait IntoShareType {
    fn into_share_type(self) -> Result<ShareType, Exception>;
}

impl IntoShareType for u64 {
    fn into_share_type(self) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(self)?)
    }
}

impl IntoShareType for u32 {
    fn into_share_type(self) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(self as u64)?)
    }
}

impl IntoShareType for ShareType {
    fn into_share_type(self) -> Result<ShareType, Exception> {
        Ok(self)
    }
}

impl IntoShareType for i64 {
    fn into_share_type(self) -> Result<ShareType, Exception> {
        Ok(Safe::new(self))
    }
}

/// An operation whose module has a `calculate_fee(&params)` method returning
/// `Result<ShareType, Exception>`.
macro_rules! operation_fee {
    ($($op:ty),* $(,)?) => {
        $(
            impl OperationFee for $op {
                type Params = <$op as OperationFeeParams>::Params;

                fn calculate_fee(
                    &self,
                    params: &Self::Params,
                ) -> Result<ShareType, Exception> {
                    <$op>::calculate_fee(self, params)
                }

                fn calculate_fee_with_schedule(
                    &self,
                    schedule: &FeeSchedule,
                ) -> Result<ShareType, Exception> {
                    scheduled_fee(self, schedule)
                }

                fn fee(&self) -> Asset {
                    self.fee.clone()
                }

                fn set_fee(&mut self, fee: Asset) {
                    self.fee = fee;
                }
            }
        )*
    };
}

/// An operation from an `auth` module, whose `fee` member is
/// `auth::compat::Asset` (an `i64` amount) and whose `calculate_fee` returns
/// the compat `ShareType`, an `i64`.
macro_rules! operation_fee_compat {
    ($($op:ty),* $(,)?) => {
        $(
            impl OperationFee for $op {
                type Params = <$op as OperationFeeParams>::Params;

                fn calculate_fee(
                    &self,
                    params: &Self::Params,
                ) -> Result<ShareType, Exception> {
                    Ok(Safe::new(<$op>::calculate_fee(self, params)?))
                }

                fn calculate_fee_with_schedule(
                    &self,
                    schedule: &FeeSchedule,
                ) -> Result<ShareType, Exception> {
                    scheduled_fee(self, schedule)
                }

                fn fee(&self) -> Asset {
                    Asset::new(self.fee.amount, self.fee.asset_id)
                }

                fn set_fee(&mut self, fee: Asset) {
                    self.fee.amount = fee.amount.get();
                    self.fee.asset_id = fee.asset_id;
                }
            }
        )*
    };
}

/// An `auth` operation without its own `calculate_fee`: `params.fee`.
macro_rules! operation_fee_compat_default {
    ($($op:ty),* $(,)?) => {
        $(
            impl OperationFee for $op {
                type Params = <$op as OperationFeeParams>::Params;

                fn calculate_fee(
                    &self,
                    params: &Self::Params,
                ) -> Result<ShareType, Exception> {
                    IntoShareType::into_share_type(params.fee)
                }

                fn calculate_fee_with_schedule(
                    &self,
                    schedule: &FeeSchedule,
                ) -> Result<ShareType, Exception> {
                    scheduled_fee(self, schedule)
                }

                fn fee(&self) -> Asset {
                    Asset::new(self.fee.amount, self.fee.asset_id)
                }

                fn set_fee(&mut self, fee: Asset) {
                    self.fee.amount = fee.amount.get();
                    self.fee.asset_id = fee.asset_id;
                }
            }
        )*
    };
}

/// An operation that uses `base_operation::calculate_fee`: `params.fee`.
macro_rules! operation_fee_default {
    ($($op:ty),* $(,)?) => {
        $(
            impl OperationFee for $op {
                type Params = <$op as OperationFeeParams>::Params;

                fn calculate_fee(
                    &self,
                    params: &Self::Params,
                ) -> Result<ShareType, Exception> {
                    IntoShareType::into_share_type(params.fee)
                }

                fn calculate_fee_with_schedule(
                    &self,
                    schedule: &FeeSchedule,
                ) -> Result<ShareType, Exception> {
                    scheduled_fee(self, schedule)
                }

                fn fee(&self) -> Asset {
                    self.fee.clone()
                }

                fn set_fee(&mut self, fee: Asset) {
                    self.fee = fee;
                }
            }
        )*
    };
}

/// The association between an operation and its fee parameter type, for the
/// macros above.
pub trait OperationFeeParams {
    type Params: FeeParam;
}

macro_rules! operation_fee_params {
    ($($op:ty => $params:ty),* $(,)?) => {
        $(
            impl OperationFeeParams for $op {
                type Params = $params;
            }
        )*
    };
}

operation_fee_params! {
    TransferOperation => TransferFeeParams,
    LimitOrderCreateOperation => LimitOrderCreateFeeParams,
    LimitOrderCancelOperation => LimitOrderCancelFeeParams,
    CallOrderUpdateOperation => CallOrderUpdateFeeParams,
    FillOrderOperation => FillOrderFeeParams,
    AccountCreateOperation => AccountCreateFeeParams,
    AccountUpdateOperation => AccountUpdateFeeParams,
    AccountWhitelistOperation => AccountWhitelistFeeParams,
    AccountUpgradeOperation => AccountUpgradeFeeParams,
    AccountTransferOperation => AccountTransferFeeParams,
    AssetCreateOperation => AssetCreateFeeParams,
    AssetUpdateOperation => AssetUpdateFeeParams,
    AssetUpdateBitassetOperation => AssetUpdateBitassetFeeParams,
    AssetUpdateFeedProducersOperation => AssetUpdateFeedProducersFeeParams,
    AssetIssueOperation => AssetIssueFeeParams,
    AssetReserveOperation => AssetReserveFeeParams,
    AssetFundFeePoolOperation => AssetFundFeePoolFeeParams,
    AssetSettleOperation => AssetSettleFeeParams,
    AssetGlobalSettleOperation => AssetGlobalSettleFeeParams,
    AssetPublishFeedOperation => AssetPublishFeedFeeParams,
    WitnessCreateOperation => WitnessCreateFeeParams,
    WitnessUpdateOperation => WitnessUpdateFeeParams,
    ProposalCreateOperation => ProposalCreateFeeParams,
    ProposalUpdateOperation => ProposalUpdateFeeParams,
    ProposalDeleteOperation => ProposalDeleteFeeParams,
    WithdrawPermissionCreateOperation => WithdrawPermissionCreateFeeParams,
    WithdrawPermissionUpdateOperation => WithdrawPermissionUpdateFeeParams,
    WithdrawPermissionClaimOperation => WithdrawPermissionClaimFeeParams,
    WithdrawPermissionDeleteOperation => WithdrawPermissionDeleteFeeParams,
    CommitteeMemberCreateOperation => CommitteeMemberCreateFeeParams,
    CommitteeMemberUpdateOperation => CommitteeMemberUpdateFeeParams,
    CommitteeMemberUpdateGlobalParametersOperation => CommitteeMemberUpdateGlobalParametersFeeParams,
    VestingBalanceCreateOperation => VestingBalanceCreateFeeParams,
    VestingBalanceWithdrawOperation => VestingBalanceWithdrawFeeParams,
    WorkerCreateOperation => WorkerCreateFeeParams,
    CustomOperation => CustomFeeParams,
    AssertOperation => AssertFeeParams,
    BalanceClaimOperation => BalanceClaimFeeParams,
    OverrideTransferOperation => OverrideTransferFeeParams,
    TransferToBlindOperation => TransferToBlindFeeParams,
    BlindTransferOperation => BlindTransferFeeParams,
    TransferFromBlindOperation => TransferFromBlindFeeParams,
    AssetSettleCancelOperation => AssetSettleCancelFeeParams,
    AssetClaimFeesOperation => AssetClaimFeesFeeParams,
    FbaDistributeOperation => FbaDistributeFeeParams,
    BidCollateralOperation => BidCollateralFeeParams,
    ExecuteBidOperation => ExecuteBidFeeParams,
    AssetClaimPoolOperation => AssetClaimPoolFeeParams,
    AssetUpdateIssuerOperation => AssetUpdateIssuerFeeParams,
    HtlcCreateOperation => HtlcCreateFeeParams,
    HtlcRedeemOperation => HtlcRedeemFeeParams,
    HtlcRedeemedOperation => HtlcRedeemedFeeParams,
    HtlcExtendOperation => HtlcExtendFeeParams,
    HtlcRefundOperation => HtlcRefundFeeParams,
    CustomAuthorityCreateOperation => CustomAuthorityFeeParams,
    CustomAuthorityUpdateOperation => CustomAuthorityUpdateFeeParams,
    CustomAuthorityDeleteOperation => CustomAuthorityDeleteFeeParams,
    TicketCreateOperation => TicketCreateFeeParams,
    TicketUpdateOperation => TicketUpdateFeeParams,
    LiquidityPoolCreateOperation => LiquidityPoolCreateFeeParams,
    LiquidityPoolDeleteOperation => LiquidityPoolDeleteFeeParams,
    LiquidityPoolDepositOperation => LiquidityPoolDepositFeeParams,
    LiquidityPoolWithdrawOperation => LiquidityPoolWithdrawFeeParams,
    LiquidityPoolExchangeOperation => LiquidityPoolExchangeFeeParams,
    SametFundCreateOperation => SametFundCreateFeeParams,
    SametFundDeleteOperation => SametFundDeleteFeeParams,
    SametFundUpdateOperation => SametFundUpdateFeeParams,
    SametFundBorrowOperation => SametFundBorrowFeeParams,
    SametFundRepayOperation => SametFundRepayFeeParams,
    CreditOfferCreateOperation => CreditOfferCreateFeeParams,
    CreditOfferDeleteOperation => CreditOfferDeleteFeeParams,
    CreditOfferUpdateOperation => CreditOfferUpdateFeeParams,
    CreditOfferAcceptOperation => CreditOfferAcceptFeeParams,
    CreditDealRepayOperation => CreditDealRepayFeeParams,
    CreditDealExpiredOperation => CreditDealExpiredFeeParams,
    LiquidityPoolUpdateOperation => LiquidityPoolUpdateFeeParams,
    CreditDealUpdateOperation => CreditDealUpdateFeeParams,
    LimitOrderUpdateOperation => LimitOrderUpdateFeeParams,
}

operation_fee! {
    TransferOperation,
    LimitOrderCreateOperation,
    LimitOrderCancelOperation,
    CallOrderUpdateOperation,
    FillOrderOperation,
    AssetUpdateOperation,
    AssetUpdateBitassetOperation,
    AssetUpdateFeedProducersOperation,
    AssetIssueOperation,
    AssetReserveOperation,
    AssetFundFeePoolOperation,
    AssetSettleOperation,
    AssetGlobalSettleOperation,
    AssetPublishFeedOperation,
    WitnessCreateOperation,
    WitnessUpdateOperation,
    ProposalCreateOperation,
    ProposalUpdateOperation,
    WithdrawPermissionCreateOperation,
    WithdrawPermissionUpdateOperation,
    WithdrawPermissionClaimOperation,
    WithdrawPermissionDeleteOperation,
    CommitteeMemberCreateOperation,
    CommitteeMemberUpdateOperation,
    CommitteeMemberUpdateGlobalParametersOperation,
    VestingBalanceCreateOperation,
    VestingBalanceWithdrawOperation,
    WorkerCreateOperation,
    CustomOperation,
    AssertOperation,
    BalanceClaimOperation,
    OverrideTransferOperation,
    AssetSettleCancelOperation,
    AssetClaimFeesOperation,
    FbaDistributeOperation,
    ExecuteBidOperation,
    HtlcRedeemOperation,
    HtlcRedeemedOperation,
    HtlcExtendOperation,
    HtlcRefundOperation,
    LiquidityPoolCreateOperation,
    LiquidityPoolDepositOperation,
    LiquidityPoolWithdrawOperation,
    LiquidityPoolExchangeOperation,
    SametFundCreateOperation,
    SametFundUpdateOperation,
    SametFundBorrowOperation,
    SametFundRepayOperation,
    CreditOfferCreateOperation,
    CreditOfferUpdateOperation,
    CreditOfferAcceptOperation,
    CreditDealExpiredOperation,
    LiquidityPoolUpdateOperation,
    CreditDealUpdateOperation,
    LimitOrderUpdateOperation,
}

operation_fee_compat! {
    AccountCreateOperation,
    AccountUpdateOperation,
    TransferToBlindOperation,
    BlindTransferOperation,
}

operation_fee_compat_default! {
    AccountWhitelistOperation,
    AccountTransferOperation,
    TransferFromBlindOperation,
}

operation_fee_default! {
    ProposalDeleteOperation,
    LiquidityPoolDeleteOperation,
    SametFundDeleteOperation,
    CreditOfferDeleteOperation,
    CreditDealRepayOperation,
}

impl OperationFee for AccountUpgradeOperation {
    type Params = AccountUpgradeFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        Ok(Safe::new(AccountUpgradeOperation::calculate_fee(self, params)))
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        Asset::new(self.fee.amount, self.fee.asset_id)
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee.amount = fee.amount.get();
        self.fee.asset_id = fee.asset_id;
    }
}

impl OperationFee for CustomAuthorityDeleteOperation {
    type Params = CustomAuthorityDeleteFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        Ok(Safe::new(CustomAuthorityDeleteOperation::calculate_fee(
            self, params,
        )))
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        Asset::new(self.fee.amount, self.fee.asset_id)
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee.amount = fee.amount.get();
        self.fee.asset_id = fee.asset_id;
    }
}

impl OperationFee for CustomAuthorityCreateOperation {
    type Params = CustomAuthorityFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        Ok(Safe::new(CustomAuthorityCreateOperation::calculate_fee(
            self, params,
        )?))
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        Asset::new(self.fee.amount, self.fee.asset_id)
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee.amount = fee.amount.get();
        self.fee.asset_id = fee.asset_id;
    }
}

impl OperationFee for BidCollateralOperation {
    type Params = BidCollateralFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        BidCollateralOperation::calculate_fee(self, params)
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn cget(schedule: &FeeSchedule) -> Self::Params {
        // fee_helper<bid_collateral_operation> borrows the call order fee
        // when its own parameter is missing.
        schedule
            .get::<BidCollateralFeeParams>()
            .cloned()
            .or_else(|| {
                schedule
                    .get::<CallOrderUpdateFeeParams>()
                    .map(|params| BidCollateralFeeParams { fee: params.fee })
            })
            .unwrap_or_default()
    }
}

impl OperationFee for AssetUpdateIssuerOperation {
    type Params = AssetUpdateIssuerFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        AssetUpdateIssuerOperation::calculate_fee(self, params)
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn cget(schedule: &FeeSchedule) -> Self::Params {
        // fee_helper<asset_update_issuer_operation> borrows the update fee.
        schedule
            .get::<AssetUpdateIssuerFeeParams>()
            .cloned()
            .or_else(|| {
                schedule
                    .get::<AssetUpdateFeeParams>()
                    .map(|params| AssetUpdateIssuerFeeParams { fee: params.fee })
            })
            .unwrap_or_default()
    }
}

impl OperationFee for AssetClaimPoolOperation {
    type Params = AssetClaimPoolFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        AssetClaimPoolOperation::calculate_fee(self, params)
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn cget(schedule: &FeeSchedule) -> Self::Params {
        // fee_helper<asset_claim_pool_operation> borrows the fee pool fee.
        schedule
            .get::<AssetClaimPoolFeeParams>()
            .cloned()
            .or_else(|| {
                schedule.get::<AssetFundFeePoolFeeParams>().map(|params| {
                    AssetClaimPoolFeeParams { fee: params.fee }
                })
            })
            .unwrap_or_default()
    }
}

impl OperationFee for TicketCreateOperation {
    type Params = TicketCreateFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        TicketCreateOperation::calculate_fee(self, params)
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn cget(_schedule: &FeeSchedule) -> Self::Params {
        // fee_helper<ticket_create_operation> ignores the schedule.
        TicketCreateFeeParams::default()
    }
}

impl OperationFee for TicketUpdateOperation {
    type Params = TicketUpdateFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        TicketUpdateOperation::calculate_fee(self, params)
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn cget(_schedule: &FeeSchedule) -> Self::Params {
        // fee_helper<ticket_update_operation> ignores the schedule.
        TicketUpdateFeeParams::default()
    }
}

impl OperationFee for AssetCreateOperation {
    type Params = AssetCreateFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        AssetCreateOperation::calculate_fee(self, params, None)
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        // calc_fee_visitor's asset_create special case: the sub-asset creation
        // fee is the account transfer fee, but only when both the account
        // transfer and ticket create parameters exist.
        let params = schedule
            .get::<AssetCreateFeeParams>()
            .cloned()
            .unwrap_or_default();
        let sub_asset_creation_fee = if schedule.exists::<AccountTransferFeeParams>()
            && schedule.exists::<TicketCreateFeeParams>()
        {
            schedule
                .get::<AccountTransferFeeParams>()
                .map(|params| params.fee)
        } else {
            None
        };
        AssetCreateOperation::calculate_fee(self, &params, sub_asset_creation_fee)
    }
}

impl OperationFee for HtlcCreateOperation {
    type Params = HtlcCreateFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        HtlcCreateOperation::calculate_fee(
            self,
            params,
            TransferFeeParams::default().price_per_kbyte,
        )
    }

    fn fee(&self) -> Asset {
        self.fee.clone()
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee = fee;
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        // calc_fee_visitor's htlc_create special case: the fee per kb is the
        // transfer parameter's, or the transfer default's when it is missing.
        let params = schedule
            .get::<HtlcCreateFeeParams>()
            .cloned()
            .unwrap_or_default();
        let transfer = schedule
            .get::<TransferFeeParams>()
            .cloned()
            .unwrap_or_default();
        HtlcCreateOperation::calculate_fee(self, &params, transfer.price_per_kbyte)
    }
}

impl OperationFee for CustomAuthorityUpdateOperation {
    type Params = CustomAuthorityUpdateFeeParams;

    fn calculate_fee(&self, params: &Self::Params) -> Result<ShareType, Exception> {
        // The operation's ported method takes the create parameter type,
        // which has the same members.
        Ok(Safe::new(CustomAuthorityUpdateOperation::calculate_fee(
            self,
            &CustomAuthorityFeeParams {
                basic_fee: params.basic_fee,
                price_per_byte: params.price_per_byte,
            },
        )?))
    }

    fn calculate_fee_with_schedule(
        &self,
        schedule: &FeeSchedule,
    ) -> Result<ShareType, Exception> {
        scheduled_fee(self, schedule)
    }

    fn fee(&self) -> Asset {
        Asset::new(self.fee.amount, self.fee.asset_id)
    }

    fn set_fee(&mut self, fee: Asset) {
        self.fee.amount = fee.amount.get();
        self.fee.asset_id = fee.asset_id;
    }
}

impl Pack for FeeParameters {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        FeeParameters::pack(self, stream, depth)
    }
}

impl Unpack for FeeParameters {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        FeeParameters::unpack(stream, depth)
    }
}

impl ToVariant for FeeParameters {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        FeeParameters::to_variant(self, max_depth)
    }
}

impl FromVariant for FeeParameters {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        FeeParameters::from_variant(value, max_depth)
    }
}

/// `fee_parameters::flat_set_type`.
pub type FeeParameterSet = BTreeSet<FeeParameters>;

/// `graphene::protocol::fee_schedule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeSchedule {
    /// The parameters, sorted by operation tag and without duplicates.
    pub parameters: BTreeSet<FeeParameters>,
    /// `fee * scale / GRAPHENE_100_PERCENT`.
    pub scale: u32,
}

impl Default for FeeSchedule {
    /// The C++ member initializer: an empty parameter set and a scale of
    /// `GRAPHENE_100_PERCENT`.
    fn default() -> Self {
        FeeSchedule {
            parameters: BTreeSet::new(),
            scale: HUNDRED_PERCENT as u32,
        }
    }
}

impl FeeSchedule {
    /// `get_default()`: every alternative with its default parameters and a
    /// scale of 100%.
    pub fn get_default() -> FeeSchedule {
        FeeSchedule {
            parameters: FeeParameters::all_defaults().into_iter().collect(),
            scale: HUNDRED_PERCENT as u32,
        }
    }

    /// `validate()`: the C++ body is empty.
    pub fn validate(&self) {}

    /// `get<Operation>()`: the parameter of one alternative, if present.
    pub fn get<P: FeeParam>(&self) -> Option<&P> {
        self.parameters
            .iter()
            .find(|parameter| parameter.tag() == P::OPERATION_TAG)
            .and_then(P::downcast)
    }

    /// `exists<Operation>()`.
    pub fn exists<P: FeeParam>(&self) -> bool {
        self.get::<P>().is_some()
    }

    /// `zero_all_fees()`: reset to the default alternatives, zero each, and
    /// set the scale to zero.
    pub fn zero_all_fees(&mut self) {
        *self = FeeSchedule::get_default();
        // A BTreeSet does not hand out mutable keys; the tag does not change
        // when the value is zeroed, so rebuilding the set is equivalent.
        self.parameters = self
            .parameters
            .iter()
            .cloned()
            .map(|mut parameter| {
                parameter.zero();
                parameter
            })
            .collect();
        self.scale = 0;
    }

    /// `calculate_fee(operation)` for one operation.
    pub fn calculate_fee<Op: OperationFee>(&self, op: &Op) -> Result<Asset, Exception> {
        self.scale_fee(op.calculate_fee_with_schedule(self)?)
    }

    /// `calculate_fee(operation, core_exchange_rate)` for one operation.
    pub fn calculate_fee_with_core_exchange_rate<Op: OperationFee>(
        &self,
        op: &Op,
        core_exchange_rate: &Price,
    ) -> Result<Asset, Exception> {
        self.calculate_fee(op)?
            .multiply_and_round_up(core_exchange_rate)
    }

    /// `set_fee(operation, core_exchange_rate)`: update the operation's fee
    /// until it stabilizes, and return it.
    ///
    /// The C++ logs a warning on the first unstable iteration; this port has
    /// no logging, so the warning is dropped.
    pub fn set_fee<Op: OperationFee>(
        &self,
        op: &mut Op,
        core_exchange_rate: &Price,
    ) -> Result<Asset, Exception> {
        let mut fee = self.calculate_fee_with_core_exchange_rate(op, core_exchange_rate)?;
        for index in 0..MAX_FEE_STABILIZATION_ITERATION {
            op.set_fee(fee.clone());
            let fee2 = self.calculate_fee_with_core_exchange_rate(op, core_exchange_rate)?;
            if fee.checked_ge(&fee2)? {
                break;
            }
            fee = fee2;
            if index == 0 {
                // The C++ wlog goes here.
            }
        }
        Ok(fee)
    }

    /// The scale step of `calculate_fee`: `fee * scale / 100%`, with the C++
    /// range checks.
    fn scale_fee(&self, fee: ShareType) -> Result<Asset, Exception> {
        // The C++ visitor returns uint64_t, so a negative share_type wraps.
        let mut required_fee = fee.get() as u64;
        if self.scale != HUNDRED_PERCENT as u32 {
            let scaled = (required_fee as u128) * self.scale as u128 / HUNDRED_PERCENT as u128;
            if scaled > MAX_SHARE_SUPPLY as u128 {
                return Err(assert_exception(
                    "Required fee after scaling would exceed maximum possible supply",
                ));
            }
            required_fee = scaled as u64;
        }
        let amount = Safe::try_from_int(required_fee)?;
        Ok(Asset::from_share_type(amount, AssetId::default()))
    }
}

impl Pack for FeeSchedule {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.parameters.len() as u64).pack(stream, child)?;
        for parameter in &self.parameters {
            parameter.pack(stream, child)?;
        }
        self.scale.pack(stream, child)
    }
}

impl Unpack for FeeSchedule {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut parameters = BTreeSet::new();
        for _ in 0..size {
            parameters.insert(FeeParameters::unpack(stream, child)?);
        }
        let scale = u32::unpack(stream, child)?;
        Ok(FeeSchedule { parameters, scale })
    }
}

impl ToVariant for FeeSchedule {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut items = Vec::with_capacity(self.parameters.len());
        for parameter in &self.parameters {
            items.push(parameter.to_variant(depth)?);
        }
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("parameters", Variant::Array(items));
        object.push("scale", Variant::Uint64(self.scale as u64));
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for FeeSchedule {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = FeeSchedule::default();
        if let Some(item) = object.get("parameters") {
            let array = item.get_array()?;
            for entry in array {
                result
                    .parameters
                    .insert(FeeParameters::from_variant(entry, depth)?);
            }
        }
        if let Some(item) = object.get("scale") {
            result.scale = u32::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::asset::Price;
    use crate::asset::market::{CallOrderUpdateOperation, LimitOrderCreateOperation};
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::AccountId;

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, AssetId::new(id).unwrap())
    }

    #[test]
    fn fee_parameter_tags_follow_the_operation_order() {
        assert_eq!(TransferFeeParams::OPERATION_TAG, 0);
        assert_eq!(LimitOrderCreateFeeParams::OPERATION_TAG, 1);
        assert_eq!(LimitOrderCancelFeeParams::OPERATION_TAG, 2);
        assert_eq!(CallOrderUpdateFeeParams::OPERATION_TAG, 3);
        assert_eq!(FillOrderFeeParams::OPERATION_TAG, 4);
        assert_eq!(AccountCreateFeeParams::OPERATION_TAG, 5);
        assert_eq!(AssetCreateFeeParams::OPERATION_TAG, 10);
        assert_eq!(AssetUpdateFeeParams::OPERATION_TAG, 11);
        assert_eq!(AssetIssueFeeParams::OPERATION_TAG, 14);
        assert_eq!(ProposalCreateFeeParams::OPERATION_TAG, 22);
        assert_eq!(AssetSettleCancelFeeParams::OPERATION_TAG, 42);
        assert_eq!(BidCollateralFeeParams::OPERATION_TAG, 45);
        assert_eq!(AssetUpdateIssuerFeeParams::OPERATION_TAG, 48);
        assert_eq!(CustomAuthorityFeeParams::OPERATION_TAG, 54);
        assert_eq!(CustomAuthorityUpdateFeeParams::OPERATION_TAG, 55);
        assert_eq!(CustomAuthorityDeleteFeeParams::OPERATION_TAG, 56);
        assert_eq!(TicketCreateFeeParams::OPERATION_TAG, 57);
        assert_eq!(LimitOrderUpdateFeeParams::OPERATION_TAG, 77);
        assert_eq!(<FeeParameters as CountAlternatives>::COUNT, 78);

        // The union is in tag order, exactly the operation tags 0..78.
        let defaults = FeeParameters::all_defaults();
        assert_eq!(defaults.len(), 78);
        for (tag, parameter) in defaults.iter().enumerate() {
            assert_eq!(parameter.tag(), tag as u64);
        }
    }

    #[test]
    fn every_operation_tag_looks_up_its_default_fee_parameter() {
        let schedule = FeeSchedule::get_default();
        for op in Operation::all_variants() {
            let parameter =
                default_fee_parameter(&op).expect("every operation has a fee parameter");
            assert_eq!(parameter.tag(), op.which(), "{}", op.variant_name());
            assert!(schedule.parameters.contains(&parameter), "{}", op.variant_name());
            assert_eq!(
                schedule.parameters.get(&parameter),
                Some(&parameter),
                "{}",
                op.variant_name()
            );
        }
        // Every alternative: typed lookup, wire and variant round trip, and
        // zeroing.
        check_all_fee_alternatives(&schedule);
        operation_params_match_fee_parameters();
    }

    #[test]
    fn default_schedule_has_every_alternative() {
        let schedule = FeeSchedule::get_default();
        assert_eq!(schedule.parameters.len(), 78);
        assert_eq!(schedule.scale, 10_000);
        assert!(schedule.exists::<TransferFeeParams>());
        assert!(schedule.exists::<LimitOrderCreateFeeParams>());
        assert!(schedule.exists::<AssetCreateFeeParams>());
        assert!(schedule.exists::<AssetSettleCancelFeeParams>());
        assert!(schedule.exists::<LimitOrderUpdateFeeParams>());
        assert_eq!(
            schedule.get::<LimitOrderCreateFeeParams>().unwrap().fee,
            500_000
        );
        assert_eq!(
            schedule.get::<AssetCreateFeeParams>().unwrap().symbol3,
            50_000_000_000
        );
        // The set is ordered by tag.
        let tags: Vec<u64> = schedule.parameters.iter().map(|p| p.tag()).collect();
        let mut sorted = tags.clone();
        sorted.sort();
        assert_eq!(tags, sorted);
        assert_eq!(tags[0], 0);
        assert_eq!(tags[tags.len() - 1], 77);
    }

    #[test]
    fn the_set_keeps_one_value_per_tag() {
        // The C++ flat_set orders a static_variant by tag only, so a second
        // value of the same alternative is a duplicate.
        let mut schedule = FeeSchedule::get_default();
        schedule
            .parameters
            .insert(FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams {
                fee: 1,
            }));
        assert_eq!(schedule.parameters.len(), 78);
        assert_eq!(
            schedule.get::<LimitOrderCreateFeeParams>().unwrap().fee,
            500_000
        );
        // But two values with the same tag are not equal.
        assert_ne!(
            FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: 1 }),
            FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: 2 })
        );
    }

    #[test]
    fn zero_all_fees_clears_everything() {
        let mut schedule = FeeSchedule::get_default();
        schedule.zero_all_fees();
        assert_eq!(schedule.scale, 0);
        assert_eq!(schedule.parameters.len(), 78);
        for parameter in &schedule.parameters {
            match parameter {
                FeeParameters::LimitOrderCreate(value) => assert_eq!(value.fee, 0),
                FeeParameters::AssetCreate(value) => {
                    assert_eq!(value.symbol3, 0);
                    assert_eq!(value.price_per_kbyte, 0);
                }
                FeeParameters::AssetUpdateBitasset(value) => assert_eq!(value.fee, 0),
                _ => {}
            }
        }
        assert_eq!(schedule.get::<LimitOrderUpdateFeeParams>().unwrap().fee, 0);
        // Every field of every alternative is zero (and every alternative is
        // present, round-trips and has its tag).
        check_all_fee_alternatives(&FeeSchedule::get_default());
    }

    #[test]
    fn missing_parameters_use_the_helper_fallbacks() {
        use crate::asset::market::BidCollateralOperation;

        let mut schedule = FeeSchedule::get_default();
        schedule.parameters.remove(&FeeParameters::BidCollateral(
            BidCollateralFeeParams::default(),
        ));
        let op = BidCollateralOperation::default();
        // The call order update default fee is the fallback.
        let fee = schedule.calculate_fee(&op).unwrap();
        assert_eq!(fee, asset(2_000_000, 0));

        // A customized call order fee is what the fallback sees.
        schedule.parameters.remove(&FeeParameters::CallOrderUpdate(
            CallOrderUpdateFeeParams::default(),
        ));
        schedule
            .parameters
            .insert(FeeParameters::CallOrderUpdate(CallOrderUpdateFeeParams {
                fee: 7,
            }));
        let fee = schedule.calculate_fee(&op).unwrap();
        assert_eq!(fee, asset(7, 0));

        // The same for the update issuer and claim pool helpers.
        let mut schedule = FeeSchedule::get_default();
        schedule
            .parameters
            .remove(&FeeParameters::AssetUpdateIssuer(
                AssetUpdateIssuerFeeParams::default(),
            ));
        schedule
            .parameters
            .remove(&FeeParameters::AssetUpdate(AssetUpdateFeeParams::default()));
        schedule
            .parameters
            .insert(FeeParameters::AssetUpdate(AssetUpdateFeeParams {
                fee: 9,
                price_per_kbyte: 0,
            }));
        let op = crate::asset::asset_ops::AssetUpdateIssuerOperation::default();
        assert_eq!(schedule.calculate_fee(&op).unwrap(), asset(9, 0));

        let mut schedule = FeeSchedule::get_default();
        schedule.parameters.remove(&FeeParameters::AssetClaimPool(
            AssetClaimPoolFeeParams::default(),
        ));
        schedule.parameters.remove(&FeeParameters::AssetFundFeePool(
            AssetFundFeePoolFeeParams::default(),
        ));
        schedule
            .parameters
            .insert(FeeParameters::AssetFundFeePool(AssetFundFeePoolFeeParams {
                fee: 11,
            }));
        let op = crate::asset::asset_ops::AssetClaimPoolOperation::default();
        assert_eq!(schedule.calculate_fee(&op).unwrap(), asset(11, 0));
    }

    #[test]
    fn ticket_fees_ignore_the_schedule() {
        // fee_helper<ticket_create_operation> always returns the default
        // parameter, even when the schedule has another value.
        let mut schedule = FeeSchedule::get_default();
        schedule
            .parameters
            .insert(FeeParameters::TicketCreate(TicketCreateFeeParams { fee: 1 }));
        let op = TicketCreateOperation::default();
        assert_eq!(schedule.calculate_fee(&op).unwrap(), asset(5_000_000, 0));

        schedule
            .parameters
            .insert(FeeParameters::TicketUpdate(TicketUpdateFeeParams { fee: 1 }));
        let op = TicketUpdateOperation::default();
        assert_eq!(schedule.calculate_fee(&op).unwrap(), asset(5_000_000, 0));
    }

    #[test]
    fn htlc_create_takes_the_transfer_fee_per_kb() {
        let schedule = FeeSchedule::get_default();
        let op = HtlcCreateOperation::default();
        let fee = schedule.calculate_fee(&op).unwrap();
        // The transfer parameter's price_per_kbyte is 10 * precision, but
        // the default operation has no memo and a zero claim period.
        assert_eq!(fee, asset(100_000, 0));

        // A large memo pays the transfer price per kbyte.
        let mut with_memo = HtlcCreateOperation::default();
        with_memo.extensions.value.memo = Some(crate::ops::memo::MemoData::default());
        let memo_size =
            crate::core::base::pack_size_of(&with_memo.extensions.value.memo).unwrap();
        let expected =
            100_000 + (memo_size as u128 * 1_000_000 / 1024) as i64;
        assert_eq!(
            schedule.calculate_fee(&with_memo).unwrap(),
            asset(expected, 0)
        );
    }

    #[test]
    fn asset_create_uses_the_sub_asset_fee() {
        let schedule = FeeSchedule::get_default();
        let mut op = AssetCreateOperation::default();
        op.symbol = "ABC.DEF".to_string();
        // account_transfer exists, so the sub-asset creation fee is its fee.
        assert_eq!(schedule.calculate_fee(&op).unwrap(), asset(50_000_000, 0));

        let mut without = schedule.clone();
        without.parameters.remove(&FeeParameters::AccountTransfer(
            AccountTransferFeeParams::default(),
        ));
        // Without the account transfer parameter, the symbol size decides.
        assert_eq!(without.calculate_fee(&op).unwrap(), asset(500_000_000, 0));

        op.symbol = "ABC".to_string();
        assert_eq!(schedule.calculate_fee(&op).unwrap(), asset(50_000_000_000, 0));
    }

    #[test]
    fn fee_parameter_serialization_is_exact() {
        let parameter = FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: 5 });
        let bytes = {
            let mut out = Vec::new();
            parameter.pack(&mut out, 100).unwrap();
            out
        };
        let mut expected = vec![1u8]; // tag
        expected.extend_from_slice(&5u64.to_le_bytes());
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<FeeParameters>(&bytes).unwrap(), parameter);

        let variant = parameter.to_variant(200).unwrap();
        let array = variant.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 1);
        assert_eq!(
            array[1]
                .get_object()
                .unwrap()
                .index("fee")
                .unwrap()
                .as_uint64()
                .unwrap(),
            5
        );
        assert_eq!(
            FeeParameters::from_variant(&variant, 200).unwrap(),
            parameter
        );

        assert!(matches!(
            unpack::<FeeParameters>(&[99u8]),
            Err(PackError::UnknownWhich(99))
        ));
        assert!(matches!(
            FeeParameters::from_variant(
                &Variant::Array(vec![Variant::Uint64(99), Variant::Null]),
                200
            ),
            Err(VariantError::IndexOutOfBounds { index: 99, .. })
        ));
    }

    #[test]
    fn schedule_serialization_is_exact() {
        let mut parameters = BTreeSet::new();
        parameters.insert(FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams {
            fee: 5,
        }));
        let schedule = FeeSchedule {
            parameters,
            scale: 10_000,
        };
        let bytes = pack(&schedule).unwrap();
        let mut expected = vec![1u8]; // one parameter
        expected.push(1); // tag
        expected.extend_from_slice(&5u64.to_le_bytes());
        expected.extend_from_slice(&10_000u32.to_le_bytes());
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<FeeSchedule>(&bytes).unwrap(), schedule);

        let variant = schedule.to_variant(200).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.index("scale").unwrap().as_uint64().unwrap(), 10_000);
        assert_eq!(
            object
                .index("parameters")
                .unwrap()
                .get_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(FeeSchedule::from_variant(&variant, 200).unwrap(), schedule);

        let empty = FeeSchedule {
            parameters: BTreeSet::new(),
            scale: 0,
        };
        assert_eq!(pack(&empty).unwrap(), vec![0, 0, 0, 0, 0]);
        assert_eq!(unpack::<FeeSchedule>(&[0, 0, 0, 0, 0]).unwrap(), empty);

        // A default schedule also round-trips.
        let schedule = FeeSchedule::get_default();
        assert_eq!(
            unpack::<FeeSchedule>(&pack(&schedule).unwrap()).unwrap(),
            schedule
        );
        let variant = schedule.to_variant(200).unwrap();
        assert_eq!(FeeSchedule::from_variant(&variant, 200).unwrap(), schedule);
        assert_eq!(
            schedule.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }

    fn create_op() -> LimitOrderCreateOperation {
        let mut op = LimitOrderCreateOperation::default();
        op.seller = AccountId::new(1).unwrap();
        op.amount_to_sell = asset(10, 1);
        op.min_to_receive = asset(20, 2);
        op
    }

    #[test]
    fn calculate_fee_uses_the_parameter_and_the_scale() {
        let schedule = FeeSchedule::get_default();
        let op = create_op();
        let fee = schedule.calculate_fee(&op).unwrap();
        assert_eq!(fee, asset(500_000, 0));

        let mut scaled = schedule.clone();
        scaled.scale = 5_000;
        assert_eq!(scaled.calculate_fee(&op).unwrap(), asset(250_000, 0));
        scaled.scale = 20_000;
        assert_eq!(scaled.calculate_fee(&op).unwrap(), asset(1_000_000, 0));

        // A missing parameter falls back to the default struct.
        let empty = FeeSchedule {
            parameters: BTreeSet::new(),
            scale: 10_000,
        };
        assert_eq!(empty.calculate_fee(&op).unwrap(), asset(500_000, 0));

        // Scaling past the maximum supply is rejected.
        let mut huge = FeeSchedule::get_default();
        huge.scale = u32::MAX;
        let mut create = crate::asset::asset_ops::AssetCreateOperation::default();
        create.symbol = "ABC".to_string();
        assert!(huge.calculate_fee(&create).is_err());
    }

    #[test]
    fn calculate_fee_with_core_exchange_rate_rounds_up() {
        let schedule = FeeSchedule::get_default();
        let op = create_op();
        let rate = Price::new(asset(3, 0), asset(10, 0));
        let fee = schedule
            .calculate_fee_with_core_exchange_rate(&op, &rate)
            .unwrap();
        // ceil(500000 * 10 / 3)
        assert_eq!(fee.amount.get(), (500_000u128 * 10).div_ceil(3) as i64);
    }

    #[test]
    fn set_fee_updates_the_operation() {
        let schedule = FeeSchedule::get_default();
        let mut op = create_op();
        let rate = Price::new(asset(1, 0), asset(1, 0));
        let fee = schedule.set_fee(&mut op, &rate).unwrap();
        assert_eq!(fee, asset(500_000, 0));
        assert_eq!(op.fee, fee);

        // A rate that changes the fee: each pass sets the operation's fee and
        // recalculates; here the fee shrinks, so the first pass stabilizes.
        let mut op = create_op();
        let rate = Price::new(asset(3, 0), asset(2, 0));
        let fee = schedule.set_fee(&mut op, &rate).unwrap();
        assert_eq!(fee, asset(333_334, 0));
        assert_eq!(op.fee, fee);

        // The same loop for a call order update.
        let mut op = CallOrderUpdateOperation::default();
        let rate = Price::new(asset(3, 0), asset(2, 0));
        let fee = schedule.set_fee(&mut op, &rate).unwrap();
        assert_eq!(fee, asset(1_333_334, 0));
        assert_eq!(op.fee, fee);
    }

    #[test]
    fn set_fee_updates_every_operation() {
        let schedule = FeeSchedule::get_default();
        let rate = Price::new(asset(1, 0), asset(1, 0));
        for mut op in Operation::all_variants() {
            let fee = schedule.set_fee_operation(&mut op, &rate).unwrap();
            assert_eq!(current_fee(&op), fee, "{}", op.variant_name());
            assert_eq!(
                fee,
                schedule.calculate_fee_operation(&op).unwrap(),
                "{}",
                op.variant_name()
            );
        }
    }

    #[test]
    fn calculate_fee_of_every_operation_matches_the_cpp_defaults() {
        let schedule = FeeSchedule::get_default();
        // The C++ fee of each default operation under the default schedule,
        // by operation tag: the fee parameter for a plain operation, and the
        // ported formula for the ones with data or size dependent fees.
        let expected: Vec<i64> = vec![
            2_000_000,   // 0 transfer
            500_000,     // 1 limit_order_create
            0,           // 2 limit_order_cancel
            2_000_000,   // 3 call_order_update
            0,           // 4 fill_order (virtual)
            506_738,     // 5 account_create (basic + data)
            2_000_000,   // 6 account_update
            300_000,     // 7 account_whitelist
            200_000_000, // 8 account_upgrade (annual)
            50_000_000,  // 9 account_transfer
            500_000_000, // 10 asset_create (long symbol)
            50_000_000,  // 11 asset_update
            50_000_000,  // 12 asset_update_bitasset
            50_000_000,  // 13 asset_update_feed_producers
            2_000_097,   // 14 asset_issue (memo data)
            2_000_000,   // 15 asset_reserve
            100_000,     // 16 asset_fund_fee_pool
            10_000_000,  // 17 asset_settle
            50_000_000,  // 18 asset_global_settle
            100_000,     // 19 asset_publish_feed
            500_000_000, // 20 witness_create
            2_000_000,   // 21 witness_update
            2_000_000,   // 22 proposal_create
            2_000_000,   // 23 proposal_update
            100_000,     // 24 proposal_delete
            100_000,     // 25 withdraw_permission_create
            100_000,     // 26 withdraw_permission_update
            2_000_000,   // 27 withdraw_permission_claim
            0,           // 28 withdraw_permission_delete
            500_000_000, // 29 committee_member_create
            2_000_000,   // 30 committee_member_update
            100_000,     // 31 committee_member_update_global_parameters
            100_000,     // 32 vesting_balance_create
            2_000_000,   // 33 vesting_balance_withdraw
            500_000_000, // 34 worker_create
            100_000,     // 35 custom
            0,           // 36 assert (no predicates)
            0,           // 37 balance_claim (virtual)
            2_000_000,   // 38 override_transfer
            500_000,     // 39 transfer_to_blind
            500_000,     // 40 blind_transfer
            500_000,     // 41 transfer_from_blind
            0,           // 42 asset_settle_cancel (virtual)
            2_000_000,   // 43 asset_claim_fees
            0,           // 44 fba_distribute (virtual)
            2_000_000,   // 45 bid_collateral
            0,           // 46 execute_bid (virtual)
            2_000_000,   // 47 asset_claim_pool
            2_000_000,   // 48 asset_update_issuer
            100_000,     // 49 htlc_create (no claim period)
            100_000,     // 50 htlc_redeem (no preimage)
            0,           // 51 htlc_redeemed (virtual)
            100_000,     // 52 htlc_extend (no days)
            0,           // 53 htlc_refund (virtual)
            180_000,     // 54 custom_authority_create
            110_000,     // 55 custom_authority_update
            100_000,     // 56 custom_authority_delete
            5_000_000,   // 57 ticket_create
            5_000_000,   // 58 ticket_update
            5_000_000,   // 59 liquidity_pool_create
            0,           // 60 liquidity_pool_delete
            10_000,      // 61 liquidity_pool_deposit
            500_000,     // 62 liquidity_pool_withdraw
            100_000,     // 63 liquidity_pool_exchange
            100_000,     // 64 samet_fund_create
            0,           // 65 samet_fund_delete
            100_000,     // 66 samet_fund_update
            100_000,     // 67 samet_fund_borrow
            100_000,     // 68 samet_fund_repay
            104_199,     // 69 credit_offer_create (data fee)
            0,           // 70 credit_offer_delete
            101_953,     // 71 credit_offer_update (data fee)
            100_000,     // 72 credit_offer_accept
            100_000,     // 73 credit_deal_repay
            0,           // 74 credit_deal_expired (virtual)
            100_000,     // 75 liquidity_pool_update
            100_000,     // 76 credit_deal_update
            37_500,      // 77 limit_order_update (3P/8)
        ];
        let actual: Vec<i64> = Operation::all_variants()
            .iter()
            .map(|op| {
                schedule
                    .calculate_fee_operation(op)
                    .unwrap()
                    .amount
                    .get()
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn unknown_tags_are_rejected() {
        assert!(matches!(
            unpack::<FeeParameters>(&[78u8]),
            Err(PackError::UnknownWhich(78))
        ));
        assert!(matches!(
            unpack::<FeeParameters>(&[0x80, 0x01]),
            Err(PackError::UnknownWhich(128))
        ));
        assert!(matches!(
            FeeParameters::from_variant(
                &Variant::Array(vec![Variant::Int64(78), Variant::Null]),
                200
            ),
            Err(VariantError::IndexOutOfBounds { index: 78, len: 78 })
        ));
    }
}
