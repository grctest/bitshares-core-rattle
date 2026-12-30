//! Vesting balance operations, ported from
//! `libraries/protocol/include/graphene/protocol/vesting.hpp` and the
//! serialization in `libraries/protocol/small_ops.cpp`.
//!
//! The C++ `validate()` bodies are inline in the header; their checks are
//! kept in the same order.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::{BLOCKCHAIN_PRECISION, TEMP_ACCOUNT};
use crate::types::ids::{AccountId, VestingBalanceId};

use crate::ops::common::{Asset, ShareType, TimePointSec, assert_with};

/// `linear_vesting_policy_initializer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinearVestingPolicyInitializer {
    /// Vesting begins here, but nothing is claimable before the cliff.
    pub begin_timestamp: TimePointSec,
    pub vesting_cliff_seconds: u32,
    pub vesting_duration_seconds: u32,
}

crate::impl_op_codec!(LinearVestingPolicyInitializer {
    begin_timestamp,
    vesting_cliff_seconds,
    vesting_duration_seconds,
});

/// `cdd_vesting_policy_initializer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CddVestingPolicyInitializer {
    /// Nothing is claimable before this time.
    pub start_claim: TimePointSec,
    pub vesting_seconds: u32,
}

crate::impl_op_codec!(CddVestingPolicyInitializer {
    start_claim,
    vesting_seconds,
});

/// `instant_vesting_policy_initializer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstantVestingPolicyInitializer {}

crate::impl_op_codec!(InstantVestingPolicyInitializer {});

// `vesting_policy_initializer`, a `static_variant`. (the macro generates the type)
crate::impl_static_variant!(VestingPolicyInitializer, Linear {
    Linear => 0 => LinearVestingPolicyInitializer,
    Cdd => 1 => CddVestingPolicyInitializer,
    Instant => 2 => InstantVestingPolicyInitializer,
});

/// `vesting_balance_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VestingBalanceCreateFeeParams {
    pub fee: u64,
}

impl Default for VestingBalanceCreateFeeParams {
    fn default() -> Self {
        VestingBalanceCreateFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `vesting_balance_withdraw_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VestingBalanceWithdrawFeeParams {
    pub fee: u64,
}

impl Default for VestingBalanceWithdrawFeeParams {
    fn default() -> Self {
        VestingBalanceWithdrawFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `vesting_balance_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VestingBalanceCreateOperation {
    pub fee: Asset,
    /// Who provides the funds initially.
    pub creator: AccountId,
    /// Who can withdraw the balance.
    pub owner: AccountId,
    pub amount: Asset,
    pub policy: VestingPolicyInitializer,
}

crate::impl_op_codec!(VestingBalanceCreateOperation {
    fee,
    creator,
    owner,
    amount,
    policy,
});

impl VestingBalanceCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.creator
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(self.amount.amount > 0, "amount must be positive")?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &VestingBalanceCreateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `vesting_balance_withdraw_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VestingBalanceWithdrawOperation {
    pub fee: Asset,
    pub vesting_balance: VestingBalanceId,
    /// Must be the vesting balance's owner.
    pub owner: AccountId,
    pub amount: Asset,
}

crate::impl_op_codec!(VestingBalanceWithdrawOperation {
    fee,
    vesting_balance,
    owner,
    amount,
});

impl VestingBalanceWithdrawOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(self.amount.amount > 0, "amount must be positive")?;
        assert_with(self.owner != TEMP_ACCOUNT, "owner must not be the temp account")?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &VestingBalanceWithdrawFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

crate::impl_operation_auth!(VestingBalanceCreateOperation, VestingBalanceWithdrawOperation);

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
    fn policy_variants_pack_their_tags_and_bodies() {
        let linear = VestingPolicyInitializer::Linear(LinearVestingPolicyInitializer {
            begin_timestamp: TimePointSec::new(5),
            vesting_cliff_seconds: 6,
            vesting_duration_seconds: 7,
        });
        let bytes = pack(&linear).unwrap();
        assert_eq!(&bytes[..1], &[0]);
        assert_eq!(&bytes[1..5], &5u32.to_le_bytes());
        assert_eq!(&bytes[5..9], &6u32.to_le_bytes());
        assert_eq!(&bytes[9..13], &7u32.to_le_bytes());
        assert_eq!(unpack::<VestingPolicyInitializer>(&bytes).unwrap(), linear);

        let cdd = VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
            start_claim: TimePointSec::new(1),
            vesting_seconds: 2,
        });
        assert_eq!(pack(&cdd).unwrap(), vec![1, 1, 0, 0, 0, 2, 0, 0, 0]);

        let instant = VestingPolicyInitializer::Instant(InstantVestingPolicyInitializer {});
        assert_eq!(pack(&instant).unwrap(), vec![2]);

        assert_eq!(VestingPolicyInitializer::default(), linear_variant_default());
        assert_eq!(VestingPolicyInitializer::count(), 3);
    }

    fn linear_variant_default() -> VestingPolicyInitializer {
        VestingPolicyInitializer::Linear(LinearVestingPolicyInitializer::default())
    }

    #[test]
    fn create_and_withdraw_validation() {
        let mut create = VestingBalanceCreateOperation {
            amount: asset(1),
            ..VestingBalanceCreateOperation::default()
        };
        assert!(create.validate().is_ok());
        assert_eq!(create.fee_payer(), AccountId::default());
        create.amount = asset(0);
        assert!(create.validate().is_err());
        create.amount = asset(1);
        create.fee = asset(-1);
        assert!(create.validate().is_err());

        let mut withdraw = VestingBalanceWithdrawOperation {
            owner: account(1),
            amount: asset(1),
            ..VestingBalanceWithdrawOperation::default()
        };
        assert!(withdraw.validate().is_ok());
        assert_eq!(withdraw.fee_payer(), account(1));
        withdraw.owner = TEMP_ACCOUNT;
        assert!(withdraw.validate().is_err());
        withdraw.owner = account(1);
        withdraw.amount = asset(0);
        assert!(withdraw.validate().is_err());
        withdraw.amount = asset(1);
        withdraw.fee = asset(-1);
        assert!(withdraw.validate().is_err());
    }

    #[test]
    fn operations_round_trip() {
        let create = VestingBalanceCreateOperation {
            fee: asset(1),
            creator: account(2),
            owner: account(3),
            amount: asset(4),
            policy: VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
                start_claim: TimePointSec::new(9),
                vesting_seconds: 10,
            }),
        };
        let bytes = pack(&create).unwrap();
        assert_eq!(unpack::<VestingBalanceCreateOperation>(&bytes).unwrap(), create);
        use fc_base::variant::{FromVariant, ToVariant};
        let variant = create.to_variant(20).unwrap();
        assert_eq!(
            VestingBalanceCreateOperation::from_variant(&variant, 20).unwrap(),
            create
        );
    }

    #[test]
    fn withdraw_round_trip_and_fee() {
        use fc_base::variant::{FromVariant, ToVariant};
        let withdraw = VestingBalanceWithdrawOperation {
            fee: asset(2),
            vesting_balance: VestingBalanceId::new(3).unwrap(),
            owner: account(4),
            amount: asset(5),
        };
        let bytes = pack(&withdraw).unwrap();
        assert_eq!(
            unpack::<VestingBalanceWithdrawOperation>(&bytes).unwrap(),
            withdraw
        );
        let variant = withdraw.to_variant(20).unwrap();
        assert_eq!(
            VestingBalanceWithdrawOperation::from_variant(&variant, 20).unwrap(),
            withdraw
        );
        assert_eq!(
            withdraw
                .calculate_fee(&VestingBalanceWithdrawFeeParams::default())
                .unwrap()
                .get(),
            2_000_000
        );
        assert_eq!(
            VestingBalanceCreateOperation::default()
                .calculate_fee(&VestingBalanceCreateFeeParams::default())
                .unwrap()
                .get(),
            100_000
        );
    }
}
