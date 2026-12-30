//! Liquidity pool operations, ported from
//! `libraries/protocol/include/graphene/protocol/liquidity_pool.hpp` and
//! `libraries/protocol/liquidity_pool.cpp`.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::{BLOCKCHAIN_PRECISION, HUNDRED_PERCENT};
use crate::types::ids::{AccountId, AssetId, LiquidityPoolId};

use crate::ops::common::{Asset, Extensions, ShareType, assert_with};

/// `GRAPHENE_100_PERCENT`.
const ONE_HUNDRED_PERCENT: u16 = HUNDRED_PERCENT as u16;

/// `liquidity_pool_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidityPoolCreateFeeParams {
    pub fee: u64,
}

impl Default for LiquidityPoolCreateFeeParams {
    fn default() -> Self {
        LiquidityPoolCreateFeeParams {
            fee: 50 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `liquidity_pool_delete_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolDeleteFeeParams {
    pub fee: u64,
}

/// `liquidity_pool_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidityPoolUpdateFeeParams {
    pub fee: u64,
}

impl Default for LiquidityPoolUpdateFeeParams {
    fn default() -> Self {
        LiquidityPoolUpdateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `liquidity_pool_deposit_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidityPoolDepositFeeParams {
    pub fee: u64,
}

impl Default for LiquidityPoolDepositFeeParams {
    fn default() -> Self {
        LiquidityPoolDepositFeeParams {
            fee: BLOCKCHAIN_PRECISION / 10,
        }
    }
}

/// `liquidity_pool_withdraw_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidityPoolWithdrawFeeParams {
    pub fee: u64,
}

impl Default for LiquidityPoolWithdrawFeeParams {
    fn default() -> Self {
        LiquidityPoolWithdrawFeeParams {
            fee: 5 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `liquidity_pool_exchange_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidityPoolExchangeFeeParams {
    pub fee: u64,
}

impl Default for LiquidityPoolExchangeFeeParams {
    fn default() -> Self {
        LiquidityPoolExchangeFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `liquidity_pool_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolCreateOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub asset_a: AssetId,
    pub asset_b: AssetId,
    pub share_asset: AssetId,
    pub taker_fee_percent: u16,
    pub withdrawal_fee_percent: u16,
    pub extensions: Extensions,
}

crate::impl_op_codec!(LiquidityPoolCreateOperation {
    fee,
    account,
    asset_a,
    asset_b,
    share_asset,
    taker_fee_percent,
    withdrawal_fee_percent,
    extensions,
});

impl LiquidityPoolCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.asset_a < self.asset_b,
            "ID of the first asset should be smaller than ID of the second asset",
        )?;
        assert_with(
            self.asset_a != self.share_asset && self.asset_b != self.share_asset,
            "Share asset can not be the same as one of the assets in the pool",
        )?;
        assert_with(
            self.taker_fee_percent <= ONE_HUNDRED_PERCENT,
            "Taker fee percent should not exceed 100%",
        )?;
        assert_with(
            self.withdrawal_fee_percent <= ONE_HUNDRED_PERCENT,
            "Withdrawal fee percent should not exceed 100%",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LiquidityPoolCreateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `liquidity_pool_delete_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolDeleteOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub pool: LiquidityPoolId,
    pub extensions: Extensions,
}

crate::impl_op_codec!(LiquidityPoolDeleteOperation {
    fee,
    account,
    pool,
    extensions,
});

impl LiquidityPoolDeleteOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        Ok(())
    }
}

/// `liquidity_pool_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolUpdateOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub pool: LiquidityPoolId,
    pub taker_fee_percent: Option<u16>,
    pub withdrawal_fee_percent: Option<u16>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(LiquidityPoolUpdateOperation {
    fee,
    account,
    pool,
    taker_fee_percent,
    withdrawal_fee_percent,
    extensions,
});

impl LiquidityPoolUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.taker_fee_percent.is_some() || self.withdrawal_fee_percent.is_some(),
            "Should update something",
        )?;
        if let Some(taker) = self.taker_fee_percent {
            assert_with(
                taker <= ONE_HUNDRED_PERCENT,
                "Taker fee percent should not exceed 100%",
            )?;
        }
        if let Some(withdrawal) = self.withdrawal_fee_percent {
            assert_with(
                withdrawal == 0,
                "Withdrawal fee percent can only be updated to zero",
            )?;
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LiquidityPoolUpdateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `liquidity_pool_deposit_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolDepositOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub pool: LiquidityPoolId,
    pub amount_a: Asset,
    pub amount_b: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(LiquidityPoolDepositOperation {
    fee,
    account,
    pool,
    amount_a,
    amount_b,
    extensions,
});

impl LiquidityPoolDepositOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.amount_a.amount > 0 && self.amount_b.amount > 0,
            "Both amounts of the assets should be positive",
        )?;
        assert_with(
            self.amount_a.asset_id < self.amount_b.asset_id,
            "ID of the first asset should be smaller than ID of the second asset",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LiquidityPoolDepositFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `liquidity_pool_withdraw_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolWithdrawOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub pool: LiquidityPoolId,
    pub share_amount: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(LiquidityPoolWithdrawOperation {
    fee,
    account,
    pool,
    share_amount,
    extensions,
});

impl LiquidityPoolWithdrawOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.share_amount.amount > 0,
            "Amount of the share asset should be positive",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LiquidityPoolWithdrawFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `liquidity_pool_exchange_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiquidityPoolExchangeOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub pool: LiquidityPoolId,
    pub amount_to_sell: Asset,
    pub min_to_receive: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(LiquidityPoolExchangeOperation {
    fee,
    account,
    pool,
    amount_to_sell,
    min_to_receive,
    extensions,
});

impl LiquidityPoolExchangeOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.amount_to_sell.amount > 0,
            "Amount to sell should be positive",
        )?;
        assert_with(
            self.min_to_receive.amount > 0,
            "Minimum amount to receive should be positive",
        )?;
        assert_with(
            self.amount_to_sell.asset_id != self.min_to_receive.asset_id,
            "ID of the two assets should not be the same",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &LiquidityPoolExchangeFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

crate::impl_operation_auth!(
    LiquidityPoolCreateOperation,
    LiquidityPoolDeleteOperation,
    LiquidityPoolUpdateOperation,
    LiquidityPoolDepositOperation,
    LiquidityPoolWithdrawOperation,
    LiquidityPoolExchangeOperation,
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, AssetId::new(id).unwrap())
    }

    #[test]
    fn create_validation_branches() {
        let mut op = LiquidityPoolCreateOperation {
            asset_a: AssetId::new(1).unwrap(),
            asset_b: AssetId::new(2).unwrap(),
            share_asset: AssetId::new(3).unwrap(),
            taker_fee_percent: ONE_HUNDRED_PERCENT,
            withdrawal_fee_percent: ONE_HUNDRED_PERCENT,
            ..LiquidityPoolCreateOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), AccountId::default());

        op.asset_a = AssetId::new(2).unwrap();
        assert!(op.validate().is_err());
        op.asset_a = AssetId::new(1).unwrap();
        op.share_asset = AssetId::new(2).unwrap();
        assert!(op.validate().is_err());
        op.share_asset = AssetId::new(3).unwrap();
        op.taker_fee_percent = ONE_HUNDRED_PERCENT + 1;
        assert!(op.validate().is_err());
        op.taker_fee_percent = 0;
        op.withdrawal_fee_percent = ONE_HUNDRED_PERCENT + 1;
        assert!(op.validate().is_err());
        op.withdrawal_fee_percent = 0;
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());

        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<LiquidityPoolCreateOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn update_validation_branches() {
        let mut op = LiquidityPoolUpdateOperation::default();
        assert!(op.validate().is_err());
        op.taker_fee_percent = Some(ONE_HUNDRED_PERCENT + 1);
        assert!(op.validate().is_err());
        op.taker_fee_percent = Some(1);
        assert!(op.validate().is_ok());
        op.withdrawal_fee_percent = Some(1);
        assert!(op.validate().is_err());
        op.withdrawal_fee_percent = Some(0);
        assert!(op.validate().is_ok());
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn deposit_withdraw_exchange_validation() {
        let mut deposit = LiquidityPoolDepositOperation {
            amount_a: asset(1, 1),
            amount_b: asset(1, 2),
            ..LiquidityPoolDepositOperation::default()
        };
        assert!(deposit.validate().is_ok());
        deposit.amount_a = asset(0, 1);
        assert!(deposit.validate().is_err());
        deposit.amount_a = asset(1, 2);
        assert!(deposit.validate().is_err());
        deposit.amount_a = asset(1, 3);
        assert!(deposit.validate().is_err());

        let mut withdraw = LiquidityPoolWithdrawOperation {
            share_amount: asset(1, 0),
            ..LiquidityPoolWithdrawOperation::default()
        };
        assert!(withdraw.validate().is_ok());
        withdraw.share_amount = asset(0, 0);
        assert!(withdraw.validate().is_err());

        let mut exchange = LiquidityPoolExchangeOperation {
            amount_to_sell: asset(1, 1),
            min_to_receive: asset(1, 2),
            ..LiquidityPoolExchangeOperation::default()
        };
        assert!(exchange.validate().is_ok());
        exchange.min_to_receive = asset(0, 2);
        assert!(exchange.validate().is_err());
        exchange.min_to_receive = asset(1, 1);
        assert!(exchange.validate().is_err());
    }

    #[test]
    fn fee_payers_and_variant_round_trip() {
        let account = AccountId::new(4).unwrap();
        let op = LiquidityPoolDeleteOperation {
            account,
            ..LiquidityPoolDeleteOperation::default()
        };
        assert_eq!(op.fee_payer(), account);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = op.to_variant(20).unwrap();
        assert_eq!(
            LiquidityPoolDeleteOperation::from_variant(&variant, 20).unwrap(),
            op
        );
    }
}
