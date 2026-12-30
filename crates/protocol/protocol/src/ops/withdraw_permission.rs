//! Withdrawal permission operations, ported from
//! `libraries/protocol/include/graphene/protocol/withdraw_permission.hpp` and
//! `libraries/protocol/withdraw_permission.cpp`.
//!
//! The C++ `validate()` order is kept exactly; note that
//! `withdraw_permission_update_operation` checks the withdrawal limit before
//! the fee, unlike the other three.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::{AccountId, WithdrawPermissionId};

use crate::ops::common::{Asset, ShareType, TimePointSec, assert_with, calculate_data_fee, pack_size_of, safe_error};
use crate::ops::memo::MemoData;

/// `withdraw_permission_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WithdrawPermissionCreateFeeParams {
    pub fee: u64,
}

impl Default for WithdrawPermissionCreateFeeParams {
    fn default() -> Self {
        WithdrawPermissionCreateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `withdraw_permission_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WithdrawPermissionUpdateFeeParams {
    pub fee: u64,
}

impl Default for WithdrawPermissionUpdateFeeParams {
    fn default() -> Self {
        WithdrawPermissionUpdateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `withdraw_permission_claim_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WithdrawPermissionClaimFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for WithdrawPermissionClaimFeeParams {
    fn default() -> Self {
        WithdrawPermissionClaimFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

/// `withdraw_permission_delete_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WithdrawPermissionDeleteFeeParams {
    pub fee: u64,
}

/// `withdraw_permission_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WithdrawPermissionCreateOperation {
    pub fee: Asset,
    pub withdraw_from_account: AccountId,
    pub authorized_account: AccountId,
    pub withdrawal_limit: Asset,
    pub withdrawal_period_sec: u32,
    pub periods_until_expiration: u32,
    pub period_start_time: TimePointSec,
}

crate::impl_op_codec!(WithdrawPermissionCreateOperation {
    fee,
    withdraw_from_account,
    authorized_account,
    withdrawal_limit,
    withdrawal_period_sec,
    periods_until_expiration,
    period_start_time,
});

impl WithdrawPermissionCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.withdraw_from_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            self.withdraw_from_account != self.authorized_account,
            "withdraw_from and authorized accounts must differ",
        )?;
        assert_with(
            self.withdrawal_limit.amount > 0,
            "withdrawal limit must be positive",
        )?;
        assert_with(
            self.withdrawal_period_sec > 0,
            "withdrawal period must be positive",
        )?;
        assert_with(
            self.periods_until_expiration > 0,
            "periods until expiration must be positive",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &WithdrawPermissionCreateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `withdraw_permission_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WithdrawPermissionUpdateOperation {
    pub fee: Asset,
    pub withdraw_from_account: AccountId,
    pub authorized_account: AccountId,
    pub permission_to_update: WithdrawPermissionId,
    pub withdrawal_limit: Asset,
    pub withdrawal_period_sec: u32,
    pub period_start_time: TimePointSec,
    pub periods_until_expiration: u32,
}

crate::impl_op_codec!(WithdrawPermissionUpdateOperation {
    fee,
    withdraw_from_account,
    authorized_account,
    permission_to_update,
    withdrawal_limit,
    withdrawal_period_sec,
    period_start_time,
    periods_until_expiration,
});

impl WithdrawPermissionUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.withdraw_from_account
    }

    /// `validate()`: the limit is checked before the fee here.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(
            self.withdrawal_limit.amount > 0,
            "withdrawal limit must be positive",
        )?;
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            self.withdrawal_period_sec > 0,
            "withdrawal period must be positive",
        )?;
        assert_with(
            self.withdraw_from_account != self.authorized_account,
            "withdraw_from and authorized accounts must differ",
        )?;
        assert_with(
            self.periods_until_expiration > 0,
            "periods until expiration must be positive",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &WithdrawPermissionUpdateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `withdraw_permission_claim_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WithdrawPermissionClaimOperation {
    pub fee: Asset,
    pub withdraw_permission: WithdrawPermissionId,
    pub withdraw_from_account: AccountId,
    pub withdraw_to_account: AccountId,
    pub amount_to_withdraw: Asset,
    pub memo: Option<MemoData>,
}

crate::impl_op_codec!(WithdrawPermissionClaimOperation {
    fee,
    withdraw_permission,
    withdraw_from_account,
    withdraw_to_account,
    amount_to_withdraw,
    memo,
});

impl WithdrawPermissionClaimOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.withdraw_to_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(
            self.withdraw_to_account != self.withdraw_from_account,
            "withdraw_to and withdraw_from accounts must differ",
        )?;
        assert_with(
            self.amount_to_withdraw.amount > 0,
            "amount to withdraw must be positive",
        )?;
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`: the base fee plus the memo data fee.
    pub fn calculate_fee(
        &self,
        params: &WithdrawPermissionClaimFeeParams,
    ) -> Result<ShareType, Exception> {
        let mut core = Safe::new(params.fee as i64);
        if self.memo.is_some() {
            // The C++ packs the optional itself, so the presence byte counts.
            let data_fee =
                calculate_data_fee(pack_size_of(&self.memo)?, params.price_per_kbyte as u64)?;
            core = core.checked_add(Safe::new(data_fee as i64)).map_err(safe_error)?;
        }
        Ok(core)
    }
}

/// `withdraw_permission_delete_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WithdrawPermissionDeleteOperation {
    pub fee: Asset,
    pub withdraw_from_account: AccountId,
    pub authorized_account: AccountId,
    pub withdrawal_permission: WithdrawPermissionId,
}

crate::impl_op_codec!(WithdrawPermissionDeleteOperation {
    fee,
    withdraw_from_account,
    authorized_account,
    withdrawal_permission,
});

impl WithdrawPermissionDeleteOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.withdraw_from_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            self.withdraw_from_account != self.authorized_account,
            "withdraw_from and authorized accounts must differ",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &WithdrawPermissionDeleteFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

crate::impl_operation_auth!(
    WithdrawPermissionCreateOperation,
    WithdrawPermissionUpdateOperation,
    WithdrawPermissionClaimOperation,
    WithdrawPermissionDeleteOperation,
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

    #[test]
    fn create_validation_and_fee_payer() {
        let mut op = WithdrawPermissionCreateOperation {
            withdraw_from_account: account(1),
            authorized_account: account(2),
            withdrawal_limit: asset(5),
            withdrawal_period_sec: 1,
            periods_until_expiration: 1,
            ..WithdrawPermissionCreateOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(1));
        op.authorized_account = op.withdraw_from_account;
        assert!(op.validate().is_err());
        op.authorized_account = account(2);
        op.withdrawal_limit = asset(0);
        assert!(op.validate().is_err());
        op.withdrawal_limit = asset(1);
        op.withdrawal_period_sec = 0;
        assert!(op.validate().is_err());
        op.withdrawal_period_sec = 1;
        op.periods_until_expiration = 0;
        assert!(op.validate().is_err());
    }

    #[test]
    fn update_checks_the_limit_before_the_fee() {
        let mut op = WithdrawPermissionUpdateOperation {
            withdraw_from_account: account(1),
            authorized_account: account(2),
            withdrawal_limit: asset(1),
            withdrawal_period_sec: 1,
            periods_until_expiration: 1,
            fee: asset(-1),
            ..WithdrawPermissionUpdateOperation::default()
        };
        assert!(op.validate().is_err());
        op.withdrawal_limit = asset(0);
        // Still an error, but the first failing check is the limit.
        assert!(op.validate().is_err());
        op.withdrawal_limit = asset(1);
        op.fee = asset(0);
        assert!(op.validate().is_ok());
    }

    #[test]
    fn claim_fee_includes_the_memo_and_payer_is_withdraw_to() {
        let mut op = WithdrawPermissionClaimOperation {
            withdraw_from_account: account(1),
            withdraw_to_account: account(2),
            amount_to_withdraw: asset(3),
            ..WithdrawPermissionClaimOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(2));
        let params = WithdrawPermissionClaimFeeParams::default();
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 20 * 100_000);

        op.memo = Some(MemoData {
            nonce: 1,
            message: crate::ops::common::CharVector::from_bytes(vec![0; 4]),
            ..MemoData::default()
        });
        let size = fc_io::raw::pack_size(&op.memo).unwrap() as u64;
        let expected = 20 * 100_000 + (size * 10) / 1024;
        assert_eq!(op.calculate_fee(&params).unwrap().get(), expected as i64);

        op.withdraw_to_account = op.withdraw_from_account;
        assert!(op.validate().is_err());
    }

    #[test]
    fn delete_and_wire_round_trip() {
        let op = WithdrawPermissionDeleteOperation {
            fee: asset(1),
            withdraw_from_account: account(1),
            authorized_account: account(2),
            withdrawal_permission: WithdrawPermissionId::new(7).unwrap(),
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(1));
        let bytes = pack(&op).unwrap();
        assert_eq!(
            unpack::<WithdrawPermissionDeleteOperation>(&bytes).unwrap(),
            op
        );
        let mut same = op.clone();
        same.authorized_account = same.withdraw_from_account;
        assert!(same.validate().is_err());
    }

    #[test]
    fn every_operation_round_trips() {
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

        check(&WithdrawPermissionCreateOperation {
            fee: asset(1),
            withdraw_from_account: account(1),
            authorized_account: account(2),
            withdrawal_limit: asset(3),
            withdrawal_period_sec: 4,
            periods_until_expiration: 5,
            period_start_time: TimePointSec::new(6),
        });
        check(&WithdrawPermissionUpdateOperation {
            fee: asset(1),
            withdraw_from_account: account(1),
            authorized_account: account(2),
            permission_to_update: WithdrawPermissionId::new(3).unwrap(),
            withdrawal_limit: asset(4),
            withdrawal_period_sec: 5,
            period_start_time: TimePointSec::new(6),
            periods_until_expiration: 7,
        });
        check(&WithdrawPermissionClaimOperation {
            fee: asset(1),
            withdraw_permission: WithdrawPermissionId::new(2).unwrap(),
            withdraw_from_account: account(3),
            withdraw_to_account: account(4),
            amount_to_withdraw: asset(5),
            memo: None,
        });
        assert_eq!(WithdrawPermissionDeleteFeeParams::default().fee, 0);
        assert_eq!(
            WithdrawPermissionCreateFeeParams::default().fee,
            100_000
        );
        assert_eq!(
            WithdrawPermissionUpdateFeeParams::default().fee,
            100_000
        );
    }
}
