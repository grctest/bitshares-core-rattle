//! Governance operations, ported from
//! `libraries/protocol/include/graphene/protocol/committee_member.hpp`,
//! `witness.hpp`, `worker.hpp` and their `.cpp` files.
//!
//! The validation order follows each C++ `validate()`: the fee first, then
//! the operation's own fields.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::{
    BLOCKCHAIN_PRECISION, MAX_SHARE_SUPPLY, MAX_URL_LENGTH, MAX_WORKER_NAME_LENGTH,
};
use crate::types::ids::{AccountId, CommitteeMemberId, WitnessId};

use crate::ops::chain_parameters::ChainParameters;
use crate::ops::common::{Asset, PublicKey, ShareType, TimePointSec, assert_with};

/// `committee_member_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitteeMemberCreateFeeParams {
    pub fee: u64,
}

impl Default for CommitteeMemberCreateFeeParams {
    fn default() -> Self {
        CommitteeMemberCreateFeeParams {
            fee: 5000 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `committee_member_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitteeMemberUpdateFeeParams {
    pub fee: u64,
}

impl Default for CommitteeMemberUpdateFeeParams {
    fn default() -> Self {
        CommitteeMemberUpdateFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `committee_member_update_global_parameters_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitteeMemberUpdateGlobalParametersFeeParams {
    pub fee: u64,
}

impl Default for CommitteeMemberUpdateGlobalParametersFeeParams {
    fn default() -> Self {
        CommitteeMemberUpdateGlobalParametersFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `committee_member_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitteeMemberCreateOperation {
    pub fee: Asset,
    pub committee_member_account: AccountId,
    pub url: String,
}

crate::impl_op_codec!(CommitteeMemberCreateOperation {
    fee,
    committee_member_account,
    url,
});

impl CommitteeMemberCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.committee_member_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            self.url.len() < MAX_URL_LENGTH,
            "URL is too long",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &CommitteeMemberCreateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `committee_member_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitteeMemberUpdateOperation {
    pub fee: Asset,
    pub committee_member: CommitteeMemberId,
    pub committee_member_account: AccountId,
    pub new_url: Option<String>,
}

crate::impl_op_codec!(CommitteeMemberUpdateOperation {
    fee,
    committee_member,
    committee_member_account,
    new_url,
});

impl CommitteeMemberUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.committee_member_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        if let Some(url) = &self.new_url {
            assert_with(url.len() < MAX_URL_LENGTH, "URL is too long")?;
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &CommitteeMemberUpdateFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `committee_member_update_global_parameters_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitteeMemberUpdateGlobalParametersOperation {
    pub fee: Asset,
    pub new_parameters: ChainParameters,
}

crate::impl_op_codec!(CommitteeMemberUpdateGlobalParametersOperation {
    fee,
    new_parameters,
});

impl CommitteeMemberUpdateGlobalParametersOperation {
    /// `fee_payer()`: the null account, as in the C++.
    pub fn fee_payer(&self) -> AccountId {
        AccountId::default()
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        self.new_parameters.validate()
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &CommitteeMemberUpdateGlobalParametersFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `witness_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WitnessCreateFeeParams {
    pub fee: u64,
}

impl Default for WitnessCreateFeeParams {
    fn default() -> Self {
        WitnessCreateFeeParams {
            fee: 5000 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `witness_update_operation::fee_params_t`: the C++ uses `share_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WitnessUpdateFeeParams {
    pub fee: ShareType,
}

impl Default for WitnessUpdateFeeParams {
    fn default() -> Self {
        WitnessUpdateFeeParams {
            fee: Safe::new(20 * BLOCKCHAIN_PRECISION as i64),
        }
    }
}

/// `witness_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WitnessCreateOperation {
    pub fee: Asset,
    pub witness_account: AccountId,
    pub url: String,
    pub block_signing_key: PublicKey,
}

crate::impl_op_codec!(WitnessCreateOperation {
    fee,
    witness_account,
    url,
    block_signing_key,
});

impl WitnessCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.witness_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(self.url.len() < MAX_URL_LENGTH, "URL is too long")?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &WitnessCreateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `witness_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WitnessUpdateOperation {
    pub fee: Asset,
    pub witness: WitnessId,
    pub witness_account: AccountId,
    pub new_url: Option<String>,
    pub new_signing_key: Option<PublicKey>,
}

crate::impl_op_codec!(WitnessUpdateOperation {
    fee,
    witness,
    witness_account,
    new_url,
    new_signing_key,
});

impl WitnessUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.witness_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        if let Some(url) = &self.new_url {
            assert_with(url.len() < MAX_URL_LENGTH, "URL is too long")?;
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &WitnessUpdateFeeParams) -> Result<ShareType, Exception> {
        Ok(params.fee)
    }
}

/// `vesting_balance_worker_initializer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VestingBalanceWorkerInitializer {
    pub pay_vesting_period_days: u16,
}

crate::impl_op_codec!(VestingBalanceWorkerInitializer {
    pay_vesting_period_days,
});

/// `burn_worker_initializer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BurnWorkerInitializer {}

crate::impl_op_codec!(BurnWorkerInitializer {});

/// `refund_worker_initializer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefundWorkerInitializer {}

crate::impl_op_codec!(RefundWorkerInitializer {});

// `worker_initializer`, a `static_variant`. (the macro generates the type)
crate::impl_static_variant!(WorkerInitializer, Refund {
    Refund => 0 => RefundWorkerInitializer,
    VestingBalance => 1 => VestingBalanceWorkerInitializer,
    Burn => 2 => BurnWorkerInitializer,
});

/// `worker_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerCreateFeeParams {
    pub fee: u64,
}

impl Default for WorkerCreateFeeParams {
    fn default() -> Self {
        WorkerCreateFeeParams {
            fee: 5000 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `worker_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerCreateOperation {
    pub fee: Asset,
    pub owner: AccountId,
    pub work_begin_date: TimePointSec,
    pub work_end_date: TimePointSec,
    pub daily_pay: ShareType,
    pub name: String,
    pub url: String,
    pub initializer: WorkerInitializer,
}

crate::impl_op_codec!(WorkerCreateOperation {
    fee,
    owner,
    work_begin_date,
    work_end_date,
    daily_pay: share,
    name,
    url,
    initializer,
});

impl WorkerCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.owner
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            self.work_end_date > self.work_begin_date,
            "work end date must be after the begin date",
        )?;
        assert_with(self.daily_pay > 0, "daily pay must be positive")?;
        assert_with(
            self.daily_pay < MAX_SHARE_SUPPLY,
            "daily pay is too large",
        )?;
        assert_with(
            self.name.len() < MAX_WORKER_NAME_LENGTH,
            "worker name is too long",
        )?;
        assert_with(self.url.len() < MAX_URL_LENGTH, "URL is too long")?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &WorkerCreateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

crate::impl_operation_auth!(
    CommitteeMemberCreateOperation,
    CommitteeMemberUpdateOperation,
    CommitteeMemberUpdateGlobalParametersOperation,
    WitnessCreateOperation,
    WitnessUpdateOperation,
    WorkerCreateOperation,
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::{FromVariant, ToVariant};
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::AssetId;

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    #[test]
    fn committee_create_wire_and_variant() {
        let op = CommitteeMemberCreateOperation {
            fee: asset(1),
            committee_member_account: account(4),
            url: "https://example.test".to_string(),
        };
        let bytes = pack(&op).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&1i64.to_le_bytes());
        expected.push(0);
        expected.push(4);
        expected.push(20);
        expected.extend_from_slice(b"https://example.test");
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<CommitteeMemberCreateOperation>(&bytes).unwrap(), op);
        let variant = op.to_variant(20).unwrap();
        assert_eq!(
            CommitteeMemberCreateOperation::from_variant(&variant, 20).unwrap(),
            op
        );
    }

    #[test]
    fn committee_validations() {
        let mut op = CommitteeMemberCreateOperation::default();
        op.fee = asset(0);
        assert!(op.validate().is_ok());
        op.url = "a".repeat(MAX_URL_LENGTH);
        assert!(op.validate().is_err());
        op.url = "a".repeat(MAX_URL_LENGTH - 1);
        assert!(op.validate().is_ok());
        op.fee = asset(-1);
        assert!(op.validate().is_err());

        let mut update = CommitteeMemberUpdateOperation::default();
        assert!(update.validate().is_ok());
        update.new_url = Some("a".repeat(MAX_URL_LENGTH));
        assert!(update.validate().is_err());
        update.new_url = Some("a".repeat(MAX_URL_LENGTH - 1));
        assert!(update.validate().is_ok());
        update.fee = asset(-1);
        assert!(update.validate().is_err());
    }

    #[test]
    fn global_parameters_validate_and_fee_payer() {
        let op = CommitteeMemberUpdateGlobalParametersOperation::default();
        assert_eq!(op.fee_payer(), AccountId::default());
        assert!(op.validate().is_ok());
        let mut invalid = op.clone();
        invalid.new_parameters.block_interval = 0;
        assert!(invalid.validate().is_err());
        invalid.new_parameters = ChainParameters::default();
        invalid.fee = asset(-1);
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn witness_validations_and_codec() {
        let op = WitnessCreateOperation {
            fee: asset(1),
            witness_account: account(2),
            url: "u".to_string(),
            block_signing_key: PublicKey::new([7; 33]),
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(2));
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<WitnessCreateOperation>(&bytes).unwrap(), op);

        let mut update = WitnessUpdateOperation::default();
        assert!(update.validate().is_ok());
        update.new_url = Some("a".repeat(MAX_URL_LENGTH));
        assert!(update.validate().is_err());
        update.new_url = None;
        update.fee = asset(-1);
        assert!(update.validate().is_err());

        let params = WitnessUpdateFeeParams::default();
        assert_eq!(params.fee.get(), 20 * 100_000);
    }

    #[test]
    fn worker_validations_and_initializer_variant() {
        let mut op = WorkerCreateOperation {
            work_begin_date: TimePointSec::new(10),
            work_end_date: TimePointSec::new(20),
            daily_pay: Safe::new(15),
            initializer: WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
                pay_vesting_period_days: 30,
            }),
            ..WorkerCreateOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), AccountId::default());

        op.work_end_date = op.work_begin_date;
        assert!(op.validate().is_err());
        op.work_end_date = TimePointSec::new(20);
        op.daily_pay = Safe::new(0);
        assert!(op.validate().is_err());
        op.daily_pay = Safe::new(MAX_SHARE_SUPPLY);
        assert!(op.validate().is_err());
        op.daily_pay = Safe::new(1);
        op.name = "n".repeat(MAX_WORKER_NAME_LENGTH);
        assert!(op.validate().is_err());
        op.name = String::new();
        op.url = "u".repeat(MAX_URL_LENGTH);
        assert!(op.validate().is_err());

        let bytes = pack(&op.initializer).unwrap();
        assert_eq!(bytes, vec![1, 30, 0]);
        assert_eq!(
            unpack::<WorkerInitializer>(&bytes).unwrap(),
            op.initializer
        );
        let variant = op.initializer.to_variant(20).unwrap();
        assert_eq!(
            WorkerInitializer::from_variant(&variant, 20).unwrap(),
            op.initializer
        );
        assert_eq!(WorkerInitializer::default(), WorkerInitializer::Refund(RefundWorkerInitializer {}));
        assert_eq!(WorkerInitializer::default().which(), 0);
        assert_eq!(WorkerInitializer::count(), 3);
    }

    #[test]
    fn committee_update_wire_variant_fee_and_payer() {
        use fc_base::variant::{FromVariant, ToVariant};
        let op = CommitteeMemberUpdateOperation {
            fee: asset(2),
            committee_member: CommitteeMemberId::new(7).unwrap(),
            committee_member_account: account(4),
            new_url: Some("https://x.test".to_string()),
        };
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<CommitteeMemberUpdateOperation>(&bytes).unwrap(), op);
        let variant = op.to_variant(20).unwrap();
        assert_eq!(
            CommitteeMemberUpdateOperation::from_variant(&variant, 20).unwrap(),
            op
        );
        assert_eq!(op.fee_payer(), account(4));
        assert_eq!(
            op.calculate_fee(&CommitteeMemberUpdateFeeParams::default())
                .unwrap()
                .get(),
            20 * 100_000
        );
        assert_eq!(CommitteeMemberCreateFeeParams::default().fee, 500_000_000);
        assert_eq!(
            CommitteeMemberUpdateGlobalParametersFeeParams::default().fee,
            100_000
        );
    }

    #[test]
    fn global_parameters_variant_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};
        let op = CommitteeMemberUpdateGlobalParametersOperation {
            fee: asset(1),
            new_parameters: ChainParameters::default(),
        };
        let variant = op.to_variant(200).unwrap();
        assert_eq!(
            CommitteeMemberUpdateGlobalParametersOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn witness_update_wire_variant_and_fee() {
        use fc_base::variant::{FromVariant, ToVariant};
        let op = WitnessUpdateOperation {
            fee: asset(1),
            witness: WitnessId::new(2).unwrap(),
            witness_account: account(3),
            new_url: Some("u".to_string()),
            new_signing_key: Some(PublicKey::new([5; 33])),
        };
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<WitnessUpdateOperation>(&bytes).unwrap(), op);
        let variant = op.to_variant(20).unwrap();
        assert_eq!(
            WitnessUpdateOperation::from_variant(&variant, 20).unwrap(),
            op
        );
        assert_eq!(op.fee_payer(), account(3));
        assert_eq!(
            op.calculate_fee(&WitnessUpdateFeeParams::default())
                .unwrap()
                .get(),
            2_000_000
        );
        assert_eq!(WitnessCreateFeeParams::default().fee, 500_000_000);
    }

    #[test]
    fn worker_wire_variant_and_fee() {
        use fc_base::variant::{FromVariant, ToVariant};
        let op = WorkerCreateOperation {
            fee: asset(1),
            work_begin_date: TimePointSec::new(1),
            work_end_date: TimePointSec::new(2),
            daily_pay: Safe::new(3),
            initializer: WorkerInitializer::Burn(BurnWorkerInitializer {}),
            ..WorkerCreateOperation::default()
        };
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<WorkerCreateOperation>(&bytes).unwrap(), op);
        let variant = op.to_variant(20).unwrap();
        assert_eq!(WorkerCreateOperation::from_variant(&variant, 20).unwrap(), op);
        assert_eq!(
            op.calculate_fee(&WorkerCreateFeeParams::default())
                .unwrap()
                .get(),
            500_000_000
        );
    }
}
