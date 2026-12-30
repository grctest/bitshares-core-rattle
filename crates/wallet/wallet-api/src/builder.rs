//! Transaction builder.
//!
//! Ports `wallet_builder.cpp`: a table of in-progress signed transactions,
//! keyed by a handle, that the CLI fills with operations and then signs,
//! previews or proposes.

use protocol::ops::common::TimePointSec;
use protocol::asset::asset::Asset;
use protocol::core::operations::{OpWrapper, Operation};
use protocol::core::proposal::ProposalCreateOperation;
use protocol::core::transaction::{SignedTransaction, Transaction};

use crate::error::{WalletError, WalletResult};
use crate::objects::MAX_DEPTH;
use crate::remote::RemoteNode;
use crate::wallet::WalletApi;

impl<R: RemoteNode> WalletApi<R> {
    /// `begin_builder_transaction`: a new handle and an empty transaction.
    pub fn begin_builder_transaction(&mut self) -> u32 {
        let handle = self
            .builder_transactions
            .keys()
            .next_back()
            .map(|last| last + 1)
            .unwrap_or(0);
        self.builder_transactions
            .insert(handle, SignedTransaction::default());
        handle
    }

    /// `add_operation_to_builder_transaction`.
    pub fn add_operation_to_builder_transaction(
        &mut self,
        handle: u32,
        op: Operation,
    ) -> WalletResult<()> {
        let tx = self
            .builder_transactions
            .get_mut(&handle)
            .ok_or(WalletError::BuilderNotFound(handle))?;
        tx.transaction.operations.push(op);
        Ok(())
    }

    /// `replace_operation_in_builder_transaction`.
    pub fn replace_operation_in_builder_transaction(
        &mut self,
        handle: u32,
        operation_index: u32,
        new_op: Operation,
    ) -> WalletResult<()> {
        let tx = self
            .builder_transactions
            .get_mut(&handle)
            .ok_or(WalletError::BuilderNotFound(handle))?;
        let count = tx.transaction.operations.len();
        if operation_index as usize >= count {
            return Err(WalletError::OperationIndexOutOfRange {
                handle,
                index: operation_index,
                count,
            });
        }
        tx.transaction.operations[operation_index as usize] = new_op;
        Ok(())
    }

    /// `set_fees_on_builder_transaction`: fill every operation's fee and
    /// return the total.
    pub fn set_fees_on_builder_transaction(
        &mut self,
        handle: u32,
        fee_asset_symbol: &str,
    ) -> WalletResult<Asset> {
        if !self.builder_transactions.contains_key(&handle) {
            return Err(WalletError::BuilderNotFound(handle));
        }
        let fee_asset = self.remote.get_asset_object(fee_asset_symbol)?;
        let fees = self.remote.get_current_fees()?;
        let mut total_fee = fee_asset.amount(0)?;
        let core_asset_id = protocol::types::ids::AssetId::default();
        let fee_asset_id = crate::objects::asset_id(&fee_asset)?;
        let operations: Vec<Operation> = self.builder_transactions[&handle]
            .transaction
            .operations
            .clone();
        let mut priced: Vec<Operation> = Vec::new();
        if fee_asset_id != core_asset_id {
            let exchange_rate = fee_asset
                .options()?
                .index("core_exchange_rate")?
                .clone();
            for mut op in operations {
                let fee = fees.set_fee_with_price(&mut op, &exchange_rate)?;
                total_fee = add_asset(total_fee, fee)?;
                priced.push(op);
            }
            // The fee pool must cover the total.
            let dynamic_id = fee_asset.dynamic_asset_data_id()?;
            let objects = self.remote.get_objects(&[dynamic_id])?;
            if let Some(Some(object)) = objects.into_iter().next() {
                if let Some(pool) = object.get_object().ok().and_then(|o| o.get("fee_pool")) {
                    let pool_amount = pool
                        .as_int64()
                        .or_else(|_| pool.as_uint64().map(|value| value as i64))
                        .unwrap_or(0);
                    if total_fee.amount.value() > pool_amount {
                        return Err(WalletError::Assert(format!(
                            "Cannot pay fees in {}, as this asset's fee pool is insufficiently funded.",
                            fee_asset.symbol()?
                        )));
                    }
                }
            }
        } else {
            for mut op in operations {
                let fee = fees.set_fee(&mut op)?;
                total_fee = add_asset(total_fee, fee)?;
                priced.push(op);
            }
        }
        self.builder_transactions
            .get_mut(&handle)
            .expect("handle checked above")
            .transaction
            .operations = priced;
        Ok(total_fee)
    }

    /// `preview_builder_transaction`.
    pub fn preview_builder_transaction(&self, handle: u32) -> WalletResult<Transaction> {
        let tx = self
            .builder_transactions
            .get(&handle)
            .ok_or(WalletError::BuilderNotFound(handle))?;
        Ok(tx.transaction.clone())
    }

    /// `sign_builder_transaction`.
    pub fn sign_builder_transaction(
        &mut self,
        handle: u32,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        if !self.builder_transactions.contains_key(&handle) {
            return Err(WalletError::BuilderNotFound(handle));
        }
        let tx = self.builder_transactions[&handle].clone();
        let signed = self.sign_transaction(tx, broadcast)?;
        self.builder_transactions.insert(handle, signed.clone());
        Ok(signed)
    }

    /// `sign_builder_transaction2`.
    pub fn sign_builder_transaction2(
        &mut self,
        handle: u32,
        signing_keys: &[protocol::types::public_key::PublicKeyType],
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        if !self.builder_transactions.contains_key(&handle) {
            return Err(WalletError::BuilderNotFound(handle));
        }
        let tx = self.builder_transactions[&handle].clone();
        let signed = self.sign_transaction2(tx, signing_keys, broadcast)?;
        self.builder_transactions.insert(handle, signed.clone());
        Ok(signed)
    }

    /// `propose_builder_transaction`: propose as account `1.2.0`.
    pub fn propose_builder_transaction(
        &mut self,
        handle: u32,
        expiration: TimePointSec,
        review_period_seconds: u32,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        self.propose_builder_transaction2(
            handle,
            "1.2.0",
            expiration,
            review_period_seconds,
            broadcast,
        )
    }

    /// `propose_builder_transaction2`: wrap the operations in a proposal.
    pub fn propose_builder_transaction2(
        &mut self,
        handle: u32,
        account_name_or_id: &str,
        expiration: TimePointSec,
        review_period_seconds: u32,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        if !self.builder_transactions.contains_key(&handle) {
            return Err(WalletError::BuilderNotFound(handle));
        }
        let account = self.remote.get_account_object(account_name_or_id)?;
        let account_id = protocol::types::ids::AccountId::parse(&account.id()?)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        let mut pcop = ProposalCreateOperation {
            fee_paying_account: account_id,
            expiration_time: expiration,
            ..ProposalCreateOperation::default()
        };
        pcop.proposed_ops = self.builder_transactions[&handle]
            .transaction
            .operations
            .iter()
            .map(|op| OpWrapper { op: op.clone() })
            .collect();
        if review_period_seconds != 0 {
            pcop.review_period_seconds = Some(review_period_seconds);
        }
        let mut op = Operation::ProposalCreate(pcop);
        self.remote.get_current_fees()?.set_fee(&mut op)?;
        let mut tx = SignedTransaction::default();
        tx.transaction.operations = vec![op];
        let signed = self.sign_transaction(tx, broadcast)?;
        self.builder_transactions.insert(handle, signed.clone());
        Ok(signed)
    }

    /// `remove_builder_transaction`.
    pub fn remove_builder_transaction(&mut self, handle: u32) -> WalletResult<()> {
        self.builder_transactions
            .remove(&handle)
            .map(|_| ())
            .ok_or(WalletError::BuilderNotFound(handle))
    }
}

fn add_asset(a: Asset, b: Asset) -> WalletResult<Asset> {
    if a.asset_id != b.asset_id {
        return Err(WalletError::Assert(
            "cannot add amounts of different assets".to_string(),
        ));
    }
    let sum = a
        .amount
        .value()
        .checked_add(b.amount.value())
        .ok_or_else(|| WalletError::Assert("asset amount overflows".to_string()))?;
    Ok(Asset::new(sum, a.asset_id))
}
