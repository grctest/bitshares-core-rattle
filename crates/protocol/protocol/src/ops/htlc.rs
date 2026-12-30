//! HTLC operations, ported from
//! `libraries/protocol/include/graphene/protocol/htlc.hpp` and
//! `libraries/protocol/htlc.cpp`.
//!
//! The fee arithmetic keeps the C++ integer widths: `days` is computed from a
//! `uint32_t`, and the redeem/extend sums are `uint64_t` arithmetic converted
//! to `share_type` at the end. Where the C++ would wrap, the port wraps too.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::{AccountId, HtlcId};

use crate::ops::common::{
    Asset, CharVector, Extension, Extensions, ShareType, assert_with, calculate_data_fee,
    pack_size_of, safe_error,
};
use crate::ops::memo::MemoData;

/// Number of seconds in a day, as in `htlc.cpp`.
pub const SECONDS_PER_DAY: u32 = 60 * 60 * 24;

crate::impl_hash_type!(Ripemd160Value, 20);
crate::impl_hash_type!(Sha1Value, 20);
crate::impl_hash_type!(Sha256Value, 32);
crate::impl_hash_type!(Hash160Value, 20);

// `htlc_hash`, a `static_variant` of the four hash types. (the macro generates the type)
crate::impl_static_variant!(HtlcHash, Ripemd160 {
    Ripemd160 => 0 => Ripemd160Value,
    Sha1 => 1 => Sha1Value,
    Sha256 => 2 => Sha256Value,
    Hash160 => 3 => Hash160Value,
});

/// `htlc_create_operation::additional_options_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtlcAdditionalOptions {
    pub memo: Option<MemoData>,
}

crate::extension_value!(HtlcAdditionalOptions, 0 => memo);

/// `htlc_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HtlcCreateFeeParams {
    pub fee: u64,
    pub fee_per_day: u64,
}

impl Default for HtlcCreateFeeParams {
    fn default() -> Self {
        HtlcCreateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
            fee_per_day: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `htlc_redeem_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HtlcRedeemFeeParams {
    pub fee: u64,
    pub fee_per_kb: u64,
}

impl Default for HtlcRedeemFeeParams {
    fn default() -> Self {
        HtlcRedeemFeeParams {
            fee: BLOCKCHAIN_PRECISION,
            fee_per_kb: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `htlc_redeemed_operation::fee_params_t` (a virtual operation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtlcRedeemedFeeParams {}

/// `htlc_extend_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HtlcExtendFeeParams {
    pub fee: u64,
    pub fee_per_day: u64,
}

impl Default for HtlcExtendFeeParams {
    fn default() -> Self {
        HtlcExtendFeeParams {
            fee: BLOCKCHAIN_PRECISION,
            fee_per_day: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `htlc_refund_operation::fee_params_t` (a virtual operation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtlcRefundFeeParams {}

/// `htlc_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtlcCreateOperation {
    pub fee: Asset,
    pub from: AccountId,
    pub to: AccountId,
    pub amount: Asset,
    /// The typed hash of the preimage.
    pub preimage_hash: HtlcHash,
    pub preimage_size: u16,
    /// When the funds return to the source if not claimed.
    pub claim_period_seconds: u32,
    pub extensions: Extension<HtlcAdditionalOptions>,
}

crate::impl_op_codec!(HtlcCreateOperation {
    fee,
    from,
    to,
    amount,
    preimage_hash,
    preimage_size,
    claim_period_seconds,
    extensions,
});

impl HtlcCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.from
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee amount should not be negative")?;
        assert_with(
            self.amount.amount > 0,
            "HTLC amount should be greater than zero",
        )?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t, fee_per_kb)`.
    ///
    /// `(claim_period_seconds + 86399)` is `uint32_t` arithmetic in the C++,
    /// so it wraps; mirror that.
    pub fn calculate_fee(
        &self,
        params: &HtlcCreateFeeParams,
        fee_per_kb: u32,
    ) -> Result<ShareType, Exception> {
        let days =
            (self.claim_period_seconds.wrapping_add(SECONDS_PER_DAY - 1) / SECONDS_PER_DAY) as u64;
        let mut total = Safe::new(params.fee as i64);
        let per_day = Safe::new(params.fee_per_day as i64)
            .checked_mul(Safe::new(days as i64))
            .map_err(safe_error)?;
        total = total.checked_add(per_day).map_err(safe_error)?;
        if self.extensions.value.memo.is_some() {
            // The C++ packs the optional itself, so the presence byte counts.
            let data_fee = calculate_data_fee(
                pack_size_of(&self.extensions.value.memo)?,
                fee_per_kb as u64,
            )?;
            total = total
                .checked_add(Safe::new(data_fee as i64))
                .map_err(safe_error)?;
        }
        Ok(total)
    }
}

/// `htlc_redeem_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtlcRedeemOperation {
    pub fee: Asset,
    pub htlc_id: HtlcId,
    pub redeemer: AccountId,
    pub preimage: CharVector,
    pub extensions: Extensions,
}

crate::impl_op_codec!(HtlcRedeemOperation {
    fee,
    htlc_id,
    redeemer,
    preimage,
    extensions,
});

impl HtlcRedeemOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.redeemer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee amount should not be negative")?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &HtlcRedeemFeeParams) -> Result<ShareType, Exception> {
        let kb = (self.preimage.len() as u64 + 1023) / 1024;
        let product = kb.wrapping_mul(params.fee_per_kb);
        assert_with(
            kb == 0 || product / kb == params.fee_per_kb,
            "Fee calculation overflow",
        )?;
        // The C++ adds two uint64_t and converts to share_type.
        Ok(Safe::new(params.fee.wrapping_add(product) as i64))
    }
}

/// `htlc_redeemed_operation`: a virtual operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtlcRedeemedOperation {
    pub fee: Asset,
    pub htlc_id: HtlcId,
    pub from: AccountId,
    pub to: AccountId,
    pub redeemer: AccountId,
    pub amount: Asset,
    pub htlc_preimage_hash: HtlcHash,
    pub htlc_preimage_size: u16,
    pub preimage: CharVector,
}

crate::impl_op_codec!(HtlcRedeemedOperation {
    fee,
    htlc_id,
    from,
    to,
    redeemer,
    amount,
    htlc_preimage_hash,
    htlc_preimage_size,
    preimage,
});

impl HtlcRedeemedOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.to
    }

    /// `validate()`: virtual operations can not be validated.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(crate::ops::common::assert_exception("virtual operation"))
    }

    /// `calculate_fee()`: zero.
    pub fn calculate_fee(&self, _params: &HtlcRedeemedFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

/// `htlc_extend_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtlcExtendOperation {
    pub fee: Asset,
    pub htlc_id: HtlcId,
    pub update_issuer: AccountId,
    pub seconds_to_add: u32,
    pub extensions: Extensions,
}

crate::impl_op_codec!(HtlcExtendOperation {
    fee,
    htlc_id,
    update_issuer,
    seconds_to_add,
    extensions,
});

impl HtlcExtendOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.update_issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee amount should not be negative")?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &HtlcExtendFeeParams) -> Result<ShareType, Exception> {
        let days = self.seconds_to_add.wrapping_add(SECONDS_PER_DAY - 1) / SECONDS_PER_DAY;
        let per_day_fee = params.fee_per_day.wrapping_mul(days as u64);
        assert_with(
            days == 0 || per_day_fee / days as u64 == params.fee_per_day,
            "Fee calculation overflow",
        )?;
        Ok(Safe::new(params.fee.wrapping_add(per_day_fee) as i64))
    }
}

/// `htlc_refund_operation`: a virtual operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtlcRefundOperation {
    pub fee: Asset,
    pub htlc_id: HtlcId,
    pub to: AccountId,
    pub original_htlc_recipient: AccountId,
    pub htlc_amount: Asset,
    pub htlc_preimage_hash: HtlcHash,
    pub htlc_preimage_size: u16,
}

crate::impl_op_codec!(HtlcRefundOperation {
    fee,
    htlc_id,
    to,
    original_htlc_recipient,
    htlc_amount,
    htlc_preimage_hash,
    htlc_preimage_size,
});

impl HtlcRefundOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.to
    }

    /// `htlc_from()`.
    pub fn htlc_from(&self) -> AccountId {
        self.to
    }

    /// `htlc_to()`.
    pub fn htlc_to(&self) -> AccountId {
        self.original_htlc_recipient
    }

    /// `validate()`: virtual operations can not be validated.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(crate::ops::common::assert_exception("virtual operation"))
    }

    /// `calculate_fee()`: zero.
    pub fn calculate_fee(&self, _params: &HtlcRefundFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

crate::impl_operation_auth!(
    HtlcCreateOperation,
    HtlcRedeemOperation,
    HtlcRedeemedOperation,
    HtlcExtendOperation,
    HtlcRefundOperation,
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::AssetId;

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn hash() -> HtlcHash {
        HtlcHash::Sha256(Sha256Value([3; 32]))
    }

    #[test]
    fn hash_variant_wire_and_variant() {
        let value = hash();
        let bytes = pack(&value).unwrap();
        assert_eq!(bytes[0], 2);
        assert_eq!(&bytes[1..], &[3; 32]);
        assert_eq!(unpack::<HtlcHash>(&bytes).unwrap(), value);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = value.to_variant(20).unwrap();
        assert_eq!(HtlcHash::from_variant(&variant, 20).unwrap(), value);
        assert_eq!(HtlcHash::default(), HtlcHash::Ripemd160(Ripemd160Value::default()));
    }

    #[test]
    fn create_validation_fee_and_days() {
        let mut op = HtlcCreateOperation {
            from: account(1),
            amount: asset(1),
            preimage_size: 32,
            claim_period_seconds: SECONDS_PER_DAY,
            ..HtlcCreateOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(1));
        let params = HtlcCreateFeeParams::default();
        assert_eq!(
            op.calculate_fee(&params, 0).unwrap().get(),
            2 * 100_000
        );
        // A partial day rounds up.
        op.claim_period_seconds = 1;
        assert_eq!(
            op.calculate_fee(&params, 0).unwrap().get(),
            2 * 100_000
        );
        op.claim_period_seconds = SECONDS_PER_DAY + 1;
        assert_eq!(
            op.calculate_fee(&params, 0).unwrap().get(),
            3 * 100_000
        );

        // With a memo, the data fee is added.
        op.claim_period_seconds = SECONDS_PER_DAY;
        op.extensions.value.memo = Some(MemoData {
            nonce: 2,
            message: CharVector::from_bytes(vec![0; 4]),
            ..MemoData::default()
        });
        let memo_size =
            fc_io::raw::pack_size(&op.extensions.value.memo).unwrap() as u64;
        assert_eq!(
            op.calculate_fee(&params, 1024).unwrap().get(),
            (2 * 100_000 + memo_size * 1024 / 1024) as i64
        );

        op.amount = asset(0);
        assert!(op.validate().is_err());
        op.amount = asset(1);
        op.fee = asset(-1);
        assert!(op.validate().is_err());
    }

    #[test]
    fn create_wire_and_variant_round_trip() {
        let op = HtlcCreateOperation {
            fee: asset(1),
            from: account(1),
            to: account(2),
            amount: asset(3),
            preimage_hash: hash(),
            preimage_size: 4,
            claim_period_seconds: 5,
            ..HtlcCreateOperation::default()
        };
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<HtlcCreateOperation>(&bytes).unwrap(), op);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = op.to_variant(20).unwrap();
        assert_eq!(HtlcCreateOperation::from_variant(&variant, 20).unwrap(), op);
    }

    #[test]
    fn redeem_fee_rounds_up_per_kb() {
        let mut op = HtlcRedeemOperation {
            redeemer: account(2),
            preimage: CharVector::from_bytes(vec![0; 1]),
            ..HtlcRedeemOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(2));
        let params = HtlcRedeemFeeParams::default();
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 2 * 100_000);
        op.preimage = CharVector::from_bytes(vec![0; 1025]);
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 3 * 100_000);
        op.fee = asset(-1);
        assert!(op.validate().is_err());
    }

    #[test]
    fn extend_fee_uses_days() {
        let mut op = HtlcExtendOperation {
            update_issuer: account(3),
            seconds_to_add: 1,
            ..HtlcExtendOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(3));
        let params = HtlcExtendFeeParams::default();
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 2 * 100_000);
        op.seconds_to_add = SECONDS_PER_DAY * 2;
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 3 * 100_000);
        op.fee = asset(-1);
        assert!(op.validate().is_err());
    }

    #[test]
    fn virtual_operations_reject_validation_and_charge_nothing() {
        let redeemed = HtlcRedeemedOperation {
            to: account(4),
            ..HtlcRedeemedOperation::default()
        };
        assert_eq!(redeemed.fee_payer(), account(4));
        assert!(redeemed.validate().is_err());
        assert_eq!(redeemed.calculate_fee(&HtlcRedeemedFeeParams {}).unwrap().get(), 0);

        let refund = HtlcRefundOperation {
            to: account(5),
            original_htlc_recipient: account(6),
            ..HtlcRefundOperation::default()
        };
        assert_eq!(refund.fee_payer(), account(5));
        assert_eq!(refund.htlc_from(), account(5));
        assert_eq!(refund.htlc_to(), account(6));
        assert!(refund.validate().is_err());
        assert_eq!(refund.calculate_fee(&HtlcRefundFeeParams {}).unwrap().get(), 0);

        // The virtual operations still serialize.
        let bytes = pack(&refund).unwrap();
        assert_eq!(unpack::<HtlcRefundOperation>(&bytes).unwrap(), refund);
        let bytes = pack(&redeemed).unwrap();
        assert_eq!(unpack::<HtlcRedeemedOperation>(&bytes).unwrap(), redeemed);
    }

    #[test]
    fn redeem_and_extend_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};
        let redeem = HtlcRedeemOperation {
            fee: asset(1),
            htlc_id: HtlcId::new(2).unwrap(),
            redeemer: account(3),
            preimage: CharVector::from_bytes(vec![4, 5]),
            extensions: Extensions::new(),
        };
        let bytes = pack(&redeem).unwrap();
        assert_eq!(unpack::<HtlcRedeemOperation>(&bytes).unwrap(), redeem);
        let variant = redeem.to_variant(20).unwrap();
        assert_eq!(HtlcRedeemOperation::from_variant(&variant, 20).unwrap(), redeem);

        let extend = HtlcExtendOperation {
            fee: asset(1),
            htlc_id: HtlcId::new(2).unwrap(),
            update_issuer: account(3),
            seconds_to_add: 4,
            extensions: Extensions::new(),
        };
        let bytes = pack(&extend).unwrap();
        assert_eq!(unpack::<HtlcExtendOperation>(&bytes).unwrap(), extend);
        let variant = extend.to_variant(20).unwrap();
        assert_eq!(HtlcExtendOperation::from_variant(&variant, 20).unwrap(), extend);

        assert_eq!(HtlcCreateFeeParams::default().fee_per_day, 100_000);
        assert_eq!(HtlcRedeemFeeParams::default().fee_per_kb, 100_000);
        assert_eq!(HtlcExtendFeeParams::default().fee_per_day, 100_000);
    }
}
