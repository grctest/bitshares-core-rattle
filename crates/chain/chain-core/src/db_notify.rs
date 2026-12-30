//! Object-change notifications and impacted accounts, port of
//! `libraries/chain/db_notify.cpp`.
//!
//! The C++ exposes `fc::signal`s (`applied_block`, `on_pending_transaction`,
//! `new_objects`, `changed_objects`, `removed_objects`) that plugins subscribe
//! to. This crate has no signal type, so the notifications are recorded in
//! order in [`Database::notifications`](Database) and can be drained with
//! [`Database::take_notifications`]. That keeps the emission order (and so the
//! order a subscriber would see) observable and testable.
//!
//! Deliberate differences:
//!
//! - The C++ only emits an object signal when a subscriber is connected
//!   (`!new_objects.empty()`); the log records every notification.
//! - The `removed_objects` signal carries the removed objects as pointers; the
//!   log keeps their ids, since a borrowed object cannot be queued.
//! - `operation_get_impacted_accounts` is a visitor over the operation union;
//!   the Rust port matches the same alternatives, with `fee_payer()` as the
//!   default case.

use protocol::auth::authority::add_authority_accounts;
use protocol::auth::compat::FlatSet;
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use protocol::core::transaction::{SignedTransaction, Transaction};
use protocol::types::ids::{
    AccountId, AccountKind, AssetKind, BalanceKind, CallOrderKind, CommitteeMemberKind,
    CreditDealKind, CreditOfferKind, CustomAuthorityKind, ForceSettlementKind, HtlcKind,
    LimitOrderKind, LiquidityPoolKind, OperationHistoryKind, ProposalKind, SametFundKind,
    TicketKind, VestingBalanceKind, WitnessKind, WithdrawPermissionKind, WorkerKind,
};
use protocol::types::object_id::ObjectIdType;

use chain_types::impl_ids::{
    AccountBalanceKind, AccountHistoryKind, AccountStatisticsKind, AssetBitassetDataKind,
    AssetDynamicDataKind, BlindedBalanceKind, BlockSummaryKind, BudgetRecordKind, BuybackKind,
    ChainPropertyKind, CollateralBidKind, CreditDealSummaryKind, DynamicGlobalPropertyKind,
    FbaAccumulatorKind, GlobalPropertyKind, Reserved0Kind, SpecialAuthorityKind,
    TransactionHistoryKind, WitnessScheduleKind,
};

use crate::account::{AccountBalanceObject, AccountObject, AccountStatisticsObject};
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::defi::{CreditDealObject, CreditDealSummaryObject, CreditOfferObject, LiquidityPoolObject, SametFundObject};
use crate::fba::FbaAccumulatorObject;
use crate::governance::{BudgetRecordObject, CommitteeMemberObject, WitnessObject, WitnessScheduleObject, WorkerObject};
use crate::global::{ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject};
use crate::history::{
    AccountHistoryObject, BlockSummaryObject, OperationHistoryObject, TransactionHistoryObject,
};
use crate::htlc::HtlcObject;
use crate::market::{CallOrderObject, CollateralBidObject, ForceSettlementObject, LimitOrderObject};
use crate::misc::{BlindedBalanceObject, BuybackObject, SpecialAuthorityObject};
use crate::prelude::*;
use crate::proposal::ProposalObject;
use crate::ticket::TicketObject;
use crate::vesting::VestingBalanceObject;
use crate::withdraw_permission::WithdrawPermissionObject;

/// One recorded notification, in emission order.
#[derive(Clone, Debug, PartialEq)]
pub enum Notification {
    /// `applied_block(block)`.
    AppliedBlock(SignedBlock),
    /// `on_pending_transaction(tx)`.
    PendingTransaction(SignedTransaction),
    /// `new_objects(ids, impacted_accounts)`.
    NewObjects(Vec<ObjectIdType>, FlatSet<AccountId>),
    /// `changed_objects(ids, impacted_accounts)`.
    ChangedObjects(Vec<ObjectIdType>, FlatSet<AccountId>),
    /// `removed_objects(ids, objects, impacted_accounts)`; the objects are
    /// represented by the same ids (see the module note).
    RemovedObjects(Vec<ObjectIdType>, FlatSet<AccountId>),
}

/// `operation_get_impacted_accounts(op, result, ignore_custom_op_required_auths)`:
/// every account whose state the operation touches.
pub fn operation_get_impacted_accounts(
    op: &Operation,
    result: &mut FlatSet<AccountId>,
    ignore_custom_op_required_auths: bool,
) {
    // The C++ visitor inserts the fee payer for almost every alternative,
    // with the extra accounts below. `htlc_redeemed` and
    // `credit_deal_expired` are the exceptions that insert no fee payer.
    match op {
        Operation::Transfer(op) => {
            result.insert(op.to);
            result.insert(op.fee_payer());
        }
        Operation::AccountCreate(op) => {
            result.insert(op.fee_payer());
            result.insert(op.referrer);
            add_authority_accounts(result, &op.owner);
            add_authority_accounts(result, &op.active);
        }
        Operation::AccountUpdate(op) => {
            result.insert(op.fee_payer());
            if let Some(owner) = &op.owner {
                add_authority_accounts(result, owner);
            }
            if let Some(active) = &op.active {
                add_authority_accounts(result, active);
            }
        }
        Operation::AccountWhitelist(op) => {
            result.insert(op.fee_payer());
            result.insert(op.account_to_list);
        }
        Operation::AssetUpdate(op) => {
            result.insert(op.fee_payer());
            if let Some(new_issuer) = op.new_issuer {
                result.insert(new_issuer);
            }
        }
        Operation::AssetUpdateIssuer(op) => {
            result.insert(op.fee_payer());
            result.insert(op.new_issuer);
        }
        Operation::AssetIssue(op) => {
            result.insert(op.fee_payer());
            result.insert(op.issue_to_account);
        }
        Operation::ProposalCreate(op) => {
            result.insert(op.fee_payer());
            let mut other = Vec::new();
            for proposed_op in &op.proposed_ops {
                // The C++ passes the same set for active and owner; Rust
                // needs two borrows, which are merged back.
                let mut active = FlatSet::new();
                let mut owner = FlatSet::new();
                protocol::core::operations::operation_get_required_authorities(
                    &proposed_op.op,
                    &mut active,
                    &mut owner,
                    &mut other,
                    ignore_custom_op_required_auths,
                );
                for account in active.iter().chain(owner.iter()) {
                    result.insert(*account);
                }
            }
            for authority in &other {
                add_authority_accounts(result, authority);
            }
        }
        Operation::WithdrawPermissionCreate(op) => {
            result.insert(op.fee_payer());
            result.insert(op.authorized_account);
        }
        Operation::WithdrawPermissionUpdate(op) => {
            result.insert(op.fee_payer());
            result.insert(op.authorized_account);
        }
        Operation::WithdrawPermissionClaim(op) => {
            result.insert(op.fee_payer());
            result.insert(op.withdraw_from_account);
        }
        Operation::WithdrawPermissionDelete(op) => {
            result.insert(op.fee_payer());
            result.insert(op.authorized_account);
        }
        Operation::VestingBalanceCreate(op) => {
            result.insert(op.fee_payer());
            result.insert(op.owner);
        }
        Operation::Custom(op) => {
            result.insert(op.fee_payer());
            if !ignore_custom_op_required_auths {
                for account in op.required_auths.iter() {
                    result.insert(*account);
                }
            }
        }
        Operation::OverrideTransfer(op) => {
            result.insert(op.to);
            result.insert(op.from);
            result.insert(op.fee_payer());
        }
        Operation::TransferToBlind(op) => {
            result.insert(op.fee_payer());
            for output in &op.outputs {
                add_authority_accounts(result, &output.owner);
            }
        }
        Operation::BlindTransfer(op) => {
            result.insert(op.fee_payer());
            for input in &op.inputs {
                add_authority_accounts(result, &input.owner);
            }
            for output in &op.outputs {
                add_authority_accounts(result, &output.owner);
            }
        }
        Operation::TransferFromBlind(op) => {
            result.insert(op.fee_payer());
            result.insert(op.to);
            for input in &op.inputs {
                add_authority_accounts(result, &input.owner);
            }
        }
        Operation::HtlcCreate(op) => {
            result.insert(op.fee_payer());
            result.insert(op.to);
        }
        Operation::HtlcRedeemed(op) => {
            result.insert(op.from);
            if op.to != op.redeemer {
                result.insert(op.to);
            }
        }
        Operation::CustomAuthorityCreate(op) => {
            result.insert(op.fee_payer());
            add_authority_accounts(result, &op.auth);
        }
        Operation::CustomAuthorityUpdate(op) => {
            result.insert(op.fee_payer());
            if let Some(new_auth) = &op.new_auth {
                add_authority_accounts(result, new_auth);
            }
        }
        Operation::CreditDealExpired(op) => {
            result.insert(op.offer_owner);
            result.insert(op.borrower);
        }
        _ => {
            result.insert(op.fee_payer());
        }
    }
}

/// `transaction_get_impacted_accs(tx, result, ignore_custom_op_required_auths)`.
pub fn transaction_get_impacted_accs(
    tx: &Transaction,
    result: &mut FlatSet<AccountId>,
    ignore_custom_op_required_auths: bool,
) {
    for op in &tx.operations {
        operation_get_impacted_accounts(op, result, ignore_custom_op_required_auths);
    }
}

fn downcast<'a, T: Object>(obj: &'a dyn Object) -> Option<&'a T> {
    obj.as_any().downcast_ref::<T>()
}

/// `get_relevant_accounts(obj, accounts, ignore_custom_op_required_auths)`:
/// the accounts that a changed object concerns.
fn get_relevant_accounts(
    obj: &dyn Object,
    accounts: &mut FlatSet<AccountId>,
    ignore_custom_op_required_auths: bool,
) {
    let id = obj.id();
    if id.space() == 1 {
        match id.type_() {
            t if t == AccountKind::TYPE => {
                if let Some(account) = downcast::<AccountObject>(obj) {
                    accounts.insert(account.get_id());
                }
            }
            t if t == AssetKind::TYPE => {
                if let Some(asset) = downcast::<AssetObject>(obj) {
                    accounts.insert(asset.issuer);
                }
            }
            t if t == ForceSettlementKind::TYPE => {
                if let Some(settlement) = downcast::<ForceSettlementObject>(obj) {
                    accounts.insert(settlement.owner);
                }
            }
            t if t == CommitteeMemberKind::TYPE => {
                if let Some(member) = downcast::<CommitteeMemberObject>(obj) {
                    accounts.insert(member.committee_member_account);
                }
            }
            t if t == WitnessKind::TYPE => {
                if let Some(witness) = downcast::<WitnessObject>(obj) {
                    accounts.insert(witness.witness_account);
                }
            }
            t if t == LimitOrderKind::TYPE => {
                if let Some(order) = downcast::<LimitOrderObject>(obj) {
                    accounts.insert(order.seller);
                }
            }
            t if t == CallOrderKind::TYPE => {
                if let Some(order) = downcast::<CallOrderObject>(obj) {
                    accounts.insert(order.borrower);
                }
            }
            t if t == ProposalKind::TYPE => {
                if let Some(proposal) = downcast::<ProposalObject>(obj) {
                    transaction_get_impacted_accs(
                        &proposal.proposed_transaction,
                        accounts,
                        ignore_custom_op_required_auths,
                    );
                }
            }
            t if t == OperationHistoryKind::TYPE => {
                if let Some(history) = downcast::<OperationHistoryObject>(obj) {
                    operation_get_impacted_accounts(
                        &history.op,
                        accounts,
                        ignore_custom_op_required_auths,
                    );
                }
            }
            t if t == WithdrawPermissionKind::TYPE => {
                if let Some(permission) = downcast::<WithdrawPermissionObject>(obj) {
                    accounts.insert(permission.withdraw_from_account);
                    accounts.insert(permission.authorized_account);
                }
            }
            t if t == VestingBalanceKind::TYPE => {
                if let Some(balance) = downcast::<VestingBalanceObject>(obj) {
                    accounts.insert(balance.owner);
                }
            }
            t if t == WorkerKind::TYPE => {
                if let Some(worker) = downcast::<WorkerObject>(obj) {
                    accounts.insert(worker.worker_account);
                }
            }
            t if t == HtlcKind::TYPE => {
                if let Some(htlc) = downcast::<HtlcObject>(obj) {
                    accounts.insert(htlc.transfer.from);
                    accounts.insert(htlc.transfer.to);
                }
            }
            t if t == CustomAuthorityKind::TYPE => {
                if let Some(authority) = downcast::<crate::custom_authority::CustomAuthorityObject>(obj) {
                    accounts.insert(authority.account);
                    add_authority_accounts(accounts, &authority.auth);
                }
            }
            t if t == TicketKind::TYPE => {
                if let Some(ticket) = downcast::<TicketObject>(obj) {
                    accounts.insert(ticket.account);
                }
            }
            t if t == SametFundKind::TYPE => {
                if let Some(fund) = downcast::<SametFundObject>(obj) {
                    accounts.insert(fund.owner_account);
                }
            }
            t if t == CreditOfferKind::TYPE => {
                if let Some(offer) = downcast::<CreditOfferObject>(obj) {
                    accounts.insert(offer.owner_account);
                }
            }
            t if t == CreditDealKind::TYPE => {
                if let Some(deal) = downcast::<CreditDealObject>(obj) {
                    accounts.insert(deal.offer_owner);
                    accounts.insert(deal.borrower);
                }
            }
            // null, base, custom, balance and liquidity pool objects have no
            // account (the pool has an owner but the C++ skips it).
            t if t == BalanceKind::TYPE
                || t == LiquidityPoolKind::TYPE
                || t == protocol::types::ids::CustomKind::TYPE
                || t == protocol::types::ids::BaseKind::TYPE
                || t == protocol::types::ids::NullKind::TYPE => {}
            _ => {}
        }
    } else if id.space() == 2 {
        match id.type_() {
            t if t == AccountBalanceKind::TYPE => {
                if let Some(balance) = downcast::<AccountBalanceObject>(obj) {
                    accounts.insert(balance.owner);
                }
            }
            t if t == AccountStatisticsKind::TYPE => {
                if let Some(statistics) = downcast::<AccountStatisticsObject>(obj) {
                    accounts.insert(statistics.owner);
                }
            }
            t if t == TransactionHistoryKind::TYPE => {
                if let Some(history) = downcast::<TransactionHistoryObject>(obj) {
                    transaction_get_impacted_accs(
                        &history.trx.transaction,
                        accounts,
                        ignore_custom_op_required_auths,
                    );
                }
            }
            t if t == AccountHistoryKind::TYPE => {
                if let Some(history) = downcast::<AccountHistoryObject>(obj) {
                    accounts.insert(history.account);
                }
            }
            t if t == BlindedBalanceKind::TYPE => {
                if let Some(balance) = downcast::<BlindedBalanceObject>(obj) {
                    for (account, _) in balance.owner.account_auths.iter() {
                        accounts.insert(*account);
                    }
                }
            }
            t if t == CollateralBidKind::TYPE => {
                if let Some(bid) = downcast::<CollateralBidObject>(obj) {
                    accounts.insert(bid.bidder);
                }
            }
            t if t == CreditDealSummaryKind::TYPE => {
                if let Some(summary) = downcast::<CreditDealSummaryObject>(obj) {
                    accounts.insert(summary.offer_owner);
                    accounts.insert(summary.borrower);
                }
            }
            // The singleton and protocol-only implementation objects concern
            // no account.
            t if t == GlobalPropertyKind::TYPE
                || t == DynamicGlobalPropertyKind::TYPE
                || t == Reserved0Kind::TYPE
                || t == AssetDynamicDataKind::TYPE
                || t == AssetBitassetDataKind::TYPE
                || t == BlockSummaryKind::TYPE
                || t == ChainPropertyKind::TYPE
                || t == WitnessScheduleKind::TYPE
                || t == BudgetRecordKind::TYPE
                || t == SpecialAuthorityKind::TYPE
                || t == BuybackKind::TYPE
                || t == FbaAccumulatorKind::TYPE => {}
            _ => {}
        }
    }
}

impl Database {
    /// `notify_applied_block(block)`.
    pub fn notify_applied_block(&mut self, block: &SignedBlock) {
        self.notifications
            .push(Notification::AppliedBlock(block.clone()));
    }

    /// `notify_on_pending_transaction(tx)`.
    pub fn notify_on_pending_transaction(&mut self, tx: &SignedTransaction) {
        self.notifications
            .push(Notification::PendingTransaction(tx.clone()));
    }

    /// `notify_changed_objects()`: emit the new, changed and removed objects
    /// of the head undo state, each with its impacted accounts.
    pub fn notify_changed_objects(&mut self) {
        if !self.undo_db.enabled() {
            return;
        }
        let head = match self.undo_db.head() {
            Ok(head) => head,
            Err(_) => return,
        };
        let chain_time = self.head_block_time();
        let ignore = crate::hardfork::must_ignore_custom_op_reqd_auths(chain_time);

        // Build the notifications while the head state is borrowed, then
        // record them all at once.
        let pending = {
            let mut pending = Vec::new();

            // New
            let mut new_ids = Vec::with_capacity(head.new_ids.len());
            let mut new_accounts = FlatSet::new();
            for id in &head.new_ids {
                new_ids.push(*id);
                if let Some(object) = self.find_object(*id) {
                    get_relevant_accounts(object, &mut new_accounts, ignore);
                }
            }
            if !new_ids.is_empty() {
                pending.push(Notification::NewObjects(new_ids, new_accounts));
            }

            // Changed
            let mut changed_ids = Vec::with_capacity(head.old_values.len());
            let mut changed_accounts = FlatSet::new();
            for (id, object) in &head.old_values {
                changed_ids.push(*id);
                get_relevant_accounts(object.as_ref(), &mut changed_accounts, ignore);
            }
            if !changed_ids.is_empty() {
                pending.push(Notification::ChangedObjects(changed_ids, changed_accounts));
            }

            // Removed
            let mut removed_ids = Vec::with_capacity(head.removed.len());
            let mut removed_accounts = FlatSet::new();
            for (id, object) in &head.removed {
                removed_ids.push(*id);
                get_relevant_accounts(object.as_ref(), &mut removed_accounts, ignore);
            }
            if !removed_ids.is_empty() {
                pending.push(Notification::RemovedObjects(removed_ids, removed_accounts));
            }

            pending
        };
        self.notifications.extend(pending);
    }

    /// The notifications recorded so far.
    pub fn notifications(&self) -> &[Notification] {
        &self.notifications
    }

    /// Drain the recorded notifications.
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.notifications)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::AssetId;

    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use crate::helpers::TimePointSec;

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn transfer(from: u64, to: u64) -> Operation {
        Operation::Transfer(TransferOperation {
            from: account(from),
            to: account(to),
            ..TransferOperation::default()
        })
    }

    #[test]
    fn transfer_impacts_the_recipient_and_the_fee_payer() {
        let mut result = FlatSet::new();
        operation_get_impacted_accounts(&transfer(1, 2), &mut result, false);
        assert_eq!(result.iter().copied().collect::<Vec<_>>(), vec![account(1), account(2)]);
    }

    #[test]
    fn custom_operation_respects_the_ignore_flag() {
        use protocol::ops::transfer::CustomOperation;
        let op = Operation::Custom(CustomOperation {
            payer: account(1),
            required_auths: [account(2), account(3)].into_iter().collect(),
            ..CustomOperation::default()
        });
        let mut result = FlatSet::new();
        operation_get_impacted_accounts(&op, &mut result, false);
        assert_eq!(result.len(), 3);
        let mut result = FlatSet::new();
        operation_get_impacted_accounts(&op, &mut result, true);
        assert_eq!(result.iter().copied().collect::<Vec<_>>(), vec![account(1)]);
    }

    #[test]
    fn htlc_redeemed_does_not_add_the_fee_payer() {
        use protocol::ops::htlc::HtlcRedeemedOperation;
        let op = Operation::HtlcRedeemed(HtlcRedeemedOperation {
            from: account(1),
            to: account(2),
            redeemer: account(3),
            ..HtlcRedeemedOperation::default()
        });
        let mut result = FlatSet::new();
        operation_get_impacted_accounts(&op, &mut result, false);
        assert_eq!(result.iter().copied().collect::<Vec<_>>(), vec![account(1), account(2)]);

        // When the recipient redeems, its id is already covered: the C++
        // inserts `to` only when it differs from `redeemer`.
        let op = Operation::HtlcRedeemed(HtlcRedeemedOperation {
            from: account(1),
            to: account(2),
            redeemer: account(2),
            ..HtlcRedeemedOperation::default()
        });
        let mut result = FlatSet::new();
        operation_get_impacted_accounts(&op, &mut result, false);
        assert_eq!(result.iter().copied().collect::<Vec<_>>(), vec![account(1)]);
    }

    #[test]
    fn relevant_accounts_of_protocol_objects() {
        let mut asset = AssetObject::default();
        asset.issuer = account(7);
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&asset, &mut accounts, false);
        assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(7)]);

        // Balance objects are free from any accounts.
        let balance = crate::balance::BalanceObject::default();
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&balance, &mut accounts, false);
        assert!(accounts.is_empty());

        // A limit order concerns its seller.
        let mut order = LimitOrderObject::default();
        order.seller = account(4);
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&order, &mut accounts, false);
        assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(4)]);

        // A liquidity pool has an owner but the C++ skips it.
        let pool = LiquidityPoolObject::default();
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&pool, &mut accounts, false);
        assert!(accounts.is_empty());
    }

    #[test]
    fn relevant_accounts_of_implementation_objects() {
        let mut balance = AccountBalanceObject::default();
        balance.owner = account(3);
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&balance, &mut accounts, false);
        assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(3)]);

        let mut summary = CreditDealSummaryObject::default();
        summary.offer_owner = account(1);
        summary.borrower = account(2);
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&summary, &mut accounts, false);
        assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(1), account(2)]);

        // The dynamic global property concerns nobody.
        let mut accounts = FlatSet::new();
        get_relevant_accounts(&DynamicGlobalPropertyObject::default(), &mut accounts, false);
        assert!(accounts.is_empty());
    }

    fn test_database() -> Database {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(100);
        })
        .unwrap();
        db.create::<AccountObject, _>(|account| account.name = "alice".to_string())
            .unwrap();
        db
    }

    #[test]
    fn applied_block_and_pending_transaction_are_recorded_in_order() {
        let mut db = test_database();
        let trx = SignedTransaction::default();
        db.notify_on_pending_transaction(&trx);
        let block = SignedBlock::default();
        db.notify_applied_block(&block);

        let notifications = db.notifications();
        assert_eq!(notifications.len(), 2);
        assert!(matches!(&notifications[0], Notification::PendingTransaction(tx) if *tx == trx));
        assert!(matches!(&notifications[1], Notification::AppliedBlock(b) if *b == block));

        let taken = db.take_notifications();
        assert_eq!(taken.len(), 2);
        assert!(db.notifications().is_empty());
    }

    #[test]
    fn changed_objects_reports_new_changed_and_removed_in_order() {
        let mut db = test_database();
        let session = db.start_undo_session(false);

        // A new account: new.
        let created = db
            .create::<AccountObject, _>(|account| account.name = "bob".to_string())
            .unwrap();
        // An existing account, modified.
        let existing = ObjectIdType::new(1, 2, 0).unwrap();
        db.modify::<AccountObject, _>(existing, |account| {
            account.name = "alice2".to_string();
        })
        .unwrap();
        // And one created then removed in the same session: it cancels, so
        // neither a new nor a removed id is reported for it.
        let removed = db
            .create::<AccountObject, _>(|account| account.name = "carol".to_string())
            .unwrap();
        db.remove(removed).unwrap();

        db.notify_changed_objects();
        let notifications = db.notifications();
        assert_eq!(notifications.len(), 2);
        match &notifications[0] {
            Notification::NewObjects(ids, accounts) => {
                assert_eq!(ids, &vec![created]);
                assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(1)]);
            }
            other => panic!("expected new objects, got {other:?}"),
        }
        match &notifications[1] {
            Notification::ChangedObjects(ids, accounts) => {
                assert_eq!(ids, &vec![existing]);
                // The old value of the account is notified.
                assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(0)]);
            }
            other => panic!("expected changed objects, got {other:?}"),
        }

        db.undo_session(session).unwrap();
    }

    #[test]
    fn removed_objects_are_notified() {
        let mut db = test_database();
        let session = db.start_undo_session(false);
        let existing = ObjectIdType::new(1, 2, 0).unwrap();
        db.remove(existing).unwrap();
        db.notify_changed_objects();
        match &db.notifications()[0] {
            Notification::RemovedObjects(ids, accounts) => {
                assert_eq!(ids, &vec![existing]);
                assert_eq!(accounts.iter().copied().collect::<Vec<_>>(), vec![account(0)]);
            }
            other => panic!("expected removed objects, got {other:?}"),
        }
        db.undo_session(session).unwrap();
    }

    #[test]
    fn no_notifications_without_undo_state() {
        let mut db = test_database();
        // The creates above left a committed undo state, so drop it first.
        while db.undo_db.size() > 0 {
            db.pop_undo().unwrap();
        }
        db.notify_changed_objects();
        assert!(db.notifications().is_empty());
    }
}
