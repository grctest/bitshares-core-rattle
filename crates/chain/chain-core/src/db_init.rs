//! Index and evaluator registration, port of `libraries/chain/db_init.cpp`.
//!
//! [`Database::initialize_indexes`] registers every object index of the chain
//! database, in the C++ order and with the same direct-index chunk sizes.
//! [`Database::initialize_evaluators`] fills the operation-evaluator registry.
//!
//! Each C++ `register_evaluator` call is a real evaluator of this crate,
//! registered in the same order; the virtual operations and `account_transfer`
//! have no evaluator in the C++ and none here.

use protocol::core::base::OperationResult;
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;

use crate::account_evaluator::{
    AccountCreateEvaluator, AccountUpdateEvaluator, AccountUpgradeEvaluator,
    AccountWhitelistEvaluator,
};
use crate::assert_evaluator::AssertEvaluator;
use crate::asset_evaluator::{
    AssetClaimFeesEvaluator, AssetClaimPoolEvaluator, AssetCreateEvaluator, AssetFundFeePoolEvaluator,
    AssetGlobalSettleEvaluator, AssetIssueEvaluator, AssetPublishFeedEvaluator,
    AssetReserveEvaluator, AssetSettleEvaluator, AssetUpdateBitassetEvaluator,
    AssetUpdateFeedProducersEvaluator, AssetUpdateIssuerEvaluator, AssetUpdateEvaluator,
};
use crate::balance_evaluator::BalanceClaimEvaluator;
use crate::committee_member_evaluator::{
    CommitteeMemberCreateEvaluator, CommitteeMemberUpdateEvaluator,
    CommitteeMemberUpdateGlobalParametersEvaluator,
};
use crate::confidential_evaluator::{
    BlindTransferEvaluator, TransferFromBlindEvaluator, TransferToBlindEvaluator,
};
use crate::credit_offer_evaluator::{
    CreditDealRepayEvaluator, CreditDealUpdateEvaluator, CreditOfferAcceptEvaluator,
    CreditOfferCreateEvaluator, CreditOfferDeleteEvaluator, CreditOfferUpdateEvaluator,
};
use crate::custom_authority_evaluator::{
    CustomAuthorityCreateEvaluator, CustomAuthorityDeleteEvaluator, CustomAuthorityUpdateEvaluator,
};
use crate::htlc_evaluator::{HtlcCreateEvaluator, HtlcExtendEvaluator, HtlcRedeemEvaluator};
use crate::liquidity_pool_evaluator::{
    LiquidityPoolCreateEvaluator, LiquidityPoolDeleteEvaluator, LiquidityPoolDepositEvaluator,
    LiquidityPoolExchangeEvaluator, LiquidityPoolUpdateEvaluator, LiquidityPoolWithdrawEvaluator,
};
use crate::market_evaluator::{
    BidCollateralEvaluator, CallOrderUpdateEvaluator, LimitOrderCancelEvaluator,
    LimitOrderCreateEvaluator, LimitOrderUpdateEvaluator,
};
use crate::proposal_evaluator::{
    ProposalCreateEvaluator, ProposalDeleteEvaluator, ProposalUpdateEvaluator,
};
use crate::samet_fund_evaluator::{
    SametFundBorrowEvaluator, SametFundCreateEvaluator, SametFundDeleteEvaluator,
    SametFundRepayEvaluator, SametFundUpdateEvaluator,
};
use crate::ticket_evaluator::{TicketCreateEvaluator, TicketUpdateEvaluator};
use crate::transfer_evaluator::{OverrideTransferEvaluator, TransferEvaluator};
use crate::vesting_balance_evaluator::{
    VestingBalanceCreateEvaluator, VestingBalanceWithdrawEvaluator,
};
use crate::withdraw_permission_evaluator::{
    WithdrawPermissionClaimEvaluator, WithdrawPermissionCreateEvaluator,
    WithdrawPermissionDeleteEvaluator, WithdrawPermissionUpdateEvaluator,
};
use crate::witness_evaluator::{WitnessCreateEvaluator, WitnessUpdateEvaluator};
use crate::worker_evaluator::WorkerCreateEvaluator;

use crate::account::{AccountBalanceIndex, AccountIndex, AccountStatisticsIndex, BalancesByAccountIndex};
use crate::asset::{AssetBitassetDataIndex, AssetDynamicDataObject, AssetDynamicDataSimpleIndex, AssetIndex};
use crate::fba::FbaAccumulatorSimpleIndex;
use crate::global::{ChainPropertySimpleIndex, DynamicGlobalPropertySimpleIndex, GlobalPropertySimpleIndex};
use crate::governance::{BudgetRecordSimpleIndex, WitnessScheduleSimpleIndex};
use crate::history::BlockSummarySimpleIndex;
use crate::balance::BalanceIndex;
use crate::custom_authority::CustomAuthorityIndex;
use crate::database::{ChainError, Database};
use crate::defi::{
    CreditDealIndex, CreditDealSummaryIndex, CreditOfferIndex, LiquidityPoolIndex, SametFundIndex,
};
use crate::fba::FbaAccumulatorObject;
use crate::global::{
    ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
};
use crate::governance::{
    BudgetRecordObject, CommitteeMemberIndex, WitnessIndex, WitnessScheduleObject, WorkerIndex,
};
use crate::history::{BlockSummaryObject, TransactionHistoryIndex};
use crate::htlc::HtlcIndex;
use crate::market::{CallOrderIndex, CollateralBidIndex, ForceSettlementIndex, LimitOrderIndex};
use crate::misc::{BlindedBalanceIndex, BuybackIndex, SpecialAuthorityIndex};
use crate::prelude::*;
use crate::proposal::ProposalIndex;
use crate::ticket::TicketIndex;
use crate::vesting::VestingBalanceIndex;
use crate::withdraw_permission::WithdrawPermissionIndex;

/// `transaction_evaluation_state`: the state tracked while processing one
/// transaction.
///
/// The C++ keeps a `database*` here. Rust passes the database to the evaluator
/// explicitly ([`OperationEvaluator::evaluate`]), so there is no back-pointer;
/// the transaction is a borrow with the state's lifetime.
pub struct TransactionEvaluationState<'a> {
    /// `operation_results`.
    pub operation_results: Vec<OperationResult>,
    /// `_trx`.
    pub trx: Option<&'a SignedTransaction>,
    /// `_is_proposed_trx`.
    pub is_proposed_trx: bool,
    /// `skip_fee_schedule_check`.
    pub skip_fee_schedule_check: bool,
    /// `skip_limit_order_price_check`, used in `limit_order_update_op`.
    pub skip_limit_order_price_check: bool,
}

impl<'a> Default for TransactionEvaluationState<'a> {
    fn default() -> Self {
        TransactionEvaluationState {
            operation_results: Vec::new(),
            trx: None,
            is_proposed_trx: false,
            skip_fee_schedule_check: false,
            skip_limit_order_price_check: false,
        }
    }
}

impl<'a> TransactionEvaluationState<'a> {
    /// `transaction_evaluation_state(db)`.
    pub fn new() -> Self {
        TransactionEvaluationState::default()
    }
}

/// `op_evaluator`: one entry of the operation-evaluator registry.
///
/// The C++ `op_evaluator_impl<T>` adapts a typed evaluator to the untyped
/// `operation`; the Rust operation is an enum, so the evaluator wave implements
/// this trait per operation and matches its own variant.
pub trait OperationEvaluator {
    /// `operation::tag<EvaluatorType::operation_type>::value`: the slot this
    /// evaluator occupies.
    fn operation_type(&self) -> u64;

    /// `evaluate(transaction_evaluation_state&, const operation&, bool)`.
    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError>;
}

impl Database {
    /// `initialize_indexes()`: register every index of the chain database.
    ///
    /// Public because the C++ marks it public for the tests.
    pub fn initialize_indexes(&mut self) -> Result<(), ChainError> {
        self.reset_indexes();
        self.undo_db
            .set_max_size(chain_types::config::MIN_UNDO_HISTORY);

        // Protocol object indexes.
        self.add_index_instance(AssetIndex::with_direct(13)?)?; // 8192 assets per chunk
        self.add_index::<ForceSettlementIndex>()?;

        self.add_index_instance(AccountIndex::with_direct(20)?)?; // ~1 million accounts per chunk
        self.add_index_instance(CommitteeMemberIndex::with_direct(8)?)?; // 256 members per chunk
        self.add_index_instance(WitnessIndex::with_direct(10)?)?; // 1024 witnesses per chunk
        self.add_index::<LimitOrderIndex>()?;
        self.add_index::<CallOrderIndex>()?;
        self.add_index::<ProposalIndex>()?;
        self.add_index::<WithdrawPermissionIndex>()?;
        self.add_index::<VestingBalanceIndex>()?;
        self.add_index::<WorkerIndex>()?;
        self.add_index::<BalanceIndex>()?;
        self.add_index::<BlindedBalanceIndex>()?;
        self.add_index::<HtlcIndex>()?;
        self.add_index::<CustomAuthorityIndex>()?;
        self.add_index::<TicketIndex>()?;
        self.add_index::<LiquidityPoolIndex>()?;
        self.add_index::<SametFundIndex>()?;
        self.add_index::<CreditOfferIndex>()?;
        self.add_index::<CreditDealIndex>()?;

        // Implementation object indexes.
        self.add_index::<TransactionHistoryIndex>()?;

        self.add_index::<AccountBalanceIndex>()?;
        self.add_secondary_index::<AccountBalanceIndex, BalancesByAccountIndex>()?;

        self.add_index_instance(AssetBitassetDataIndex::with_direct(13)?)?; // 8192
        self.add_index::<GlobalPropertySimpleIndex>()?;
        self.add_index::<DynamicGlobalPropertySimpleIndex>()?;
        self.add_index_instance(AccountStatisticsIndex::with_direct(20)?)?; // 1 Mi
        self.add_index::<AssetDynamicDataSimpleIndex>()?;
        self.add_index::<BlockSummarySimpleIndex>()?;
        self.add_index::<ChainPropertySimpleIndex>()?;
        self.add_index::<WitnessScheduleSimpleIndex>()?;
        self.add_index::<BudgetRecordSimpleIndex>()?;
        self.add_index::<SpecialAuthorityIndex>()?;
        self.add_index::<BuybackIndex>()?;
        self.add_index::<CollateralBidIndex>()?;
        self.add_index::<FbaAccumulatorSimpleIndex>()?;
        self.add_index::<CreditDealSummaryIndex>()?;
        Ok(())
    }

    /// `initialize_evaluators()`: fill the registry.
    ///
    /// The evaluators are registered in the C++ order of `db_init.cpp`. The
    /// virtual operations and `account_transfer` have no evaluator there and
    /// stay empty here.
    pub fn initialize_evaluators(&mut self) {
        let max_num_of_evaluators = 255;
        self.operation_evaluators
            .resize_with(max_num_of_evaluators, || None);

        macro_rules! register {
            ($($evaluator:expr),* $(,)?) => {
                $(
                    self.register_evaluator(Box::new($evaluator))
                        .expect("the evaluator tag fits the registry");
                )*
            };
        }

        register!(
            AccountCreateEvaluator,
            AccountUpdateEvaluator,
            AccountUpgradeEvaluator,
            AccountWhitelistEvaluator,
            CommitteeMemberCreateEvaluator,
            CommitteeMemberUpdateEvaluator,
            CommitteeMemberUpdateGlobalParametersEvaluator,
            crate::custom_evaluator::CustomEvaluator,
        );
        // The `custom` evaluator is registered between the committee and the
        // asset evaluators in the C++.
        register!(
            AssetCreateEvaluator,
            AssetIssueEvaluator,
            AssetReserveEvaluator,
            AssetUpdateEvaluator,
            AssetUpdateBitassetEvaluator,
            AssetUpdateFeedProducersEvaluator,
            AssetSettleEvaluator,
            AssetGlobalSettleEvaluator,
            AssertEvaluator,
            LimitOrderCreateEvaluator,
            LimitOrderUpdateEvaluator,
            LimitOrderCancelEvaluator,
            CallOrderUpdateEvaluator,
            BidCollateralEvaluator,
            TransferEvaluator,
            OverrideTransferEvaluator,
            AssetFundFeePoolEvaluator,
            AssetPublishFeedEvaluator,
            ProposalCreateEvaluator,
            ProposalUpdateEvaluator,
            ProposalDeleteEvaluator,
            VestingBalanceCreateEvaluator,
            VestingBalanceWithdrawEvaluator,
            WitnessCreateEvaluator,
            WitnessUpdateEvaluator,
            WithdrawPermissionCreateEvaluator,
            WithdrawPermissionClaimEvaluator,
            WithdrawPermissionUpdateEvaluator,
            WithdrawPermissionDeleteEvaluator,
            WorkerCreateEvaluator,
            BalanceClaimEvaluator,
            TransferToBlindEvaluator,
            TransferFromBlindEvaluator,
            BlindTransferEvaluator,
            AssetClaimFeesEvaluator,
            AssetUpdateIssuerEvaluator,
            AssetClaimPoolEvaluator,
            HtlcCreateEvaluator,
            HtlcRedeemEvaluator,
            HtlcExtendEvaluator,
            CustomAuthorityCreateEvaluator,
            CustomAuthorityUpdateEvaluator,
            CustomAuthorityDeleteEvaluator,
            TicketCreateEvaluator,
            TicketUpdateEvaluator,
            LiquidityPoolCreateEvaluator,
            LiquidityPoolDeleteEvaluator,
            LiquidityPoolUpdateEvaluator,
            LiquidityPoolDepositEvaluator,
            LiquidityPoolWithdrawEvaluator,
            LiquidityPoolExchangeEvaluator,
            SametFundCreateEvaluator,
            SametFundDeleteEvaluator,
            SametFundUpdateEvaluator,
            SametFundBorrowEvaluator,
            SametFundRepayEvaluator,
            CreditOfferCreateEvaluator,
            CreditOfferDeleteEvaluator,
            CreditOfferUpdateEvaluator,
            CreditOfferAcceptEvaluator,
            CreditDealRepayEvaluator,
            CreditDealUpdateEvaluator,
        );
    }

    /// `register_evaluator<EvaluatorType>()`: put an evaluator in its slot.
    pub fn register_evaluator(
        &mut self,
        evaluator: Box<dyn OperationEvaluator>,
    ) -> Result<(), ChainError> {
        let op_type = evaluator.operation_type();
        if op_type >= self.operation_evaluators.len() as u64 {
            return Err(ChainError::Chain(format!(
                "The operation type ({op_type}) must be smaller than the size of _operation_evaluators ({})",
                self.operation_evaluators.len()
            )));
        }
        self.operation_evaluators[op_type as usize] = Some(std::rc::Rc::from(evaluator));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chain_types::impl_ids::{
        AccountBalanceKind, AssetBitassetDataKind, AssetDynamicDataKind, BudgetRecordKind,
        ChainPropertyKind, CollateralBidKind, DynamicGlobalPropertyKind, FbaAccumulatorKind,
        GlobalPropertyKind, WitnessScheduleKind,
    };
    use protocol::types::ids::{AccountKind, AssetKind};
    use protocol::types::object_id::ObjectIdKind;

    #[test]
    fn every_index_is_registered_once() {
        let db = Database::new();
        // A sample of the registered index slots, one per source object file.
        let slots = [
            (AssetKind::SPACE, AssetKind::TYPE),
            (AccountKind::SPACE, AccountKind::TYPE),
            (GlobalPropertyKind::SPACE, GlobalPropertyKind::TYPE),
            (DynamicGlobalPropertyKind::SPACE, DynamicGlobalPropertyKind::TYPE),
            (AssetDynamicDataKind::SPACE, AssetDynamicDataKind::TYPE),
            (AssetBitassetDataKind::SPACE, AssetBitassetDataKind::TYPE),
            (AccountBalanceKind::SPACE, AccountBalanceKind::TYPE),
            (ChainPropertyKind::SPACE, ChainPropertyKind::TYPE),
            (WitnessScheduleKind::SPACE, WitnessScheduleKind::TYPE),
            (BudgetRecordKind::SPACE, BudgetRecordKind::TYPE),
            (FbaAccumulatorKind::SPACE, FbaAccumulatorKind::TYPE),
            (CollateralBidKind::SPACE, CollateralBidKind::TYPE),
        ];
        for (space, type_) in slots {
            assert!(db.get_index(space, type_).is_ok(), "{space}.{type_} is not registered");
        }
        // Registering twice fails.
        let mut db = Database::new();
        assert!(matches!(
            db.add_index::<AssetIndex>(),
            Err(IndexError::AlreadyExists { .. })
        ));
    }

    #[test]
    fn balances_secondary_index_is_attached() {
        let db = Database::new();
        assert!(db.get_secondary_index::<BalancesByAccountIndex>().is_ok());
    }

    #[test]
    fn evaluator_registry_has_a_slot_per_operation() {
        let db = Database::new();
        assert_eq!(db.operation_evaluators.len(), 255);
        // The C++ registers no evaluator for the virtual operations nor for
        // account_transfer.
        let unregistered = [4u64, 9, 42, 44, 46, 51, 53, 74];
        for op in Operation::all_variants() {
            let slot = db.operation_evaluators[op.which() as usize].as_ref();
            if unregistered.contains(&op.which()) {
                assert!(slot.is_none(), "{} has no evaluator", op.which());
            } else {
                let evaluator = slot.unwrap_or_else(|| panic!("{} is registered", op.which()));
                assert_eq!(evaluator.operation_type(), op.which());
            }
        }
    }
}
