//! SameT fund operations, ported from
//! `libraries/protocol/include/graphene/protocol/samet_fund.hpp` and
//! `libraries/protocol/samet_fund.cpp`.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::{AccountId, AssetId, SametFundId};

use crate::ops::common::{Asset, Extensions, ShareType, assert_with};

/// `samet_fund_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SametFundCreateFeeParams {
    pub fee: u64,
}

impl Default for SametFundCreateFeeParams {
    fn default() -> Self {
        SametFundCreateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `samet_fund_delete_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SametFundDeleteFeeParams {
    pub fee: u64,
}

/// `samet_fund_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SametFundUpdateFeeParams {
    pub fee: u64,
}

impl Default for SametFundUpdateFeeParams {
    fn default() -> Self {
        SametFundUpdateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `samet_fund_borrow_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SametFundBorrowFeeParams {
    pub fee: u64,
}

impl Default for SametFundBorrowFeeParams {
    fn default() -> Self {
        SametFundBorrowFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `samet_fund_repay_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SametFundRepayFeeParams {
    pub fee: u64,
}

impl Default for SametFundRepayFeeParams {
    fn default() -> Self {
        SametFundRepayFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `samet_fund_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SametFundCreateOperation {
    pub fee: Asset,
    pub owner_account: AccountId,
    pub asset_type: AssetId,
    pub balance: ShareType,
    pub fee_rate: u32,
    pub extensions: Extensions,
}

crate::impl_op_codec!(SametFundCreateOperation {
    fee,
    owner_account,
    asset_type,
    balance: share,
    fee_rate,
    extensions,
});

impl SametFundCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(self.balance > 0, "Balance should be positive")?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &SametFundCreateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `samet_fund_delete_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SametFundDeleteOperation {
    pub fee: Asset,
    pub owner_account: AccountId,
    pub fund_id: SametFundId,
    pub extensions: Extensions,
}

crate::impl_op_codec!(SametFundDeleteOperation {
    fee,
    owner_account,
    fund_id,
    extensions,
});

impl SametFundDeleteOperation {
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

/// `samet_fund_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SametFundUpdateOperation {
    pub fee: Asset,
    pub owner_account: AccountId,
    pub fund_id: SametFundId,
    pub delta_amount: Option<Asset>,
    pub new_fee_rate: Option<u32>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(SametFundUpdateOperation {
    fee,
    owner_account,
    fund_id,
    delta_amount,
    new_fee_rate,
    extensions,
});

impl SametFundUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.delta_amount.is_some() || self.new_fee_rate.is_some(),
            "Should change something",
        )?;
        if let Some(delta_amount) = &self.delta_amount {
            assert_with(delta_amount.amount != 0, "Delta amount should not be zero")?;
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &SametFundUpdateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `samet_fund_borrow_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SametFundBorrowOperation {
    pub fee: Asset,
    pub borrower: AccountId,
    pub fund_id: SametFundId,
    pub borrow_amount: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(SametFundBorrowOperation {
    fee,
    borrower,
    fund_id,
    borrow_amount,
    extensions,
});

impl SametFundBorrowOperation {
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
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &SametFundBorrowFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `samet_fund_repay_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SametFundRepayOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub fund_id: SametFundId,
    pub repay_amount: Asset,
    pub fund_fee: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(SametFundRepayOperation {
    fee,
    account,
    fund_id,
    repay_amount,
    fund_fee,
    extensions,
});

impl SametFundRepayOperation {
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
        assert_with(self.fund_fee.amount >= 0, "Fund fee should not be negative")?;
        assert_with(
            self.repay_amount.asset_id == self.fund_fee.asset_id,
            "Asset type of repay amount and fund fee should be the same",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &SametFundRepayFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

crate::impl_operation_auth!(
    SametFundCreateOperation,
    SametFundDeleteOperation,
    SametFundUpdateOperation,
    SametFundBorrowOperation,
    SametFundRepayOperation,
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, AssetId::new(id).unwrap())
    }

    #[test]
    fn create_validation_and_wire() {
        let mut op = SametFundCreateOperation {
            balance: Safe::new(1),
            ..SametFundCreateOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), AccountId::default());
        op.balance = Safe::new(0);
        assert!(op.validate().is_err());
        op.balance = Safe::new(1);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = Asset::default();

        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<SametFundCreateOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn update_requires_a_change_and_nonzero_delta() {
        let mut op = SametFundUpdateOperation::default();
        assert!(op.validate().is_err());
        op.new_fee_rate = Some(1);
        assert!(op.validate().is_ok());
        op.delta_amount = Some(Asset::default());
        assert!(op.validate().is_err());
        op.delta_amount = Some(asset(1, 0));
        assert!(op.validate().is_ok());
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn borrow_and_repay_validation() {
        let mut borrow = SametFundBorrowOperation::default();
        assert!(borrow.validate().is_err());
        borrow.borrow_amount = asset(1, 1);
        assert!(borrow.validate().is_ok());
        assert_eq!(borrow.fee_payer(), AccountId::default());
        borrow.fee = asset(-1, 0);
        assert!(borrow.validate().is_err());

        let mut repay = SametFundRepayOperation {
            repay_amount: asset(1, 1),
            fund_fee: asset(1, 1),
            ..SametFundRepayOperation::default()
        };
        assert!(repay.validate().is_ok());
        repay.fund_fee = asset(1, 2);
        assert!(repay.validate().is_err());
        repay.fund_fee = asset(-1, 1);
        assert!(repay.validate().is_err());
        repay.fund_fee = asset(1, 1);
        repay.repay_amount = asset(0, 1);
        assert!(repay.validate().is_err());
    }

    #[test]
    fn delete_is_always_valid_and_round_trips() {
        let op = SametFundDeleteOperation::default();
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), AccountId::default());
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<SametFundDeleteOperation>(&bytes).unwrap(), op);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = op.to_variant(20).unwrap();
        assert_eq!(SametFundDeleteOperation::from_variant(&variant, 20).unwrap(), op);
    }

    #[test]
    fn borrow_and_repay_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};
        let borrow = SametFundBorrowOperation {
            borrow_amount: asset(1, 2),
            ..SametFundBorrowOperation::default()
        };
        let bytes = pack(&borrow).unwrap();
        assert_eq!(unpack::<SametFundBorrowOperation>(&bytes).unwrap(), borrow);
        let variant = borrow.to_variant(20).unwrap();
        assert_eq!(
            SametFundBorrowOperation::from_variant(&variant, 20).unwrap(),
            borrow
        );

        let repay = SametFundRepayOperation {
            repay_amount: asset(1, 2),
            fund_fee: asset(3, 2),
            ..SametFundRepayOperation::default()
        };
        let bytes = pack(&repay).unwrap();
        assert_eq!(unpack::<SametFundRepayOperation>(&bytes).unwrap(), repay);
        let variant = repay.to_variant(20).unwrap();
        assert_eq!(
            SametFundRepayOperation::from_variant(&variant, 20).unwrap(),
            repay
        );
        assert_eq!(SametFundBorrowFeeParams::default().fee, 100_000);
        assert_eq!(SametFundRepayFeeParams::default().fee, 100_000);
        assert_eq!(SametFundDeleteFeeParams::default().fee, 0);
    }
}
