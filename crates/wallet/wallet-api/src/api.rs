//! The wallet's JSON API surface.
//!
//! Ports the methods of `wallet_api` that the C++ splits across
//! `wallet.cpp`, `wallet_account.cpp`, `wallet_asset.cpp`,
//! `wallet_transfer.cpp` and `wallet_voting.cpp`. Every method that reads the
//! chain goes through [`RemoteNode`]; every method that changes it builds an
//! operation, fills the fees and signs the transaction.
//!
//! Methods that need chain object types or APIs this workspace does not have
//! are deferred; `docs` in the crate report lists them.

use std::collections::{BTreeMap, BTreeSet};

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use protocol::asset::asset::{Asset, Price as AssetPrice, PriceFeed, ShareType};
use protocol::asset::asset_ops::{
    AssetClaimPoolOperation, AssetCreateOperation, AssetGlobalSettleOperation, AssetOptions,
    AssetPublishFeedOperation, AssetUpdateBitassetOperation, AssetUpdateFeedProducersOperation,
    AssetUpdateIssuerOperation, AssetUpdateOperation, BitassetOptions,
};
use protocol::asset::fee_schedule::{FeeParameters, FeeSchedule as ProtocolFeeSchedule};
use protocol::asset::market::{
    BidCollateralOperation, CallOrderUpdateOperation, LimitOrderCancelOperation,
    LimitOrderCreateOperation,
};
use protocol::auth::account::{
    AccountCreateOperation, AccountOptions, AccountUpdateOperation, AccountUpgradeOperation,
    AccountWhitelistOperation,
};
use protocol::auth::authority::Authority;
use protocol::chain_params::chain_parameters::ChainParameters as ChainParametersObject;
use protocol::core::base::SignatureType;
use protocol::core::operations::{AssetIssueOperation, OpWrapper, Operation};
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::ops::chain_parameters::ChainParameters as ChainParametersOperation;
use protocol::ops::common::{CharVector, Extension, TimePointSec};
use protocol::ops::governance::{
    BurnWorkerInitializer, CommitteeMemberCreateOperation,
    CommitteeMemberUpdateGlobalParametersOperation, RefundWorkerInitializer,
    VestingBalanceWorkerInitializer, WitnessCreateOperation, WitnessUpdateOperation,
    WorkerCreateOperation, WorkerInitializer,
};
use protocol::ops::memo::MemoData;
use protocol::ops::transfer::{CustomOperation, OverrideTransferOperation};
use protocol::ops::htlc::{
    Hash160Value, HtlcAdditionalOptions, HtlcCreateOperation, HtlcExtendOperation, HtlcHash,
    HtlcRedeemOperation, Ripemd160Value, Sha1Value, Sha256Value,
};
use protocol::ops::misc::BalanceClaimOperation;
use protocol::ops::transfer::TransferOperation;
use protocol::ops::vesting::VestingBalanceWithdrawOperation;
use protocol::core::transaction::SignedTransaction;
use protocol::types::address::Address;
use protocol::types::config::PROXY_TO_SELF_ACCOUNT;
use protocol::types::ids::{
    AccountId, AssetId, CommitteeMemberId, HtlcId, LimitOrderId, VestingBalanceId, WitnessId,
};
use protocol::types::public_key::PublicKeyType;
use platform_crypto::secp256k1::SecretKey;

use crate::error::{WalletError, WalletResult};
use crate::keys::{
    public_key_address, derive_owner_keys_from_brain_key, private_key_from_wif,
    public_key_from_secret, pts_address, sha512,
};
use crate::objects::{
    AccountObject, AssetObject, BalanceObject, BlockObject, BucketObject, CallOrderObject,
    CollateralBidObject, CommitteeMemberObject, ExtendedAssetObject, ForceSettlementObject,
    FullAccountObject, JsonObject, LimitOrderObject, OperationHistoryObject, OrderBookObject,
    VestingBalanceObject, WitnessObject, MAX_DEPTH,
};
use crate::operation_printer::{OperationContext, OperationPrinter};
use crate::remote::{maybe_id, FeeSchedule, Price, RemoteNode};
use crate::results::OperationDetail;
use crate::time::{approximate_relative_time_string, format_iso_time, now_seconds, parse_iso_time};
use crate::wallet::{now, HeadBlock, WalletApi};

/// The `account_whitelist_operation::account_listing` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountListing {
    /// 0: no listing.
    NoListing = 0,
    /// 1: white-listed.
    WhiteListed = 1,
    /// 2: black-listed.
    BlackListed = 2,
    /// 3: both.
    WhiteAndBlackListed = 3,
}

impl AccountListing {
    /// From the C++ enumerator value.
    pub fn from_value(value: u8) -> WalletResult<Self> {
        match value {
            0 => Ok(AccountListing::NoListing),
            1 => Ok(AccountListing::WhiteListed),
            2 => Ok(AccountListing::BlackListed),
            3 => Ok(AccountListing::WhiteAndBlackListed),
            other => Err(WalletError::InvalidArgument(format!(
                "unknown account listing {other}"
            ))),
        }
    }

    /// The C++ enumerator value.
    pub fn value(self) -> u8 {
        self as u8
    }
}

/// The chain id of the wallet, as a hex string.
fn popcount(value: u64) -> u32 {
    value.count_ones()
}

fn field_string(object: &VariantObject, field: &str) -> WalletResult<String> {
    Ok(object
        .index(field)
        .map_err(|_| WalletError::InvalidWalletFile(format!("missing field '{field}'")))?
        .as_string()?)
}

impl<R: RemoteNode> OperationContext for WalletApi<R> {
    fn account_name(&self, id: &AccountId) -> String {
        self.remote
            .get_account_object(&id.to_string())
            .and_then(|account| account.name())
            .unwrap_or_else(|_| id.to_string())
    }

    fn asset_symbol(&self, id: &AssetId) -> String {
        self.remote
            .get_asset_object(&id.to_string())
            .and_then(|asset| asset.symbol())
            .unwrap_or_else(|_| id.to_string())
    }

    fn asset_precision(&self, id: &AssetId) -> u8 {
        self.remote
            .get_asset_object(&id.to_string())
            .and_then(|asset| asset.precision())
            .unwrap_or(0)
    }

    fn is_locked(&self) -> bool {
        WalletApi::is_locked(self)
    }

    fn read_memo(&self, memo: &protocol::ops::memo::MemoData) -> String {
        WalletApi::read_memo(self, memo).unwrap_or_default()
    }
}

impl<R: RemoteNode> WalletApi<R> {
    /// An account id from a name or id.
    pub fn account_id(&self, name_or_id: &str) -> WalletResult<AccountId> {
        let text = self.remote.get_account_id(name_or_id)?;
        AccountId::parse(&text).map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// An asset id from a symbol or id.
    pub fn asset_id(&self, symbol_or_id: &str) -> WalletResult<AssetId> {
        let text = self.remote.get_asset_id(symbol_or_id)?;
        AssetId::parse(&text).map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// An asset object from a symbol or id.
    pub fn asset_object(&self, symbol_or_id: &str) -> WalletResult<AssetObject> {
        self.remote.get_asset_object(symbol_or_id)
    }

    /// Fill the fees of every operation, validate, and sign.
    pub fn finish_transaction(
        &mut self,
        mut tx: protocol::core::transaction::SignedTransaction,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let fees = self.remote.get_current_fees()?;
        for op in tx.transaction.operations.iter_mut() {
            fees.set_fee(op)?;
        }
        tx.validate()
            .map_err(|error| WalletError::Assert(error.to_string()))?;
        self.sign_transaction(tx, broadcast)
    }

    /// One operation as a signed transaction.
    pub fn do_operation(
        &mut self,
        op: Operation,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let mut tx = protocol::core::transaction::SignedTransaction::default();
        tx.transaction.operations.push(op);
        self.finish_transaction(tx, broadcast)
    }

    /// `wallet_api::info`.
    pub fn info(&self) -> WalletResult<Variant> {
        let chain = self.remote.get_chain_properties()?;
        let global = self.remote.get_global_properties()?;
        let dynamic = self.remote.get_dynamic_global_properties()?;
        let dynamic_object = dynamic.get_object()?;
        let head_block_number = dynamic_object
            .index("head_block_number")
            .map_err(|_| WalletError::InvalidWalletFile("dynamic properties".into()))?
            .as_uint64()? as u32;
        let head_block_id = field_string(dynamic_object, "head_block_id")?;
        let time_text = field_string(dynamic_object, "time")?;
        let time = parse_iso_time(&time_text)?;
        let next_maintenance_text = field_string(dynamic_object, "next_maintenance_time")?;
        let next_maintenance = parse_iso_time(&next_maintenance_text)?;
        let recent_slots = dynamic_object
            .get("recent_slots_filled")
            .and_then(|value| {
                value
                    .as_uint64()
                    .ok()
                    .or_else(|| value.as_string().ok()?.parse().ok())
            })
            .unwrap_or(0);
        let participation = 100.0 * popcount(recent_slots) as f64 / 128.0;
        let global_object = global.get_object()?;
        let chain_object = chain.get_object()?;
        let mut result = MutableVariantObject::new();
        result.set("head_block_num", Variant::uint64(head_block_number as u64));
        result.set("head_block_id", Variant::string(head_block_id));
        result.set(
            "head_block_age",
            Variant::string(approximate_relative_time_string(
                time,
                now_seconds(),
                " old",
            )),
        );
        result.set(
            "next_maintenance_time",
            Variant::string(approximate_relative_time_string(
                next_maintenance,
                now_seconds(),
                "",
            )),
        );
        result.set(
            "chain_id",
            chain_object
                .get("chain_id")
                .cloned()
                .unwrap_or_else(|| Variant::string(self.chain_id.clone())),
        );
        result.set("participation", Variant::string(format!("{participation:.2}")));
        result.set(
            "active_witnesses",
            global_object
                .get("active_witnesses")
                .cloned()
                .unwrap_or_else(|| Variant::array(Vec::new())),
        );
        result.set(
            "active_committee_members",
            global_object
                .get("active_committee_members")
                .cloned()
                .unwrap_or_else(|| Variant::array(Vec::new())),
        );
        Ok(result.as_variant())
    }

    /// `wallet_api::about`.
    pub fn about(&self) -> VariantObject {
        use util_misc::git_revision::{
            GIT_REVISION_DESCRIPTION, GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP,
        };
        let mut client_version = GIT_REVISION_DESCRIPTION.to_string();
        if let Some(position) = client_version.find('/') {
            client_version = client_version[position + 1..].to_string();
        }
        let mut result = MutableVariantObject::new();
        result.set("client_version", Variant::string(client_version));
        result.set("graphene_revision", Variant::string(GIT_REVISION_SHA));
        result.set(
            "graphene_revision_age",
            Variant::string(approximate_relative_time_string(
                GIT_REVISION_UNIX_TIMESTAMP,
                now_seconds(),
                "",
            )),
        );
        result.set("fc_revision", Variant::string(GIT_REVISION_SHA));
        result.set(
            "fc_revision_age",
            Variant::string(approximate_relative_time_string(
                GIT_REVISION_UNIX_TIMESTAMP,
                now_seconds(),
                "",
            )),
        );
        result.set("compile_date", Variant::string("compiled on unknown at unknown"));
        result.set("boost_version", Variant::string("n/a"));
        result.set("openssl_version", Variant::string("n/a"));
        result.set("build", Variant::string("linux 64-bit"));
        result.into()
    }

    /// `wallet_api::get_chain_properties`.
    pub fn get_chain_properties(&self) -> WalletResult<Variant> {
        self.remote.get_chain_properties()
    }

    /// `wallet_api::get_global_properties`.
    pub fn get_global_properties(&self) -> WalletResult<Variant> {
        self.remote.get_global_properties()
    }

    /// `wallet_api::get_dynamic_global_properties`.
    pub fn get_dynamic_global_properties(&self) -> WalletResult<Variant> {
        self.remote.get_dynamic_global_properties()
    }

    /// `wallet_api::get_block`.
    pub fn get_block(&self, num: u32) -> WalletResult<Option<BlockObject>> {
        match self.remote.get_block(num)? {
            Some(block) if !block.is_null() => Ok(Some(BlockObject::from_variant(&block)?)),
            _ => Ok(None),
        }
    }

    /// `wallet_api::get_account_count`.
    pub fn get_account_count(&self) -> WalletResult<u64> {
        self.remote.get_account_count()
    }

    /// `wallet_api::get_asset_count`.
    pub fn get_asset_count(&self) -> WalletResult<u64> {
        self.remote.get_asset_count()
    }

    /// `wallet_api::list_my_accounts`.
    pub fn list_my_accounts(&self) -> Vec<AccountObject> {
        self.wallet.my_accounts.clone()
    }

    /// `wallet_api::list_accounts`.
    pub fn list_accounts(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<(String, String)>> {
        self.remote.lookup_accounts(lowerbound, limit)
    }

    /// `wallet_api::list_account_balances`.
    pub fn list_account_balances(&self, account_name_or_id: &str) -> WalletResult<Vec<Asset>> {
        self.remote.get_account_balances(account_name_or_id, &[])
    }

    /// `wallet_api::list_assets`.
    pub fn list_assets(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<AssetObject>> {
        self.remote
            .list_assets(lowerbound, limit)?
            .iter()
            .map(AssetObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_account`.
    pub fn get_account(&self, account_name_or_id: &str) -> WalletResult<AccountObject> {
        self.remote.get_account_object(account_name_or_id)
    }

    /// `wallet_api::get_account_id`.
    pub fn get_account_id(&self, account_name_or_id: &str) -> WalletResult<AccountId> {
        self.account_id(account_name_or_id)
    }

    /// `wallet_api::get_asset`.
    pub fn get_asset(&self, asset_symbol_or_id: &str) -> WalletResult<ExtendedAssetObject> {
        let asset = self.remote.get_asset_object(asset_symbol_or_id)?;
        Ok(ExtendedAssetObject(asset.0))
    }

    /// `wallet_api::get_asset_id`.
    pub fn get_asset_id(&self, asset_symbol_or_id: &str) -> WalletResult<AssetId> {
        self.asset_id(asset_symbol_or_id)
    }

    /// `wallet_api::get_bitasset_data`.
    pub fn get_bitasset_data(&self, asset_symbol_or_id: &str) -> WalletResult<Variant> {
        let asset = self.remote.get_asset_object(asset_symbol_or_id)?;
        let bitasset_id = asset.bitasset_data_id().ok_or_else(|| {
            WalletError::Assert(format!(
                "{} is not a market-issued asset",
                asset_symbol_or_id
            ))
        })?;
        let objects = self.remote.get_objects(&[bitasset_id])?;
        match objects.into_iter().next() {
            Some(Some(object)) if !object.is_null() => Ok(object),
            _ => Err(WalletError::Assert(format!(
                "bitasset data of {asset_symbol_or_id} not found"
            ))),
        }
    }

    /// `wallet_api::get_full_account`.
    pub fn get_full_account(&self, name_or_id: &str) -> WalletResult<FullAccountObject> {
        let accounts = self.remote.get_full_accounts(&[name_or_id.to_string()], false)?;
        accounts
            .into_iter()
            .next()
            .map(|(_, account)| FullAccountObject::from_variant(&account))
            .unwrap_or_else(|| {
                Err(WalletError::AccountNotFound(name_or_id.to_string()))
            })
    }

    /// `wallet_api::get_object`.
    pub fn get_object(&self, id: &str) -> WalletResult<Variant> {
        let objects = self.remote.get_objects(&[id.to_string()])?;
        match objects.into_iter().next() {
            Some(Some(object)) if !object.is_null() => Ok(object),
            _ => Err(WalletError::Assert(format!("object {id} not found"))),
        }
    }

    /// `wallet_api::is_public_key_registered`.
    pub fn is_public_key_registered(&self, public_key: &str) -> WalletResult<bool> {
        self.remote.is_public_key_registered(public_key)
    }

    /// `wallet_api::get_key_references`.
    pub fn get_key_references(&self, keys: &[PublicKeyType]) -> WalletResult<Vec<Vec<String>>> {
        self.remote.get_key_references(keys)
    }

    /// `wallet_api::get_limit_orders`.
    pub fn get_limit_orders(
        &self,
        a: &str,
        b: &str,
        limit: u32,
    ) -> WalletResult<Vec<LimitOrderObject>> {
        self.remote
            .get_limit_orders(a, b, limit)?
            .iter()
            .map(LimitOrderObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_call_orders`.
    pub fn get_call_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<CallOrderObject>> {
        self.remote
            .get_call_orders(a, limit)?
            .iter()
            .map(CallOrderObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_settle_orders`.
    pub fn get_settle_orders(
        &self,
        a: &str,
        limit: u32,
    ) -> WalletResult<Vec<ForceSettlementObject>> {
        self.remote
            .get_settle_orders(a, limit)?
            .iter()
            .map(ForceSettlementObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_collateral_bids`.
    pub fn get_collateral_bids(
        &self,
        a: &str,
        limit: u32,
        start: u32,
    ) -> WalletResult<Vec<CollateralBidObject>> {
        self.remote
            .get_collateral_bids(a, limit, start)?
            .iter()
            .map(CollateralBidObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_account_limit_orders`.
    pub fn get_account_limit_orders(
        &self,
        name_or_id: &str,
        base: &str,
        quote: &str,
        limit: u32,
        ostart_id: Option<String>,
        ostart_price: Option<Variant>,
    ) -> WalletResult<Vec<LimitOrderObject>> {
        self.remote
            .get_account_limit_orders(name_or_id, base, quote, limit, ostart_id, ostart_price)?
            .iter()
            .map(LimitOrderObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_order_book`.
    pub fn get_order_book(
        &self,
        base: &str,
        quote: &str,
        limit: u32,
    ) -> WalletResult<OrderBookObject> {
        OrderBookObject::from_variant(&self.remote.get_order_book(base, quote, limit)?)
    }

    /// `wallet_api::get_market_history`.
    pub fn get_market_history(
        &self,
        symbol1: &str,
        symbol2: &str,
        bucket: u32,
        start: u32,
        end: u32,
    ) -> WalletResult<Vec<BucketObject>> {
        self.remote
            .get_market_history(symbol1, symbol2, bucket, start, end)?
            .iter()
            .map(BucketObject::from_variant)
            .collect()
    }

    /// `wallet_api::get_account_history`: page through the history API.
    pub fn get_account_history(&self, name: &str, limit: u32) -> WalletResult<Vec<OperationDetail>> {
        let mut result: Vec<OperationDetail> = Vec::new();
        let mut limit = limit;
        while limit > 0 {
            let mut skip_first_row = false;
            let mut start: u64 = 0;
            if let Some(last) = result.last() {
                start = history_instance(&last.op.id()?);
                if start == 0 {
                    break;
                }
                start -= 1;
                if start == 0 {
                    start = 1;
                    skip_first_row = true;
                }
            }
            let default_page_size = 100u32;
            let page_limit = if skip_first_row {
                default_page_size.min(limit.saturating_add(1))
            } else {
                default_page_size.min(limit)
            };
            let current = self.remote.get_account_history(
                name,
                &format_object_id(11, 0),
                page_limit,
                &format_object_id(11, start),
            )?;
            let mut first_row = true;
            for entry in &current {
                if first_row {
                    first_row = false;
                    if skip_first_row {
                        continue;
                    }
                }
                let history = OperationHistoryObject::from_variant(entry)?;
                let op = crate::results::history_operation(&history);
                let printer = OperationPrinter {
                    context: self,
                    result: history.get("result"),
                    block_num: history.block_num()?,
                    last_irreversible_block_num: 0,
                };
                let (memo, description) = match op {
                    Some(op) => {
                        let printed = printer.print(&op);
                        (printed.memo, printed.description)
                    }
                    None => (String::new(), String::new()),
                };
                result.push(OperationDetail {
                    memo,
                    description,
                    op: history,
                });
            }
            if current.len() < page_limit as usize {
                break;
            }
            limit = limit.saturating_sub(current.len() as u32);
            if skip_first_row {
                limit += 1;
            }
        }
        Ok(result)
    }

    /// `wallet_api::get_relative_account_history`.
    pub fn get_relative_account_history(
        &self,
        name: &str,
        stop: u32,
        limit: u32,
        start: u32,
    ) -> WalletResult<Vec<OperationDetail>> {
        let mut result = Vec::new();
        let account = self.remote.get_account_object(name)?;
        let statistics_id = account.statistics()?;
        let statistics = self.get_object(&statistics_id)?;
        let statistics = statistics.get_object()?;
        let total_ops = statistics
            .get("total_ops")
            .map(|value| value.as_uint64().unwrap_or(0) as u32)
            .unwrap_or(0);
        let mut start = if start == 0 {
            total_ops
        } else {
            start.min(total_ops)
        };
        let mut limit = limit;
        let default_page_size = 100u32;
        while limit > 0 {
            let page_size = default_page_size.min(limit);
            let current = self
                .remote
                .get_relative_account_history(name, stop, page_size, start)?;
            for entry in &current {
                let history = OperationHistoryObject::from_variant(entry)?;
                let op = crate::results::history_operation(&history);
                let printer = OperationPrinter {
                    context: self,
                    result: history.get("result"),
                    block_num: history.block_num()?,
                    last_irreversible_block_num: 0,
                };
                let (memo, description) = match op {
                    Some(op) => {
                        let printed = printer.print(&op);
                        (printed.memo, printed.description)
                    }
                    None => (String::new(), String::new()),
                };
                result.push(OperationDetail {
                    memo,
                    description,
                    op: history,
                });
            }
            if current.len() < page_size as usize {
                break;
            }
            limit = limit.saturating_sub(page_size);
            start = start.saturating_sub(page_size);
            if start == 0 {
                break;
            }
        }
        Ok(result)
    }

    /// `wallet_api::transfer`.
    pub fn transfer(
        &mut self,
        from: &str,
        to: &str,
        amount: &str,
        asset_symbol: &str,
        memo: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let asset = self.remote.get_asset_object(asset_symbol)?;
        let from_account = self.remote.get_account_object(from)?;
        let to_account = self.remote.get_account_object(to)?;
        let mut op = TransferOperation {
            from: self.account_id(&from_account.id()?)?,
            to: self.account_id(&to_account.id()?)?,
            amount: asset.amount_from_string(amount)?,
            ..TransferOperation::default()
        };
        if !memo.is_empty() {
            op.memo = Some(self.sign_memo(from, to, memo)?);
        }
        self.do_operation(Operation::Transfer(op), broadcast)
    }

    /// `wallet_api::issue_asset`.
    pub fn issue_asset(
        &mut self,
        to_account: &str,
        amount: &str,
        symbol: &str,
        memo: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let asset = self.remote.get_asset_object(symbol)?;
        let issuer = self.remote.get_account_object(&asset.issuer()?)?;
        let to_account = self.remote.get_account_object(to_account)?;
        let mut op = AssetIssueOperation {
            issuer: self.account_id(&issuer.id()?)?,
            asset_to_issue: asset.amount_from_string(amount)?,
            issue_to_account: self.account_id(&to_account.id()?)?,
            ..AssetIssueOperation::default()
        };
        if !memo.is_empty() {
            op.memo = Some(self.sign_memo(&issuer.id()?, &to_account.id()?, memo)?);
        }
        self.do_operation(Operation::AssetIssue(op), broadcast)
    }

    /// `wallet_api::sell_asset`.
    pub fn sell_asset(
        &mut self,
        seller_account: &str,
        amount_to_sell: &str,
        symbol_to_sell: &str,
        min_to_receive: &str,
        symbol_to_receive: &str,
        timeout_sec: u32,
        fill_or_kill: bool,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let seller = self.remote.get_account_object(seller_account)?;
        let sell_asset = self.remote.get_asset_object(symbol_to_sell)?;
        let receive_asset = self.remote.get_asset_object(symbol_to_receive)?;
        let mut op = LimitOrderCreateOperation {
            seller: self.account_id(&seller.id()?)?,
            amount_to_sell: sell_asset.amount_from_string(amount_to_sell)?,
            min_to_receive: receive_asset.amount_from_string(min_to_receive)?,
            fill_or_kill,
            ..LimitOrderCreateOperation::default()
        };
        if timeout_sec != 0 {
            op.expiration = fc_base::time::TimePointSec::new(now_seconds().saturating_add(timeout_sec));
        }
        self.do_operation(Operation::LimitOrderCreate(op), broadcast)
    }

    /// `wallet_api::borrow_asset`: borrow a market-issued asset against
    /// collateral (the non-extended form of [`Self::borrow_asset_ext`]).
    pub fn borrow_asset(
        &mut self,
        seller_name: &str,
        amount_to_borrow: &str,
        asset_symbol: &str,
        amount_of_collateral: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        self.borrow_asset_ext(
            seller_name,
            amount_to_borrow,
            asset_symbol,
            amount_of_collateral,
            protocol::ops::common::Extension::new(),
            broadcast,
        )
    }

    /// `wallet_api::borrow_asset_ext`.
    pub fn borrow_asset_ext(
        &mut self,
        seller_name: &str,
        amount_to_borrow: &str,
        asset_symbol: &str,
        amount_of_collateral: &str,
        extensions: Extension<protocol::asset::market::CallOrderUpdateOptions>,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let seller = self.remote.get_account_object(seller_name)?;
        let mia = self.remote.get_asset_object(asset_symbol)?;
        let bitasset_id = mia.bitasset_data_id().ok_or_else(|| {
            WalletError::Assert(format!("{asset_symbol} is not a market-issued asset"))
        })?;
        let bitasset = self.get_object(&bitasset_id)?;
        let short_backing = field_string(bitasset.get_object()?, "short_backing_asset")?;
        let collateral = self.remote.get_asset_object(&short_backing)?;
        let op = CallOrderUpdateOperation {
            funding_account: self.account_id(&seller.id()?)?,
            delta_debt: mia.amount_from_string(amount_to_borrow)?,
            delta_collateral: collateral.amount_from_string(amount_of_collateral)?,
            extensions,
            ..CallOrderUpdateOperation::default()
        };
        self.do_operation(Operation::CallOrderUpdate(op), broadcast)
    }

    /// `wallet_api::cancel_order`.
    pub fn cancel_order(
        &mut self,
        order_id: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let order = self.get_object(order_id)?;
        let seller = field_string(order.get_object()?, "seller")?;
        let op = LimitOrderCancelOperation {
            fee_paying_account: self.account_id(&seller)?,
            order: LimitOrderId::parse(order_id)
                .map_err(|error| WalletError::Parse(error.to_string()))?,
            ..LimitOrderCancelOperation::default()
        };
        self.do_operation(Operation::LimitOrderCancel(op), broadcast)
    }

    /// `wallet_api::approve_proposal`.
    pub fn approve_proposal(
        &mut self,
        fee_paying_account: &str,
        proposal_id: &str,
        delta: &ApprovalDelta,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let account_id = self.account_id(fee_paying_account)?;
        // Make sure the proposal exists.
        self.get_object(proposal_id)?;
        let mut op = ProposalUpdateOperation {
            fee_paying_account: account_id,
            proposal: protocol::types::ids::ProposalId::parse(proposal_id)
                .map_err(|error| WalletError::Parse(error.to_string()))?,
            ..ProposalUpdateOperation::default()
        };
        for name in &delta.active_approvals_to_add {
            op.active_approvals_to_add.insert(self.account_id(name)?);
        }
        for name in &delta.active_approvals_to_remove {
            op.active_approvals_to_remove.insert(self.account_id(name)?);
        }
        for name in &delta.owner_approvals_to_add {
            op.owner_approvals_to_add.insert(self.account_id(name)?);
        }
        for name in &delta.owner_approvals_to_remove {
            op.owner_approvals_to_remove.insert(self.account_id(name)?);
        }
        for key in &delta.key_approvals_to_add {
            op.key_approvals_to_add
                .insert(protocol::ops::common::PublicKey::new(
                    PublicKeyType::from_base58(key)
                        .map_err(|error| WalletError::Parse(error.to_string()))?
                        .key_data
                        .0,
                ));
        }
        for key in &delta.key_approvals_to_remove {
            op.key_approvals_to_remove
                .insert(protocol::ops::common::PublicKey::new(
                    PublicKeyType::from_base58(key)
                        .map_err(|error| WalletError::Parse(error.to_string()))?
                        .key_data
                        .0,
                ));
        }
        self.do_operation(Operation::ProposalUpdate(op), broadcast)
    }

    /// `wallet_api::propose_parameter_change`: propose a committee update of
    /// the global chain parameters.
    ///
    /// `changed_values` holds only the parameters to change, by their C++
    /// field names. Unknown names are ignored, as the C++ reflection visitor
    /// ignores them, and `current_fees` is rejected (use
    /// [`Self::propose_fee_change`]).
    pub fn propose_parameter_change(
        &mut self,
        proposing_account: &str,
        expiration_time: TimePointSec,
        changed_values: &VariantObject,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        if changed_values.contains("current_fees") {
            return Err(WalletError::Assert(
                "current_fees must be changed with propose_fee_change".to_string(),
            ));
        }
        let current_params = self.chain_parameters()?;
        let new_params = apply_parameter_changes(&current_params, changed_values)?;
        let review_period_seconds = current_params.committee_proposal_review_period;
        self.propose_committee_update(
            proposing_account,
            expiration_time,
            review_period_seconds,
            new_params,
            broadcast,
        )
    }

    /// `wallet_api::propose_fee_change`: propose a committee update of the fee
    /// schedule.
    ///
    /// Each key of `changed_fees` is an operation's name without its
    /// `_operation` suffix or its numeric tag, and its value is that
    /// operation's fee parameters JSON; the key `scale` changes the scale.
    /// Operations that are not named keep their current parameters.
    pub fn propose_fee_change(
        &mut self,
        proposing_account: &str,
        expiration_time: TimePointSec,
        changed_fees: &VariantObject,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let current_params = self.chain_parameters()?;
        let current_fees = current_params.get_current_fees().clone();
        let mut fee_map: BTreeMap<u64, FeeParameters> = BTreeMap::new();
        for parameter in &current_fees.parameters {
            fee_map.insert(parameter.tag(), parameter.clone());
        }
        let mut scale = current_fees.scale;
        for entry in changed_fees.iter() {
            let key = entry.key();
            let value = entry.value();
            if key == "scale" {
                let new_scale = value.as_int64()?;
                if new_scale < 0 {
                    return Err(WalletError::Assert(
                        "scale must not be negative".to_string(),
                    ));
                }
                if new_scale > i64::from(u32::MAX) {
                    return Err(WalletError::Assert("scale is too large".to_string()));
                }
                scale = new_scale as u32;
                continue;
            }
            // A numeric key is the operation's tag; a name is looked up in
            // the operation name map.
            let numeric = key
                .chars()
                .all(|character| character.is_ascii_digit());
            let which = if numeric {
                key.parse::<i32>()
                    .map_err(|_| WalletError::Assert(format!("invalid operation id '{key}'")))?
                    as u64
            } else {
                operation_which_by_name(key)
                    .ok_or_else(|| WalletError::Assert("unknown operation".to_string()))?
            };
            // `from_which_variant<fee_parameters>`: `[tag, parameter JSON]`.
            let pair = Variant::Array(vec![Variant::Int64(which as i64), value.clone()]);
            let parameter = FeeParameters::from_variant(&pair, MAX_DEPTH)?;
            fee_map.insert(which, parameter);
        }
        let new_fees = ProtocolFeeSchedule {
            parameters: fee_map.into_values().collect(),
            scale,
        };
        let mut new_params = current_params.clone();
        *new_params.get_mutable_fees() = new_fees;
        let review_period_seconds = current_params.committee_proposal_review_period;
        self.propose_committee_update(
            proposing_account,
            expiration_time,
            review_period_seconds,
            new_params,
            broadcast,
        )
    }

    /// The chain parameters in the global properties.
    fn chain_parameters(&self) -> WalletResult<ChainParametersObject> {
        let global = self.remote.get_global_properties()?;
        let object = global.get_object()?;
        let parameters = object
            .index("parameters")
            .map_err(|_| {
                WalletError::InvalidWalletFile(
                    "global properties have no parameters".to_string(),
                )
            })?;
        Ok(ChainParametersObject::from_variant(parameters, MAX_DEPTH)?)
    }

    /// Build the committee update proposal that both `propose_*_change`
    /// methods send: the update operation's fee comes from the current fee
    /// schedule, and the proposal's own fee is filled when the transaction is
    /// finished.
    fn propose_committee_update(
        &mut self,
        proposing_account: &str,
        expiration_time: TimePointSec,
        review_period_seconds: u32,
        new_params: ChainParametersObject,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        // The operation carries the protocol's other `chain_parameters`
        // representation; its JSON form is the same, so convert through it.
        let new_parameters =
            ChainParametersOperation::from_variant(&new_params.to_variant(MAX_DEPTH)?, MAX_DEPTH)?;
        let update_op = CommitteeMemberUpdateGlobalParametersOperation {
            new_parameters,
            ..CommitteeMemberUpdateGlobalParametersOperation::default()
        };
        let mut proposal = ProposalCreateOperation {
            expiration_time,
            review_period_seconds: Some(review_period_seconds),
            fee_paying_account: self.account_id(proposing_account)?,
            ..ProposalCreateOperation::default()
        };
        let mut update = Operation::CommitteeMemberUpdateGlobalParameters(update_op);
        self.remote.get_current_fees()?.set_fee(&mut update)?;
        proposal.proposed_ops.push(OpWrapper { op: update });
        self.do_operation(Operation::ProposalCreate(proposal), broadcast)
    }

    /// `wallet_api_impl::find_asset`: the asset whose id or symbol is exactly
    /// `symbol_or_id`.
    fn find_asset(&self, symbol_or_id: &str) -> WalletResult<Option<AssetObject>> {
        match self.remote.get_asset_object(symbol_or_id) {
            Ok(asset) => {
                let matches =
                    asset.id()? == symbol_or_id || asset.symbol()? == symbol_or_id;
                Ok(if matches { Some(asset) } else { None })
            }
            Err(WalletError::AssetNotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `wallet_api_impl::find_asset`, as the C++ callers use it: the asset, or
    /// the "No asset with that symbol exists!" exception.
    fn find_asset_or_throw(&self, symbol_or_id: &str) -> WalletResult<AssetObject> {
        self.find_asset(symbol_or_id)?.ok_or_else(|| {
            WalletError::Assert("No asset with that symbol exists!".to_string())
        })
    }

    /// `wallet_api::get_asset_name`: the symbol of a named or numbered asset.
    pub fn get_asset_name(&self, symbol_or_id: &str) -> WalletResult<String> {
        self.remote.get_asset_object(symbol_or_id)?.symbol()
    }

    /// `wallet_api::get_asset_symbol`: the symbol of a named or numbered asset.
    pub fn get_asset_symbol(&self, symbol_or_id: &str) -> WalletResult<String> {
        self.remote.get_asset_object(symbol_or_id)?.symbol()
    }

    /// `wallet_api::get_htlc`: an HTLC object in its formatted JSON shape.
    pub fn get_htlc(&self, htlc_id: &str) -> WalletResult<Option<fc_base::variant::Variant>> {
        self.remote.get_htlc(htlc_id)
    }

    /// `wallet_api::get_account_history_by_operations`: history filtered by
    /// operation type.
    pub fn get_account_history_by_operations(
        &self,
        account: &str,
        operation_types: &[u16],
        start: u32,
        limit: u32,
    ) -> WalletResult<crate::results::AccountHistoryOperationDetail> {
        self.remote
            .get_account_history_by_operations(account, operation_types, start, limit)
    }

    /// `wallet_api::get_account_storage`: custom-operations storage rows.
    pub fn get_account_storage(
        &self,
        account: &str,
        catalog: &str,
    ) -> WalletResult<Vec<fc_base::variant::Variant>> {
        self.remote.get_account_storage(account, catalog)
    }

    /// `wallet_api::get_account_name`: the name of a named or numbered account.
    pub fn get_account_name(&self, name_or_id: &str) -> WalletResult<String> {
        self.get_account(name_or_id)?.name()
    }

    /// `wallet_api::override_transfer`: transfer an asset by issuer authority.
    pub fn override_transfer(
        &mut self,
        issuer: &str,
        from: &str,
        to: &str,
        amount: &str,
        symbol: &str,
        memo: Option<MemoData>,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset = self.remote.get_asset_object(symbol)?;
        let issuer_id = self.account_id(issuer)?;
        let from_id = self.account_id(from)?;
        let to_id = self.account_id(to)?;
        let op = OverrideTransferOperation {
            fee: Asset::default(),
            issuer: issuer_id,
            from: from_id,
            to: to_id,
            amount: asset.amount_from_string(amount)?,
            memo,
            ..OverrideTransferOperation::default()
        };
        self.do_operation(Operation::OverrideTransfer(op), broadcast)
    }

    /// `wallet_api::upgrade_account`.
    pub fn upgrade_account(
        &mut self,
        name: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let account = self.remote.get_account_object(name)?;
        let op = AccountUpgradeOperation {
            account_to_upgrade: self.account_id(&account.id()?)?,
            upgrade_to_lifetime_member: true,
            ..AccountUpgradeOperation::default()
        };
        self.do_operation(Operation::AccountUpgrade(op), broadcast)
    }

    /// `wallet_api::register_account`.
    pub fn register_account(
        &mut self,
        name: &str,
        owner: PublicKeyType,
        active: PublicKeyType,
        registrar_account: &str,
        referrer_account: &str,
        referrer_percent: u32,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        if !protocol::auth::account::is_valid_name(name) {
            return Err(WalletError::Assert(format!("Invalid account name '{name}'")));
        }
        if referrer_percent > 100 {
            return Err(WalletError::Assert(
                "referrer_percent must be between 0 and 100".to_string(),
            ));
        }
        let registrar = self.remote.get_account_object(registrar_account)?;
        if !registrar.is_lifetime_member()? {
            return Err(WalletError::Assert(
                "The registrar account must be a lifetime member".to_string(),
            ));
        }
        let referrer = self.remote.get_account_object(referrer_account)?;
        let percent = referrer_percent
            .checked_mul(100)
            .and_then(|percent| u16::try_from(percent).ok())
            .ok_or_else(|| WalletError::Assert("referrer_percent overflows".to_string()))?;
        let op = AccountCreateOperation {
            registrar: self.account_id(&registrar.id()?)?,
            referrer: self.account_id(&referrer.id()?)?,
            referrer_percent: percent,
            name: name.to_string(),
            owner: single_key_authority(&owner),
            active: single_key_authority(&active),
            options: AccountOptions {
                memo_key: to_op_key(&active),
                ..AccountOptions::default()
            },
            ..AccountCreateOperation::default()
        };
        self.do_operation(Operation::AccountCreate(op), broadcast)
    }

    /// `wallet_api_impl::create_account_with_private_key`: derive the active
    /// and memo keys, register the account and remember the keys until the
    /// account appears on chain.
    pub fn create_account_with_private_key(
        &mut self,
        owner_privkey: &SecretKey,
        account_name: &str,
        registrar_account: &str,
        referrer_account: &str,
        broadcast: bool,
        save_wallet: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let active_key_index = self.find_first_unused_derived_key_index(owner_privkey)?;
        let active_privkey =
            crate::keys::derive_private_key(&crate::keys::private_key_to_wif(owner_privkey), active_key_index)?;
        let memo_key_index = self.find_first_unused_derived_key_index(&active_privkey)?;
        let memo_privkey =
            crate::keys::derive_private_key(&crate::keys::private_key_to_wif(&active_privkey), memo_key_index)?;

        let owner_pubkey = public_key_from_secret(owner_privkey);
        let active_pubkey = public_key_from_secret(&active_privkey);
        let memo_pubkey = public_key_from_secret(&memo_privkey);

        let registrar = self.remote.get_account_object(registrar_account)?;
        let referrer = self.remote.get_account_object(referrer_account)?;
        let referrer_percent = referrer
            .field_u64("referrer_rewards_percentage")
            .unwrap_or(0) as u16;

        let op = AccountCreateOperation {
            registrar: self.account_id(&registrar.id()?)?,
            referrer: self.account_id(&referrer.id()?)?,
            referrer_percent,
            name: account_name.to_string(),
            owner: single_key_authority(&owner_pubkey),
            active: single_key_authority(&active_pubkey),
            options: AccountOptions {
                memo_key: to_op_key(&memo_pubkey),
                ..AccountOptions::default()
            },
            ..AccountCreateOperation::default()
        };
        let mut tx = protocol::core::transaction::SignedTransaction::default();
        tx.transaction.operations.push(Operation::AccountCreate(op));
        let fees = self.remote.get_current_fees()?;
        for operation in tx.transaction.operations.iter_mut() {
            fees.set_fee(operation)?;
        }
        tx.validate()
            .map_err(|error| WalletError::Assert(error.to_string()))?;

        // The owner key is only for recovery; the active and memo keys are
        // what the wallet needs once the account exists.
        self.wallet
            .pending_account_registrations
            .entry(account_name.to_string())
            .or_default()
            .push(crate::keys::private_key_to_wif(&active_privkey));
        self.wallet
            .pending_account_registrations
            .entry(account_name.to_string())
            .or_default()
            .push(crate::keys::private_key_to_wif(&memo_privkey));
        if save_wallet {
            self.save_wallet_file("")?;
        }
        self.sign_transaction(tx, broadcast)
    }

    /// `wallet_api::create_account_with_brain_key`.
    pub fn create_account_with_brain_key(
        &mut self,
        brain_key: &str,
        account_name: &str,
        registrar_account: &str,
        referrer_account: &str,
        broadcast: bool,
        save_wallet: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let normalized = crate::keys::normalize_brain_key(brain_key);
        let owner_privkey = crate::keys::derive_private_key(&normalized, 0)?;
        self.create_account_with_private_key(
            &owner_privkey,
            account_name,
            registrar_account,
            referrer_account,
            broadcast,
            save_wallet,
        )
    }

    /// `wallet_api::transfer2`: transfer a non-core asset amount without the
    /// core-asset fee restrictions of [`Self::transfer`].
    pub fn transfer2(
        &mut self,
        from: &str,
        to: &str,
        amount: &str,
        asset_symbol: &str,
        memo: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        self.transfer(from, to, amount, asset_symbol, memo, broadcast)
    }

    /// `wallet_api::whitelist_account`.
    pub fn whitelist_account(
        &mut self,
        authorizing_account: &str,
        account_to_list: &str,
        new_listing_status: AccountListing,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let op = AccountWhitelistOperation {
            authorizing_account: self.account_id(authorizing_account)?,
            account_to_list: self.account_id(account_to_list)?,
            new_listing: new_listing_status.value(),
            ..AccountWhitelistOperation::default()
        };
        self.do_operation(Operation::AccountWhitelist(op), broadcast)
    }

    /// `wallet_api::account_store_map`: write to an account's on-chain
    /// key-value storage through the custom operations plugin.
    ///
    /// The custom operation's payload is the packed
    /// `custom_plugin_operation(account_storage_map)`; see
    /// [`AccountStorageMap`].
    pub fn account_store_map(
        &mut self,
        account: &str,
        catalog: &str,
        remove: bool,
        key_values: &BTreeMap<String, Option<String>>,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let account_id = self.account_id(account)?;
        let store = AccountStorageMap {
            remove,
            catalog: catalog.to_string(),
            key_values: key_values.clone(),
        };
        let op = CustomOperation {
            payer: account_id,
            data: CharVector::from_bytes(store.pack()?),
            ..CustomOperation::default()
        };
        self.do_operation(Operation::Custom(op), broadcast)
    }

    /// `wallet_api::create_witness`.
    pub fn create_witness(
        &mut self,
        owner_account: &str,
        url: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let account = self.remote.get_account_object(owner_account)?;
        let account_id = self.account_id(&account.id()?)?;
        let memo_key = account.memo_key()?;
        let op = WitnessCreateOperation {
            witness_account: account_id,
            url: url.to_string(),
            block_signing_key: protocol::ops::common::PublicKey::new(memo_key.key_data.0),
            ..WitnessCreateOperation::default()
        };
        let result = self.do_operation(Operation::WitnessCreate(op), broadcast)?;
        if broadcast {
            self.wallet.pending_witness_registrations.insert(
                owner_account.to_string(),
                self.get_dump_wif(&memo_key).unwrap_or_default(),
            );
        }
        Ok(result)
    }

    /// `wallet_api::create_committee_member`.
    pub fn create_committee_member(
        &mut self,
        owner_account: &str,
        url: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let op = CommitteeMemberCreateOperation {
            committee_member_account: self.account_id(owner_account)?,
            url: url.to_string(),
            ..CommitteeMemberCreateOperation::default()
        };
        self.do_operation(Operation::CommitteeMemberCreate(op), broadcast)
    }

    /// `wallet_api::update_witness`: update a witness's URL or block signing key.
    pub fn update_witness(
        &mut self,
        witness_name: &str,
        url: &str,
        block_signing_key: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let witness = self.get_witness(witness_name)?;
        let witness_account = AccountId::parse(&witness.field_string("witness_account")?)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        let mut op = WitnessUpdateOperation {
            witness: witness.id()?,
            witness_account,
            ..WitnessUpdateOperation::default()
        };
        if !url.is_empty() {
            op.new_url = Some(url.to_string());
        }
        if !block_signing_key.is_empty() {
            let key = PublicKeyType::from_base58(block_signing_key)
                .map_err(|error| WalletError::Parse(error.to_string()))?;
            op.new_signing_key = Some(protocol::ops::common::PublicKey::new(key.key_data.0));
        }
        self.do_operation(Operation::WitnessUpdate(op), broadcast)
    }

    /// `wallet_api::create_worker`: create a worker proposal.
    pub fn create_worker(
        &mut self,
        owner_account: &str,
        work_begin_date: TimePointSec,
        work_end_date: TimePointSec,
        daily_pay: ShareType,
        name: &str,
        url: &str,
        worker_settings: &Variant,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let settings = worker_settings.get_object()?;
        let worker_type = settings
            .get("type")
            .ok_or_else(|| WalletError::Parse("worker_settings has no type".to_string()))?
            .as_string()?;
        let initializer = match worker_type.as_str() {
            "burn" => WorkerInitializer::Burn(BurnWorkerInitializer {}),
            "refund" => WorkerInitializer::Refund(RefundWorkerInitializer {}),
            "vesting" => {
                let days = settings
                    .get("pay_vesting_period_days")
                    .and_then(|value| value.as_uint64().ok())
                    .unwrap_or(0);
                WorkerInitializer::VestingBalance(VestingBalanceWorkerInitializer {
                    pay_vesting_period_days: u16::try_from(days).map_err(|_| {
                        WalletError::Parse("pay_vesting_period_days out of range".to_string())
                    })?,
                })
            }
            _ => {
                return Err(WalletError::Assert(
                    "unknown worker[\"type\"] value".to_string(),
                ))
            }
        };
        let op = WorkerCreateOperation {
            owner: self.account_id(owner_account)?,
            work_begin_date,
            work_end_date,
            daily_pay,
            name: name.to_string(),
            url: url.to_string(),
            initializer,
            ..WorkerCreateOperation::default()
        };
        self.do_operation(Operation::WorkerCreate(op), broadcast)
    }

    /// `wallet_api::update_worker_votes`: add or remove worker votes.
    pub fn update_worker_votes(
        &mut self,
        owner_account: &str,
        delta: &WorkerVoteDelta,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        // Every worker id may appear in at most one of the three sets.
        let mut merged: Vec<String> = Vec::new();
        for list in [&delta.vote_for, &delta.vote_against, &delta.vote_abstain] {
            for id in list {
                if merged.contains(id) {
                    return Err(WalletError::Assert(format!(
                        "worker {id} specified multiple times"
                    )));
                }
                merged.push(id.clone());
            }
        }
        let account = self.remote.get_account_object(owner_account)?;
        let mut options = account.options()?;
        if !merged.is_empty() {
            let objects = self.remote.get_objects(&merged)?;
            for (index, object) in objects.into_iter().enumerate() {
                let object = object.ok_or_else(|| {
                    WalletError::Assert(format!("worker {} not found", merged[index]))
                })?;
                if object.is_null() {
                    return Err(WalletError::Assert(format!(
                        "worker {} not found",
                        merged[index]
                    )));
                }
                let obj = object.get_object()?;
                let id = obj
                    .get("id")
                    .and_then(|value| value.as_string().ok())
                    .unwrap_or_else(|| merged[index].clone());
                let vote_for = obj
                    .get("vote_for")
                    .ok_or_else(|| WalletError::Parse("worker has no vote_for".to_string()))?;
                let vote_against = obj
                    .get("vote_against")
                    .ok_or_else(|| WalletError::Parse("worker has no vote_against".to_string()))?;
                let vote_for = protocol::auth::vote::VoteIdType::from_variant(vote_for, MAX_DEPTH)?;
                let vote_against =
                    protocol::auth::vote::VoteIdType::from_variant(vote_against, MAX_DEPTH)?;
                options.votes.remove(&vote_for);
                options.votes.remove(&vote_against);
                if delta.vote_for.contains(&id) {
                    options.votes.insert(vote_for);
                } else if delta.vote_against.contains(&id) {
                    options.votes.insert(vote_against);
                }
            }
        }
        self.update_account_options(&account, options, broadcast)
    }

    /// `wallet_api::get_vesting_balances`: vesting balances of an account or
    /// one vesting balance object id, with the currently withdrawable amount.
    pub fn get_vesting_balances(&self, account_name: &str) -> WalletResult<Vec<Variant>> {
        let now = self.head_block()?.time;
        let objects: Vec<Variant> = if maybe_id(account_name) {
            if let Ok(id) = VestingBalanceId::parse(account_name) {
                vec![self.get_object(&id.to_string())?]
            } else {
                self.remote.get_vesting_balances(account_name)?
            }
        } else {
            self.remote.get_vesting_balances(account_name)?
        };
        let mut result = Vec::new();
        for object in objects {
            let balance = VestingBalanceObject::from_variant(&object)?;
            // `get_allowed_withdraw(now)`: the linear/cdd policy types live
            // in chain-core, which wallet-api does not depend on; use the
            // balance when no policy fields are available, and apply the
            // linear policy when its fields are reflected in the JSON.
            let allowed = match object.get_object()?.get("policy") {
                Some(policy) => vesting_allowed_withdraw(&balance, policy, now)
                    .unwrap_or_else(|| balance.balance().unwrap_or_default()),
                None => balance.balance().unwrap_or_default(),
            };
            let mut mutable = MutableVariantObject::from(object.get_object()?.clone());
            mutable.set("allowed_withdraw", allowed.to_variant(MAX_DEPTH)?);
            mutable.set(
                "allowed_withdraw_time",
                Variant::string(format_iso_time(now)),
            );
            result.push(mutable.as_variant());
        }
        Ok(result)
    }

    /// `wallet_api::htlc_create`.
    pub fn htlc_create(
        &mut self,
        source: &str,
        destination: &str,
        amount: &str,
        asset_symbol: &str,
        hash_algorithm: &str,
        preimage_hash: &str,
        preimage_size: u32,
        claim_period_seconds: u32,
        memo: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let asset = self.remote.get_asset_object(asset_symbol)?;
        let from = self.account_id(source)?;
        let to = self.account_id(destination)?;
        let hash = do_hash(hash_algorithm, preimage_hash)?;
        let mut op = HtlcCreateOperation {
            from,
            to,
            amount: asset.amount_from_string(amount)?,
            preimage_hash: hash,
            preimage_size: preimage_size as u16,
            claim_period_seconds,
            ..HtlcCreateOperation::default()
        };
        if !memo.is_empty() {
            op.extensions = Extension {
                value: HtlcAdditionalOptions {
                    memo: Some(self.sign_memo(source, destination, memo)?),
                },
            };
        }
        self.do_operation(Operation::HtlcCreate(op), broadcast)
    }

    /// `wallet_api::htlc_redeem`.
    pub fn htlc_redeem(
        &mut self,
        htlc_id: &str,
        issuer: &str,
        preimage: &[u8],
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let op = HtlcRedeemOperation {
            htlc_id: HtlcId::parse(htlc_id)
                .map_err(|error| WalletError::Parse(error.to_string()))?,
            redeemer: self.account_id(issuer)?,
            preimage: CharVector::from_bytes(preimage.to_vec()),
            ..HtlcRedeemOperation::default()
        };
        self.do_operation(Operation::HtlcRedeem(op), broadcast)
    }

    /// `wallet_api::htlc_extend`.
    pub fn htlc_extend(
        &mut self,
        htlc_id: &str,
        issuer: &str,
        seconds_to_add: u32,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let op = HtlcExtendOperation {
            htlc_id: HtlcId::parse(htlc_id)
                .map_err(|error| WalletError::Parse(error.to_string()))?,
            update_issuer: self.account_id(issuer)?,
            seconds_to_add,
            ..HtlcExtendOperation::default()
        };
        self.do_operation(Operation::HtlcExtend(op), broadcast)
    }

    /// `wallet_api::reserve_asset`: burn an asset amount.
    pub fn reserve_asset(
        &mut self,
        from: &str,
        amount: &str,
        symbol: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let asset = self.remote.get_asset_object(symbol)?;
        let account = self.remote.get_account_object(from)?;
        let op = protocol::asset::asset_ops::AssetReserveOperation {
            payer: self.account_id(&account.id()?)?,
            amount_to_reserve: asset.amount_from_string(amount)?,
            ..protocol::asset::asset_ops::AssetReserveOperation::default()
        };
        self.do_operation(Operation::AssetReserve(op), broadcast)
    }

    /// `wallet_api::settle_asset`: force-settle a market-issued asset amount.
    pub fn settle_asset(
        &mut self,
        account_to_settle: &str,
        amount_to_settle: &str,
        symbol: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        let asset = self.remote.get_asset_object(symbol)?;
        let account = self.remote.get_account_object(account_to_settle)?;
        let op = protocol::asset::asset_ops::AssetSettleOperation {
            account: self.account_id(&account.id()?)?,
            amount: asset.amount_from_string(amount_to_settle)?,
            ..protocol::asset::asset_ops::AssetSettleOperation::default()
        };
        self.do_operation(Operation::AssetSettle(op), broadcast)
    }

    /// `wallet_api::fund_asset_fee_pool`: add core asset to an asset's fee
    /// pool.
    pub fn fund_asset_fee_pool(
        &mut self,
        from: &str,
        symbol: &str,
        amount: &str,
        broadcast: bool,
    ) -> WalletResult<protocol::core::transaction::SignedTransaction> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let account = self.remote.get_account_object(from)?;
        let asset = self.remote.get_asset_object(symbol)?;
        let core_asset = self.remote.get_asset_object("1.3.0")?;
        let amount = core_asset.amount_from_string(amount)?;
        let op = protocol::asset::asset_ops::AssetFundFeePoolOperation {
            from_account: self.account_id(&account.id()?)?,
            asset_id: crate::objects::asset_id(&asset)?,
            amount: amount.amount,
            ..protocol::asset::asset_ops::AssetFundFeePoolOperation::default()
        };
        self.do_operation(Operation::AssetFundFeePool(op), broadcast)
    }

    /// `wallet_api::create_asset`: a new user-issued or market-issued asset.
    ///
    /// The issuer pays the fee and becomes the asset's issuer; the symbol must
    /// not exist yet. `bitasset_opts` may only be set for a market-issued
    /// asset, which the operation's validation checks.
    pub fn create_asset(
        &mut self,
        issuer: &str,
        symbol: &str,
        precision: u8,
        common: AssetOptions,
        bitasset_opts: Option<BitassetOptions>,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let issuer_account = self.remote.get_account_object(issuer)?;
        if self.find_asset(symbol)?.is_some() {
            return Err(WalletError::Assert(
                "Asset with that symbol already exists!".to_string(),
            ));
        }
        let op = AssetCreateOperation {
            issuer: self.account_id(&issuer_account.id()?)?,
            symbol: symbol.to_string(),
            precision,
            common_options: common,
            bitasset_opts,
            ..AssetCreateOperation::default()
        };
        self.do_operation(Operation::AssetCreate(op), broadcast)
    }

    /// `wallet_api::update_asset`: replace an asset's common options.
    ///
    /// `new_issuer` is no longer supported; the C++ throws when it is set and
    /// points at [`Self::update_asset_issuer`] instead.
    pub fn update_asset(
        &mut self,
        symbol_or_id: &str,
        new_issuer: Option<&str>,
        new_options: AssetOptions,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_to_update = self.find_asset_or_throw(symbol_or_id)?;
        if new_issuer.is_some() {
            return Err(WalletError::Assert(
                "The use of 'new_issuer' is no longer supported. Please use `update_asset_issuer' instead!"
                    .to_string(),
            ));
        }
        let op = AssetUpdateOperation {
            issuer: asset_issuer(&asset_to_update)?,
            asset_to_update: crate::objects::asset_id(&asset_to_update)?,
            new_options,
            ..AssetUpdateOperation::default()
        };
        self.do_operation(Operation::AssetUpdate(op), broadcast)
    }

    /// `wallet_api::update_asset_issuer`: hand an asset to another account.
    pub fn update_asset_issuer(
        &mut self,
        symbol_or_id: &str,
        new_issuer: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_to_update = self.find_asset_or_throw(symbol_or_id)?;
        let new_issuer_account = self.remote.get_account_object(new_issuer)?;
        let op = AssetUpdateIssuerOperation {
            issuer: asset_issuer(&asset_to_update)?,
            asset_to_update: crate::objects::asset_id(&asset_to_update)?,
            new_issuer: self.account_id(&new_issuer_account.id()?)?,
            ..AssetUpdateIssuerOperation::default()
        };
        self.do_operation(Operation::AssetUpdateIssuer(op), broadcast)
    }

    /// `wallet_api::update_bitasset`: replace a market-issued asset's
    /// BitAsset-specific options.
    pub fn update_bitasset(
        &mut self,
        symbol_or_id: &str,
        new_options: BitassetOptions,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_to_update = self.find_asset_or_throw(symbol_or_id)?;
        let op = AssetUpdateBitassetOperation {
            issuer: asset_issuer(&asset_to_update)?,
            asset_to_update: crate::objects::asset_id(&asset_to_update)?,
            new_options,
            ..AssetUpdateBitassetOperation::default()
        };
        self.do_operation(Operation::AssetUpdateBitasset(op), broadcast)
    }

    /// `wallet_api::update_asset_feed_producers`: replace the accounts that
    /// may publish feeds for a market-issued asset.
    pub fn update_asset_feed_producers(
        &mut self,
        symbol_or_id: &str,
        new_feed_producers: &[String],
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_to_update = self.find_asset_or_throw(symbol_or_id)?;
        let mut op = AssetUpdateFeedProducersOperation {
            issuer: asset_issuer(&asset_to_update)?,
            asset_to_update: crate::objects::asset_id(&asset_to_update)?,
            ..AssetUpdateFeedProducersOperation::default()
        };
        for producer in new_feed_producers {
            op.new_feed_producers.insert(self.account_id(producer)?);
        }
        self.do_operation(Operation::AssetUpdateFeedProducers(op), broadcast)
    }

    /// `wallet_api::publish_asset_feed`: publish a price feed for a
    /// market-issued asset.
    pub fn publish_asset_feed(
        &mut self,
        publishing_account: &str,
        symbol_or_id: &str,
        feed: PriceFeed,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_to_update = self.find_asset_or_throw(symbol_or_id)?;
        let op = AssetPublishFeedOperation {
            publisher: self.account_id(publishing_account)?,
            asset_id: crate::objects::asset_id(&asset_to_update)?,
            feed,
            ..AssetPublishFeedOperation::default()
        };
        self.do_operation(Operation::AssetPublishFeed(op), broadcast)
    }

    /// `wallet_api::claim_asset_fee_pool`: withdraw core asset from an
    /// asset's fee pool into its issuer's balance.
    pub fn claim_asset_fee_pool(
        &mut self,
        symbol_or_id: &str,
        amount: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_pool_to_claim = self.find_asset_or_throw(symbol_or_id)?;
        let core_asset = self.remote.get_asset_object("1.3.0")?;
        let op = AssetClaimPoolOperation {
            issuer: asset_issuer(&asset_pool_to_claim)?,
            asset_id: crate::objects::asset_id(&asset_pool_to_claim)?,
            amount_to_claim: core_asset.amount_from_string(amount)?,
            ..AssetClaimPoolOperation::default()
        };
        self.do_operation(Operation::AssetClaimPool(op), broadcast)
    }

    /// `wallet_api::global_settle_asset`: settle a market-issued asset at a
    /// fixed price (a black swan or a prediction market).
    pub fn global_settle_asset(
        &mut self,
        symbol_or_id: &str,
        settle_price: AssetPrice,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset_to_settle = self.find_asset_or_throw(symbol_or_id)?;
        let op = AssetGlobalSettleOperation {
            issuer: asset_issuer(&asset_to_settle)?,
            asset_to_settle: crate::objects::asset_id(&asset_to_settle)?,
            settle_price,
            ..AssetGlobalSettleOperation::default()
        };
        self.do_operation(Operation::AssetGlobalSettle(op), broadcast)
    }

    /// `wallet_api::bid_collateral`: bid on an MPA's debt after a global
    /// settlement. The collateral asset is the debt asset's backing asset.
    pub fn bid_collateral(
        &mut self,
        bidder_name: &str,
        debt_amount: &str,
        debt_symbol: &str,
        additional_collateral: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let debt_asset = self.find_asset_or_throw(debt_symbol)?;
        let bitasset_data_id = debt_asset.bitasset_data_id().ok_or_else(|| {
            WalletError::Assert("Not a bitasset, bidding not possible.".to_string())
        })?;
        let bitasset = self.get_object(&bitasset_data_id)?;
        let short_backing_asset = bitasset
            .get_object()?
            .index("options")?
            .get_object()?
            .index("short_backing_asset")?
            .as_string()?;
        let collateral = self.remote.get_asset_object(&short_backing_asset)?;
        let op = BidCollateralOperation {
            bidder: self.account_id(bidder_name)?,
            debt_covered: debt_asset.amount_from_string(debt_amount)?,
            additional_collateral: collateral.amount_from_string(additional_collateral)?,
            ..BidCollateralOperation::default()
        };
        self.do_operation(Operation::BidCollateral(op), broadcast)
    }

    /// `wallet_api::import_balance`: claim the genesis balances owned by the
    /// given WIF keys and deposit them into an account.
    ///
    /// The C++ asks the node for balance objects by address, so each WIF key
    /// becomes five addresses: the graphene address of the key and the four
    /// PTS address variants a genesis balance may use. Claims are grouped by
    /// asset and at most 30 go into one transaction.
    pub fn import_balance(
        &mut self,
        name_or_id: &str,
        wif_keys: &[String],
        broadcast: bool,
    ) -> WalletResult<Vec<SignedTransaction>> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let now = self.head_block()?.time;
        let claimer = self.remote.get_account_object(name_or_id)?;
        let claimer_id = AccountId::parse(&claimer.id()?)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        let max_ops_per_tx = 30usize;

        // address -> private key, for every address a balance may name.
        let mut keys: BTreeMap<Address, SecretKey> = BTreeMap::new();
        let mut addrs: Vec<Address> = Vec::new();
        let mut has_wildcard = false;
        for wif_key in wif_keys {
            if wif_key == "*" {
                if has_wildcard {
                    continue;
                }
                let extra: Vec<String> = self
                    .wallet
                    .extra_keys
                    .get(&claimer.id()?)
                    .map(|keys| keys.iter().cloned().collect())
                    .unwrap_or_default();
                // The C++ keeps these in a flat_set of public keys, which is
                // ordered by the key bytes rather than by base58 text.
                let mut extra_keys = Vec::new();
                for text in extra {
                    extra_keys.push(
                        PublicKeyType::from_base58(&text)
                            .map_err(|error| WalletError::Parse(error.to_string()))?,
                    );
                }
                extra_keys.sort();
                for public in extra_keys {
                    let address = public_key_address(&public);
                    addrs.push(address);
                    // The C++ logs a warning when the wallet has no key.
                    if let Some(wif) = self.keys.get(&public) {
                        keys.insert(address, private_key_from_wif(wif)?);
                    }
                }
                has_wildcard = true;
            } else {
                let key = private_key_from_wif(wif_key)?;
                let public = public_key_from_secret(&key);
                let address = public_key_address(&public);
                addrs.push(address);
                keys.insert(address, key);
                // See chain/balance_evaluator.cpp: PTS addresses in both
                // compressed forms and both versions.
                for version in [56u8, 0u8] {
                    for compressed in [false, true] {
                        let address = pts_address(&public, compressed, version)?;
                        addrs.push(address);
                        keys.insert(address, key);
                    }
                }
            }
        }

        let balances = self.remote.get_balance_objects(&addrs)?;

        let mut balance_objects = Vec::new();
        let mut bal_types: BTreeSet<AssetId> = BTreeSet::new();
        for entry in &balances {
            let balance = BalanceObject::from_variant(entry)?;
            bal_types.insert(balance.balance()?.asset_id);
            balance_objects.push(balance);
        }

        // Each transaction is a batch of claims and the addresses they need.
        let mut claim_txs: Vec<(Vec<BalanceClaimOperation>, BTreeSet<Address>)> = Vec::new();
        for asset in &bal_types {
            let mut op = BalanceClaimOperation {
                deposit_to_account: claimer_id,
                ..BalanceClaimOperation::default()
            };
            for balance in &balance_objects {
                if balance.balance()?.asset_id != *asset {
                    continue;
                }
                op.total_claimed = balance.available(now)?;
                if op.total_claimed.amount.value() == 0 {
                    continue;
                }
                op.balance_to_claim = balance.id()?;
                let owner = balance.owner()?;
                let secret = keys
                    .get(&owner)
                    .ok_or_else(|| WalletError::KeyNotFound(owner.to_string()))?;
                op.balance_owner_key = to_op_key(&public_key_from_secret(secret));
                let needs_new = match claim_txs.last() {
                    Some((ops, _)) => ops.len() >= max_ops_per_tx,
                    None => true,
                };
                if needs_new {
                    claim_txs.push((Vec::new(), BTreeSet::new()));
                }
                let last = claim_txs.last_mut().expect("pushed above");
                last.0.push(op.clone());
                last.1.insert(owner);
            }
        }

        let mut result = Vec::new();
        for (ops, owners) in claim_txs {
            let mut tx = SignedTransaction::default();
            for op in ops {
                tx.transaction.operations.push(Operation::BalanceClaim(op));
            }
            // Fees, validation and the wallet's own signatures.
            let mut signed = self.finish_transaction(tx, false)?;
            for owner in &owners {
                let secret = keys
                    .get(owner)
                    .ok_or_else(|| WalletError::KeyNotFound(owner.to_string()))?;
                self.sign_with_secret(&mut signed, secret)?;
            }
            // A balance key may also be an account key, so the same
            // signature can appear twice; the C++ sorts and deduplicates.
            let mut signatures: Vec<[u8; 65]> = signed
                .signatures
                .iter()
                .map(|signature| signature.0)
                .collect();
            signatures.sort();
            signatures.dedup();
            signed.signatures = signatures.into_iter().map(SignatureType).collect();
            if broadcast {
                self.remote.broadcast_transaction(&signed)?;
            }
            result.push(signed);
        }
        Ok(result)
    }

    /// `wallet_api::withdraw_vesting`: withdraw from a witness pay balance or
    /// a vesting balance id.
    pub fn withdraw_vesting(
        &mut self,
        witness_name: &str,
        amount: &str,
        asset_symbol: &str,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let asset = self.remote.get_asset_object(asset_symbol)?;
        let vesting_balance = if maybe_id(witness_name) {
            VestingBalanceId::parse(witness_name).ok()
        } else {
            None
        };
        let vesting_balance = match vesting_balance {
            Some(id) => id,
            None => {
                let witness = self.get_witness(witness_name)?;
                match witness.pay_vb()? {
                    Some(id) => id,
                    None => {
                        return Err(WalletError::Assert(
                            "Witness has no pay balance".to_string(),
                        ))
                    }
                }
            }
        };
        let object = self.get_object(&vesting_balance.to_string())?;
        let balance = VestingBalanceObject::from_variant(&object)?;
        let op = VestingBalanceWithdrawOperation {
            vesting_balance,
            owner: balance.owner()?,
            amount: asset.amount_from_string(amount)?,
            ..VestingBalanceWithdrawOperation::default()
        };
        self.do_operation(Operation::VestingBalanceWithdraw(op), broadcast)
    }

    /// `wallet_api::get_witness`, by witness id or owner account.
    pub fn get_witness(&self, owner_account: &str) -> WalletResult<WitnessObject> {
        if maybe_id(owner_account) {
            if let Ok(witness_id) = WitnessId::parse(owner_account) {
                let objects = self.remote.get_witnesses(&[witness_id.to_string()])?;
                if let Some(Some(object)) = objects.into_iter().next() {
                    if !object.is_null() {
                        return WitnessObject::from_variant(&object);
                    }
                }
                return Err(WalletError::Assert(format!(
                    "No witness is registered for id {owner_account}"
                )));
            }
        }
        // Then maybe it is the owner account. The C++ turns every failure
        // here into the same message.
        let found = self
            .remote
            .get_account_id(owner_account)
            .and_then(|account_id| self.remote.get_witness_by_account(&account_id));
        match found {
            Ok(Some(object)) if !object.is_null() => WitnessObject::from_variant(&object),
            _ => Err(WalletError::Assert(format!(
                "No account or witness named {owner_account}"
            ))),
        }
    }

    /// `wallet_api::get_committee_member`, by id or owner account.
    pub fn get_committee_member(
        &self,
        owner_account: &str,
    ) -> WalletResult<CommitteeMemberObject> {
        if maybe_id(owner_account) {
            if let Ok(id) = CommitteeMemberId::parse(owner_account) {
                let objects = self.remote.get_committee_members(&[id.to_string()])?;
                if let Some(Some(object)) = objects.into_iter().next() {
                    if !object.is_null() {
                        return CommitteeMemberObject::from_variant(&object);
                    }
                }
                return Err(WalletError::Assert(format!(
                    "No committee_member is registered for id {owner_account}"
                )));
            }
        }
        match self.remote.get_committee_member_by_account(owner_account) {
            Ok(Some(object)) if !object.is_null() => {
                CommitteeMemberObject::from_variant(&object)
            }
            _ => Err(WalletError::Assert(format!(
                "No committee_member is registered for account {owner_account}"
            ))),
        }
    }

    /// `wallet_api::list_witnesses`: account name to witness id.
    pub fn list_witnesses(
        &self,
        lowerbound: &str,
        limit: u32,
    ) -> WalletResult<BTreeMap<String, WitnessId>> {
        let mut result = BTreeMap::new();
        for (name, id) in self.remote.lookup_witness_accounts(lowerbound, limit)? {
            result.insert(
                name,
                WitnessId::parse(&id).map_err(|error| WalletError::Parse(error.to_string()))?,
            );
        }
        Ok(result)
    }

    /// `wallet_api::list_committee_members`: account name to committee
    /// member id.
    pub fn list_committee_members(
        &self,
        lowerbound: &str,
        limit: u32,
    ) -> WalletResult<BTreeMap<String, CommitteeMemberId>> {
        let mut result = BTreeMap::new();
        for (name, id) in self.remote.lookup_committee_member_accounts(lowerbound, limit)? {
            result.insert(
                name,
                CommitteeMemberId::parse(&id)
                    .map_err(|error| WalletError::Parse(error.to_string()))?,
            );
        }
        Ok(result)
    }

    /// `wallet_api::vote_for_witness`.
    pub fn vote_for_witness(
        &mut self,
        voting_account: &str,
        witness: &str,
        approve: bool,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let account = self.remote.get_account_object(voting_account)?;
        let mut options = account.options()?;
        let witness_object = match self.remote.get_witness_by_account(witness)? {
            Some(object) if !object.is_null() => WitnessObject::from_variant(&object)?,
            _ => {
                return Err(WalletError::Assert(format!(
                    "Account {witness} is not registered as a witness"
                )))
            }
        };
        let vote_id = witness_object.vote_id()?;
        if approve {
            if options.votes.contains(&vote_id) {
                return Err(WalletError::Assert(format!(
                    "Account {voting_account} was already voting for witness {witness}"
                )));
            }
            options.votes.insert(vote_id);
        } else if !options.votes.remove(&vote_id) {
            return Err(WalletError::Assert(format!(
                "Account {voting_account} is already not voting for witness {witness}"
            )));
        }
        self.update_account_options(&account, options, broadcast)
    }

    /// `wallet_api::vote_for_committee_member`.
    pub fn vote_for_committee_member(
        &mut self,
        voting_account: &str,
        committee_member: &str,
        approve: bool,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let account = self.remote.get_account_object(voting_account)?;
        let mut options = account.options()?;
        let committee_member_object =
            match self.remote.get_committee_member_by_account(committee_member)? {
                Some(object) if !object.is_null() => {
                    CommitteeMemberObject::from_variant(&object)?
                }
                _ => {
                    return Err(WalletError::Assert(format!(
                        "Account {committee_member} is not registered as a committee_member"
                    )))
                }
            };
        let vote_id = committee_member_object.vote_id()?;
        if approve {
            if options.votes.contains(&vote_id) {
                return Err(WalletError::Assert(format!(
                    "Account {voting_account} was already voting for committee_member {committee_member}"
                )));
            }
            options.votes.insert(vote_id);
        } else if !options.votes.remove(&vote_id) {
            return Err(WalletError::Assert(format!(
                "Account {voting_account} is already not voting for committee_member {committee_member}"
            )));
        }
        self.update_account_options(&account, options, broadcast)
    }

    /// `wallet_api::set_voting_proxy`: delegate votes to another account, or
    /// to the account itself with `None`.
    pub fn set_voting_proxy(
        &mut self,
        account_to_modify: &str,
        voting_account: Option<&str>,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let account = self.remote.get_account_object(account_to_modify)?;
        let mut options = account.options()?;
        match voting_account {
            Some(voter) => {
                let new_voting_account = self.account_id(voter)?;
                if options.voting_account == new_voting_account {
                    return Err(WalletError::Assert(format!(
                        "Voting proxy for {account_to_modify} is already set to {voter}"
                    )));
                }
                options.voting_account = new_voting_account;
            }
            None => {
                if options.voting_account == PROXY_TO_SELF_ACCOUNT {
                    return Err(WalletError::Assert(format!(
                        "Account {account_to_modify} is already voting for itself"
                    )));
                }
                options.voting_account = PROXY_TO_SELF_ACCOUNT;
            }
        }
        self.update_account_options(&account, options, broadcast)
    }

    /// `wallet_api::set_desired_witness_and_committee_member_count`.
    pub fn set_desired_witness_and_committee_member_count(
        &mut self,
        account_to_modify: &str,
        desired_number_of_witnesses: u16,
        desired_number_of_committee_members: u16,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let account = self.remote.get_account_object(account_to_modify)?;
        let mut options = account.options()?;
        if options.num_witness == desired_number_of_witnesses
            && options.num_committee == desired_number_of_committee_members
        {
            // The C++ prints the witness count for both numbers.
            return Err(WalletError::Assert(format!(
                "Account {account_to_modify} is already voting for {desired_number_of_witnesses} witnesses and {desired_number_of_witnesses} committee_members"
            )));
        }
        options.num_witness = desired_number_of_witnesses;
        options.num_committee = desired_number_of_committee_members;
        self.update_account_options(&account, options, broadcast)
    }

    /// Build, fee, validate and sign an `account_update` with new options.
    fn update_account_options(
        &mut self,
        account: &AccountObject,
        options: AccountOptions,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let account_id = AccountId::parse(&account.id()?)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        let op = AccountUpdateOperation {
            account: account_id,
            new_options: Some(options),
            ..AccountUpdateOperation::default()
        };
        self.do_operation(Operation::AccountUpdate(op), broadcast)
    }

    /// `wallet_api::get_prototype_operation`: a default operation by its C++
    /// type name, such as `transfer_operation`.
    pub fn get_prototype_operation(&self, operation_type: &str) -> WalletResult<Operation> {
        for op in Operation::all_variants() {
            let name = operation_type_name(&op);
            if name == operation_type || op.variant_name() == operation_type {
                return Ok(op);
            }
        }
        Err(WalletError::Assert(format!(
            "Unsupported operation: \"{operation_type}\""
        )))
    }

    /// The WIF of a key in the wallet, for pending registrations.
    fn get_dump_wif(&self, key: &PublicKeyType) -> Option<String> {
        self.keys.get(key).cloned()
    }
}

/// Best-effort `vesting_balance_object::get_allowed_withdraw(now)` over the
/// JSON policy representation.
fn vesting_allowed_withdraw(
    balance: &VestingBalanceObject,
    policy: &Variant,
    now: u32,
) -> Option<Asset> {
    let balance_asset = balance.balance().ok()?;
    let body = match policy {
        Variant::Array(items) => items.get(1)?.get_object().ok()?,
        Variant::Object(object) => object,
        _ => return None,
    };
    let now_tp = TimePointSec::new(now);
    // Linear policy: `[0, {begin_timestamp, vesting_cliff_seconds,
    // vesting_duration_seconds, begin_balance}]`.
    if let (Some(begin), Some(cliff), Some(duration), Some(begin_balance)) = (
        body.get("begin_timestamp"),
        body.get("vesting_cliff_seconds"),
        body.get("vesting_duration_seconds"),
        body.get("begin_balance"),
    ) {
        let begin = TimePointSec::from_variant(begin, MAX_DEPTH).ok()?;
        let cliff = cliff.as_uint64().ok()?;
        let duration = duration.as_uint64().ok()?;
        let begin_balance = begin_balance.as_int64().ok()?;
        if now_tp.sec_since_epoch() <= begin.sec_since_epoch() {
            return Some(Asset::new(0, balance_asset.asset_id));
        }
        let elapsed = u64::from(now_tp.sec_since_epoch() - begin.sec_since_epoch());
        if elapsed < cliff {
            return Some(Asset::new(0, balance_asset.asset_id));
        }
        let total_vested = if elapsed < duration {
            (i128::from(begin_balance) * i128::from(elapsed) / i128::from(duration.max(1))) as i64
        } else {
            begin_balance
        };
        let withdrawn = begin_balance - balance_asset.amount.get();
        return Some(Asset::new(
            (total_vested - withdrawn).max(0),
            balance_asset.asset_id,
        ));
    }
    // Instant policy: type tag 2.
    if matches!(policy, Variant::Array(items) if items.first().and_then(|v| v.as_uint64().ok()) == Some(2))
    {
        return Some(balance_asset);
    }
    None
}

/// The C++ `fc::get_typename<operation>::name()` suffix: `transfer_operation`.
pub fn operation_type_name(op: &Operation) -> String {
    let mut result = String::new();
    for (index, character) in op.variant_name().chars().enumerate() {
        if character.is_uppercase() {
            if index != 0 {
                result.push('_');
            }
            result.push(character.to_ascii_lowercase());
        } else {
            result.push(character);
        }
    }
    result.push_str("_operation");
    result
}

fn do_hash(algorithm: &str, hash: &str) -> WalletResult<HtlcHash> {
    // The C++ `fc::sha256(const std::string&)` family parses a hex digest;
    // `wallet_api_impl::do_hash` passes the string straight to that constructor.
    let decode = |size: usize| -> WalletResult<Vec<u8>> {
        let mut bytes = vec![0u8; size];
        let n = fc_crypto::hex::from_hex(hash.as_bytes(), &mut bytes)
            .map_err(|error| WalletError::Parse(format!("{error:?}")))?;
        if n != size {
            return Err(WalletError::Parse(format!(
                "expected {size} hash bytes, got {n}"
            )));
        }
        Ok(bytes)
    };
    let name = algorithm.to_uppercase();
    match name.as_str() {
        "RIPEMD160" => Ok(HtlcHash::Ripemd160(Ripemd160Value(
            decode(20)?.try_into().unwrap(),
        ))),
        "SHA256" => Ok(HtlcHash::Sha256(Sha256Value(
            decode(32)?.try_into().unwrap(),
        ))),
        "SHA1" => Ok(HtlcHash::Sha1(Sha1Value(decode(20)?.try_into().unwrap()))),
        "HASH160" => Ok(HtlcHash::Hash160(Hash160Value(
            decode(20)?.try_into().unwrap(),
        ))),
        other => Err(WalletError::InvalidArgument(format!(
            "Unknown algorithm '{other}'"
        ))),
    }
}

/// An operation-space public key.
fn to_op_key(key: &PublicKeyType) -> protocol::ops::common::PublicKey {
    protocol::ops::common::PublicKey::new(key.key_data.0)
}

/// An authority with one key of weight one.
fn single_key_authority(key: &PublicKeyType) -> Authority {
    let mut authority = Authority::with_threshold(1);
    authority.add_key_authority(to_op_key(key), 1);
    authority
}

/// The instance number of an object id such as `1.11.42`.
fn history_instance(id: &str) -> u64 {
    id.rsplit('.')
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

/// Format an object id, `1.2.3`.
fn format_object_id(kind: u8, instance: u64) -> String {
    format!("1.{kind}.{instance}")
}

/// `approval_delta`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApprovalDelta {
    /// Active approvals to add.
    pub active_approvals_to_add: Vec<String>,
    /// Active approvals to remove.
    pub active_approvals_to_remove: Vec<String>,
    /// Owner approvals to add.
    pub owner_approvals_to_add: Vec<String>,
    /// Owner approvals to remove.
    pub owner_approvals_to_remove: Vec<String>,
    /// Key approvals to add.
    pub key_approvals_to_add: Vec<String>,
    /// Key approvals to remove.
    pub key_approvals_to_remove: Vec<String>,
}

impl ToVariant for ApprovalDelta {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, fc_base::variant::VariantError> {
        let mut object = MutableVariantObject::new();
        let array = |items: &[String]| {
            Variant::array(items.iter().map(|item| Variant::string(item.clone())).collect())
        };
        object.set("active_approvals_to_add", array(&self.active_approvals_to_add));
        object.set(
            "active_approvals_to_remove",
            array(&self.active_approvals_to_remove),
        );
        object.set("owner_approvals_to_add", array(&self.owner_approvals_to_add));
        object.set(
            "owner_approvals_to_remove",
            array(&self.owner_approvals_to_remove),
        );
        object.set("key_approvals_to_add", array(&self.key_approvals_to_add));
        object.set("key_approvals_to_remove", array(&self.key_approvals_to_remove));
        Ok(object.as_variant())
    }
}

impl FromVariant for ApprovalDelta {
    fn from_variant(
        value: &Variant,
        _max_depth: u32,
    ) -> Result<Self, fc_base::variant::VariantError> {
        let object = value.get_object()?;
        let strings = |field: &str| -> Result<Vec<String>, fc_base::variant::VariantError> {
            match object.get(field) {
                Some(value) => value
                    .get_array()?
                    .iter()
                    .map(|entry| entry.as_string())
                    .collect(),
                None => Ok(Vec::new()),
            }
        };
        Ok(ApprovalDelta {
            active_approvals_to_add: strings("active_approvals_to_add")?,
            active_approvals_to_remove: strings("active_approvals_to_remove")?,
            owner_approvals_to_add: strings("owner_approvals_to_add")?,
            owner_approvals_to_remove: strings("owner_approvals_to_remove")?,
            key_approvals_to_add: strings("key_approvals_to_add")?,
            key_approvals_to_remove: strings("key_approvals_to_remove")?,
        })
    }
}

/// `worker_vote_delta`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerVoteDelta {
    /// Workers to vote for.
    pub vote_for: Vec<String>,
    /// Workers to vote against.
    pub vote_against: Vec<String>,
    /// Workers to abstain on.
    pub vote_abstain: Vec<String>,
}

/// `graphene::custom_operations::account_storage_map`: the custom plugin
/// operation that `account_store_map` sends in a `custom_operation`'s data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountStorageMap {
    /// Remove the entries instead of storing them.
    pub remove: bool,
    /// The catalog to write to.
    pub catalog: String,
    /// The keys and their optional values, in key order.
    pub key_values: BTreeMap<String, Option<String>>,
}

impl AccountStorageMap {
    /// `custom_operations_object_types::account_map`, the alternative of the
    /// custom plugin operation.
    pub const TYPE_ID: u64 = 0;

    /// `fc::raw::pack(custom_plugin_operation(store))`: the static variant tag
    /// then the reflected fields.
    pub fn pack(&self) -> WalletResult<Vec<u8>> {
        fn append<T: fc_io::raw_fwd::Pack + ?Sized>(
            data: &mut Vec<u8>,
            value: &T,
        ) -> WalletResult<()> {
            fc_io::raw::pack_to(data, value)
                .map_err(|error| WalletError::Parse(error.to_string()))
        }
        let mut data = Vec::new();
        append(&mut data, &fc_io::varint::UnsignedInt(Self::TYPE_ID))?;
        append(&mut data, &self.remove)?;
        append(&mut data, &self.catalog)?;
        append(&mut data, &self.key_values)?;
        Ok(data)
    }

    /// Reverse of [`Self::pack`], for reading a stored custom operation.
    pub fn unpack(data: &[u8]) -> WalletResult<Self> {
        fn take<T: fc_io::raw_fwd::Unpack>(cursor: &mut &[u8]) -> WalletResult<T> {
            fc_io::raw::unpack_from::<T, _>(cursor)
                .map_err(|error| WalletError::Parse(error.to_string()))
        }
        let mut cursor = data;
        let tag: fc_io::varint::UnsignedInt = take(&mut cursor)?;
        if tag.0 != Self::TYPE_ID {
            return Err(WalletError::Parse("not an account_storage_map".to_string()));
        }
        Ok(AccountStorageMap {
            remove: take(&mut cursor)?,
            catalog: take(&mut cursor)?,
            key_values: take(&mut cursor)?,
        })
    }
}

/// `asset_object::issuer` as an account id.
fn asset_issuer(asset: &AssetObject) -> WalletResult<AccountId> {
    AccountId::parse(&asset.issuer()?).map_err(|error| WalletError::Parse(error.to_string()))
}

/// `_operation_which_map.name_to_which`: an operation's C++ type name without
/// its `_operation` suffix.
fn operation_which_by_name(name: &str) -> Option<u64> {
    for op in Operation::all_variants() {
        let full = operation_type_name(&op);
        if full.strip_suffix("_operation") == Some(name) {
            return Some(op.which());
        }
    }
    None
}

/// `fc::from_variant_visitor<chain_parameters>`: every field that
/// `changed_values` names is replaced; unknown names are ignored.
fn apply_parameter_changes(
    current: &ChainParametersObject,
    changed_values: &VariantObject,
) -> WalletResult<ChainParametersObject> {
    let value = current.to_variant(MAX_DEPTH)?;
    let object = value.get_object()?;
    let mut updated = MutableVariantObject::new();
    for entry in object.iter() {
        let name = entry.key();
        let field = match changed_values.get(name) {
            Some(field) => field.clone(),
            None => entry.value().clone(),
        };
        updated.set(name, field);
    }
    Ok(ChainParametersObject::from_variant(
        &updated.as_variant(),
        MAX_DEPTH,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureNode;
    use crate::keys::{
        derive_private_key, private_key_to_wif, public_key_address, public_key_from_secret,
    };
    use crate::wallet::WalletApi;
    use crate::wallet_data::WalletData;
    use protocol::asset::fee_schedule::FeeParam;
    use protocol::auth::account::AccountUpdateFeeParams;
    use protocol::auth::vote::VoteIdType;
    use protocol::ops::transfer::TransferFeeParams;

    fn fixture() -> (FixtureNode, WalletApi<FixtureNode>, PublicKeyType) {
        let secret = derive_private_key("ALICE BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let wif = crate::keys::private_key_to_wif(&secret);
        let bob = public_key_from_secret(&derive_private_key("BOB BRAIN", 0).unwrap());
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_account("1.2.18", "bob", &[bob])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_asset("1.3.1", "USD", 2, "1.2.17")
            .with_balance("1.2.17", "1.3.0", 1_000_000);
        let mut wallet = WalletApi::new(WalletData::default(), node.clone()).unwrap();
        wallet.set_password("password").unwrap();
        wallet.unlock("password").unwrap();
        wallet.import_key("alice", &wif).unwrap();
        (node, wallet, public)
    }

    #[test]
    fn about_reports_the_real_revision_metadata() {
        use util_misc::git_revision::{
            GIT_REVISION_DESCRIPTION, GIT_REVISION_SHA, GIT_REVISION_UNIX_TIMESTAMP,
        };
        let (_, wallet, _) = fixture();
        let about = wallet.about();
        let mut expected_version = GIT_REVISION_DESCRIPTION.to_string();
        if let Some(position) = expected_version.find('/') {
            expected_version = expected_version[position + 1..].to_string();
        }
        assert_eq!(
            about.get("client_version").unwrap().as_string().unwrap(),
            expected_version
        );
        for key in ["graphene_revision", "fc_revision"] {
            let value = about.get(key).unwrap().as_string().unwrap();
            assert_eq!(value, GIT_REVISION_SHA);
            assert_eq!(value.len(), 40);
        }
        for key in ["graphene_revision_age", "fc_revision_age"] {
            let age = about.get(key).unwrap().as_string().unwrap();
            assert!(!age.is_empty());
        }
        assert!(GIT_REVISION_UNIX_TIMESTAMP > 0);
    }

    #[test]
    fn transfer_builds_signs_and_broadcasts() {
        let (node, mut wallet, public) = fixture();
        let tx = wallet
            .transfer("alice", "bob", "1.5", "BTS", "", true)
            .unwrap();
        assert_eq!(tx.signatures.len(), 1);
        assert!(tx.transaction.expiration.sec_since_epoch() > 0);
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
        let signers = wallet.get_transaction_signers(&tx).unwrap();
        assert_eq!(signers.len(), 1);
        assert!(signers.contains(&public));
        let op = &tx.transaction.operations[0];
        match op {
            Operation::Transfer(transfer) => {
                assert_eq!(transfer.amount, Asset::new(150000, AssetId::new(0).unwrap()));
                assert_eq!(transfer.from, AccountId::new(17).unwrap());
                assert_eq!(transfer.to, AccountId::new(18).unwrap());
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn transfer_with_memo_round_trips_through_the_wallet() {
        let (_, mut wallet, _) = fixture();
        let tx = wallet
            .transfer("alice", "bob", "1", "BTS", "hi bob", false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::Transfer(transfer) => {
                let memo = transfer.memo.as_ref().expect("memo");
                assert_eq!(wallet.read_memo(memo).unwrap(), "hi bob");
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn a_locked_wallet_cannot_transfer() {
        let (_, mut wallet, _) = fixture();
        wallet.lock().unwrap();
        assert_eq!(
            wallet.transfer("alice", "bob", "1", "BTS", "", false),
            Err(WalletError::WalletLocked)
        );
    }

    #[test]
    fn selling_an_asset_creates_a_limit_order() {
        let (_, mut wallet, _) = fixture();
        let tx = wallet
            .sell_asset("alice", "2", "BTS", "1", "USD", 60, false, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::LimitOrderCreate(order) => {
                assert_eq!(order.amount_to_sell, Asset::new(200000, AssetId::new(0).unwrap()));
                assert!(order.expiration.sec_since_epoch() > 0);
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn cancelling_an_order_reads_the_seller() {
        let (node, mut wallet, _) = fixture();
        let mut order = MutableVariantObject::new();
        order.set("id", Variant::string("1.7.5"));
        order.set("seller", Variant::string("1.2.17"));
        let node = FixtureNode {
            objects: {
                let mut objects = node.objects.clone();
                objects.insert("1.7.5".to_string(), order.as_variant());
                objects
            },
            ..node
        };
        wallet.remote = node;
        let tx = wallet.cancel_order("1.7.5", false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::LimitOrderCancel(cancel) => {
                assert_eq!(cancel.fee_paying_account, AccountId::new(17).unwrap());
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn order_queries_use_the_fixture_database() {
        let (node, mut wallet, _) = fixture();
        let mut order = MutableVariantObject::new();
        order.set("id", Variant::string("1.7.5"));
        order.set("seller", Variant::string("1.2.17"));
        let node = FixtureNode {
            limit_orders: vec![order.as_variant()],
            ..node
        };
        wallet.remote = node;
        let orders = wallet.get_limit_orders("BTS", "USD", 10).unwrap();
        assert_eq!(orders.len(), 1);
        let book = wallet.get_order_book("BTS", "USD", 10).unwrap();
        assert_eq!(book.base().unwrap().symbol().unwrap(), "BTS");
        assert_eq!(book.quote().unwrap().symbol().unwrap(), "USD");
        assert_eq!(book.bids().unwrap().len(), 0);
        assert_eq!(book.asks().unwrap().len(), 0);
    }

    #[test]
    fn builder_transactions_track_handles_and_operations() {
        let (_, mut wallet, _) = fixture();
        let first = wallet.begin_builder_transaction();
        let second = wallet.begin_builder_transaction();
        assert_eq!((first, second), (0, 1));
        let op = wallet.get_prototype_operation("transfer_operation").unwrap();
        wallet.add_operation_to_builder_transaction(first, op.clone()).unwrap();
        assert_eq!(wallet.preview_builder_transaction(first).unwrap().operations.len(), 1);
        assert!(matches!(
            wallet.add_operation_to_builder_transaction(9, op.clone()),
            Err(WalletError::BuilderNotFound(9))
        ));
        assert!(matches!(
            wallet.replace_operation_in_builder_transaction(first, 5, op.clone()),
            Err(WalletError::OperationIndexOutOfRange { handle: 0, index: 5, .. })
        ));
        wallet.replace_operation_in_builder_transaction(first, 0, op).unwrap();
        wallet.remove_builder_transaction(first).unwrap();
        assert!(matches!(
            wallet.preview_builder_transaction(first),
            Err(WalletError::BuilderNotFound(0))
        ));
    }

    #[test]
    fn prototype_operations_use_the_cpp_type_names() {
        let (_, wallet, _) = fixture();
        let op = wallet.get_prototype_operation("transfer_operation").unwrap();
        assert_eq!(op.variant_name(), "Transfer");
        assert!(matches!(
            wallet.get_prototype_operation("nope_operation"),
            Err(WalletError::Assert(_))
        ));
    }

    #[test]
    fn account_queries_go_through_the_remote() {
        let (_, wallet, _) = fixture();
        assert_eq!(wallet.get_account("alice").unwrap().name().unwrap(), "alice");
        assert_eq!(
            wallet.get_account_id("alice").unwrap(),
            AccountId::new(17).unwrap()
        );
        assert_eq!(wallet.get_account_count().unwrap(), 2);
        assert_eq!(wallet.get_asset_count().unwrap(), 2);
        let balances = wallet.list_account_balances("alice").unwrap();
        assert_eq!(balances[0].amount.value(), 1_000_000);
        assert!(matches!(
            wallet.get_account("nobody"),
            Err(WalletError::AccountNotFound(_))
        ));
    }

    #[test]
    fn info_reports_the_head_block() {
        let (_, wallet, _) = fixture();
        let info = wallet.info().unwrap();
        let object = info.get_object().unwrap();
        assert_eq!(object.get("head_block_num").unwrap().as_uint64().unwrap(), 100);
        assert_eq!(object.get("participation").unwrap().as_string().unwrap(), "0.00");
        assert_eq!(
            wallet.head_block().unwrap(),
            HeadBlock {
                number: 100,
                id: "0000000000000000000000000000000000000000".to_string(),
                time: 1_600_000_000
            }
        );
    }

    #[test]
    fn account_history_is_printed() {
        let (node, wallet, _) = fixture();
        let mut op = MutableVariantObject::new();
        op.set("from", Variant::string("1.2.17"));
        op.set("to", Variant::string("1.2.18"));
        op.set(
            "amount",
            Asset::new(100000, AssetId::new(0).unwrap()).to_variant(MAX_DEPTH).unwrap(),
        );
        op.set("fee", Asset::new(0, AssetId::new(0).unwrap()).to_variant(MAX_DEPTH).unwrap());
        op.set("memo", Variant::Null);
        op.set("extensions", Variant::array(Vec::new()));
        let operation = Variant::array(vec![Variant::uint64(0), op.as_variant()]);
        let mut history = MutableVariantObject::new();
        history.set("id", Variant::string("1.11.1"));
        history.set("op", operation);
        history.set("result", Variant::uint64(0));
        history.set("block_num", Variant::uint64(5));
        history.set("trx_in_block", Variant::uint64(0));
        history.set("block_time", Variant::string("2020-09-13T12:26:40"));
        let node = FixtureNode {
            history: vec![history.as_variant()],
            ..node
        };
        let mut wallet = wallet;
        wallet.remote = node;
        let details = wallet.get_account_history("alice", 10).unwrap();
        assert_eq!(details.len(), 1);
        assert!(details[0].description.starts_with("Transfer 1 BTS from"));
        assert_eq!(details[0].op.id().unwrap(), "1.11.1");
    }

    fn unlocked_wallet(node: FixtureNode) -> WalletApi<FixtureNode> {
        let mut wallet = WalletApi::new(WalletData::default(), node).unwrap();
        wallet.set_password("password").unwrap();
        wallet.unlock("password").unwrap();
        wallet
    }

    fn alice() -> (PublicKeyType, String) {
        let secret = derive_private_key("ALICE BRAIN", 0).unwrap();
        (public_key_from_secret(&secret), private_key_to_wif(&secret))
    }

    fn import_fixture() -> (FixtureNode, WalletApi<FixtureNode>, PublicKeyType, String) {
        let (public, wif) = alice();
        let owner = public_key_address(&public);
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_balance_object(
                "1.15.0",
                &owner,
                Asset::new(500_000, AssetId::new(0).unwrap()),
            );
        let mut wallet = unlocked_wallet(node.clone());
        wallet.import_key("alice", &wif).unwrap();
        (node, wallet, public, wif)
    }

    fn voting_fixture() -> (FixtureNode, WalletApi<FixtureNode>) {
        let (public, wif) = alice();
        let bob = public_key_from_secret(&derive_private_key("BOB BRAIN", 0).unwrap());
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_account("1.2.18", "bob", &[bob])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_witness("1.6.0", "1.2.17", "1:0")
            .with_committee_member("1.5.0", "1.2.17", "0:0");
        let mut wallet = unlocked_wallet(node.clone());
        wallet.import_key("alice", &wif).unwrap();
        (node, wallet)
    }

    fn vesting_fixture() -> (FixtureNode, WalletApi<FixtureNode>) {
        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_vesting_balance(
                "1.13.0",
                "1.2.17",
                Asset::new(500_000, AssetId::new(0).unwrap()),
            )
            .with_witness_pay_vb("1.6.0", "1.2.17", "1:0", Some("1.13.0"));
        let mut wallet = unlocked_wallet(node.clone());
        wallet.import_key("alice", &wif).unwrap();
        (node, wallet)
    }

    #[test]
    fn import_balance_claims_matching_balance_objects() {
        let (_node, mut wallet, public, wif) = import_fixture();
        let txs = wallet.import_balance("alice", &[wif], false).unwrap();
        assert_eq!(txs.len(), 1);
        let tx = &txs[0];
        assert_eq!(tx.transaction.operations.len(), 1);
        match &tx.transaction.operations[0] {
            Operation::BalanceClaim(claim) => {
                assert_eq!(claim.deposit_to_account, AccountId::new(17).unwrap());
                assert_eq!(claim.balance_to_claim.to_string(), "1.15.0");
                assert_eq!(
                    claim.total_claimed,
                    Asset::new(500_000, AssetId::new(0).unwrap())
                );
                assert_eq!(claim.balance_owner_key, to_op_key(&public));
                assert_eq!(claim.fee, Asset::default());
            }
            other => panic!("unexpected op {other:?}"),
        }
        // The account key also owns the balance, so the duplicate signature
        // is removed.
        assert_eq!(tx.signatures.len(), 1);
        // The returned JSON is a signed_transaction with operations and
        // signatures.
        let json = tx.to_variant(MAX_DEPTH).unwrap();
        let object = json.get_object().unwrap();
        assert_eq!(
            object.get("signatures").unwrap().get_array().unwrap().len(),
            1
        );
        let operations = object.get("operations").unwrap().get_array().unwrap();
        assert_eq!(operations[0].get_array().unwrap()[0].as_uint64().unwrap(), 37);
    }

    #[test]
    fn import_balance_broadcasts_each_transaction_when_asked() {
        let (_node, mut wallet, _public, wif) = import_fixture();
        let txs = wallet.import_balance("alice", &[wif], true).unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
    }

    #[test]
    fn import_balance_with_an_unrelated_key_claims_nothing() {
        let (_node, mut wallet, _public, _wif) = import_fixture();
        let other = private_key_to_wif(&derive_private_key("BOB BRAIN", 0).unwrap());
        assert!(wallet.import_balance("alice", &[other], false).unwrap().is_empty());
    }

    #[test]
    fn import_balance_wildcard_uses_the_wallets_extra_keys() {
        let (_node, mut wallet, _public, _wif) = import_fixture();
        // import_key recorded alice's key in extra_keys.
        let txs = wallet
            .import_balance("alice", &["*".to_string(), "*".to_string()], false)
            .unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0].transaction.operations.len(), 1);
    }

    #[test]
    fn import_balance_requires_an_unlocked_wallet() {
        let (_node, mut wallet, _public, wif) = import_fixture();
        wallet.lock().unwrap();
        assert!(matches!(
            wallet.import_balance("alice", &[wif], false),
            Err(WalletError::WalletLocked)
        ));
    }

    #[test]
    fn import_balance_rejects_an_invalid_wif() {
        let (_node, mut wallet, _public, _wif) = import_fixture();
        assert!(matches!(
            wallet.import_balance("alice", &["not a wif".to_string()], false),
            Err(WalletError::InvalidPrivateKey)
        ));
    }

    #[test]
    fn import_balance_groups_at_most_thirty_claims_per_transaction() {
        let (public, wif) = alice();
        let owner = public_key_address(&public);
        let mut node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17");
        for index in 0..31 {
            node = node.with_balance_object(
                &format!("1.15.{index}"),
                &owner,
                Asset::new(100, AssetId::new(0).unwrap()),
            );
        }
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        let txs = wallet.import_balance("alice", &[wif], false).unwrap();
        assert_eq!(txs.len(), 2);
        assert_eq!(txs[0].transaction.operations.len(), 30);
        assert_eq!(txs[1].transaction.operations.len(), 1);
    }

    #[test]
    fn import_balance_claims_only_the_vested_available_amount() {
        let (public, wif) = alice();
        let owner = public_key_address(&public);
        let now = 1_600_000_000u32;
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_vesting_balance_object(
                "1.15.0",
                &owner,
                Asset::new(1000, AssetId::new(0).unwrap()),
                now - 100,
                0,
                1000,
                1000,
            )
            // Not vested yet: skipped.
            .with_vesting_balance_object(
                "1.15.1",
                &owner,
                Asset::new(1000, AssetId::new(0).unwrap()),
                now,
                0,
                1000,
                1000,
            );
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        let txs = wallet.import_balance("alice", &[wif], false).unwrap();
        assert_eq!(txs.len(), 1);
        match &txs[0].transaction.operations[0] {
            Operation::BalanceClaim(claim) => {
                assert_eq!(
                    claim.total_claimed,
                    Asset::new(100, AssetId::new(0).unwrap())
                );
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn witness_votes_are_added() {
        let (_node, mut wallet) = voting_fixture();
        let tx = wallet.vote_for_witness("alice", "alice", true, false).unwrap();
        let update = match &tx.transaction.operations[0] {
            Operation::AccountUpdate(update) => update,
            other => panic!("unexpected op {other:?}"),
        };
        let options = update.new_options.as_ref().unwrap();
        assert!(options.votes.contains(&VoteIdType::parse("1:0").unwrap()));
        assert_eq!(tx.signatures.len(), 1);
        // The JSON form nests the options under new_options.
        let value = tx.transaction.operations[0].to_variant(MAX_DEPTH).unwrap();
        let array = value.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 6);
        let body = array[1].get_object().unwrap();
        let votes = body
            .index("new_options")
            .unwrap()
            .get_object()
            .unwrap()
            .index("votes")
            .unwrap();
        assert_eq!(votes.get_array().unwrap()[0].as_string().unwrap(), "1:0");
    }

    #[test]
    fn witness_vote_changes_reject_duplicates() {
        let (public, wif) = alice();
        let voted = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_witness("1.6.0", "1.2.17", "1:0")
            .with_account_votes("1.2.17", &["1:0"], 0, 0);
        let mut wallet = unlocked_wallet(voted);
        wallet.import_key("alice", &wif).unwrap();
        assert!(matches!(
            wallet.vote_for_witness("alice", "alice", true, false),
            Err(WalletError::Assert(message)) if message.contains("was already voting")
        ));

        let (_node, mut wallet) = voting_fixture();
        assert!(matches!(
            wallet.vote_for_witness("alice", "alice", false, false),
            Err(WalletError::Assert(message)) if message.contains("already not voting")
        ));
    }

    #[test]
    fn witness_votes_are_removed() {
        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_witness("1.6.0", "1.2.17", "1:0")
            .with_account_votes("1.2.17", &["1:0"], 0, 0);
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        let tx = wallet.vote_for_witness("alice", "alice", false, false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::AccountUpdate(update) => {
                assert!(update.new_options.as_ref().unwrap().votes.is_empty());
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn committee_votes_are_added_and_removed() {
        let (_node, mut wallet) = voting_fixture();
        let tx = wallet
            .vote_for_committee_member("alice", "alice", true, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AccountUpdate(update) => {
                let options = update.new_options.as_ref().unwrap();
                assert!(options.votes.contains(&VoteIdType::parse("0:0").unwrap()));
            }
            other => panic!("unexpected op {other:?}"),
        }

        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_committee_member("1.5.0", "1.2.17", "0:0")
            .with_account_votes("1.2.17", &["0:0"], 0, 0);
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        let tx = wallet
            .vote_for_committee_member("alice", "alice", false, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AccountUpdate(update) => {
                assert!(update.new_options.as_ref().unwrap().votes.is_empty());
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn voting_for_an_unregistered_witness_fails() {
        let (_node, mut wallet) = voting_fixture();
        assert!(matches!(
            wallet.vote_for_witness("alice", "bob", true, false),
            Err(WalletError::Assert(message)) if message.contains("is not registered as a witness")
        ));
    }

    #[test]
    fn voting_for_an_unknown_account_fails() {
        let (_node, mut wallet) = voting_fixture();
        assert!(matches!(
            wallet.vote_for_witness("nobody", "alice", true, false),
            Err(WalletError::AccountNotFound(_))
        ));
    }

    #[test]
    fn a_wallet_without_the_account_key_leaves_the_vote_unsigned() {
        let (public, _wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_witness("1.6.0", "1.2.17", "1:0");
        let mut wallet = unlocked_wallet(node);
        let tx = wallet.vote_for_witness("alice", "alice", true, false).unwrap();
        assert!(tx.signatures.is_empty());
    }

    #[test]
    fn set_voting_proxy_delegates_and_clears() {
        let (_node, mut wallet) = voting_fixture();
        let tx = wallet.set_voting_proxy("alice", Some("bob"), false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::AccountUpdate(update) => {
                assert_eq!(
                    update.new_options.as_ref().unwrap().voting_account,
                    AccountId::new(18).unwrap()
                );
            }
            other => panic!("unexpected op {other:?}"),
        }
        // The fixture account still votes for itself, so clearing is a no-op.
        assert!(matches!(
            wallet.set_voting_proxy("alice", None, false),
            Err(WalletError::Assert(message)) if message.contains("already voting for itself")
        ));
    }

    #[test]
    fn set_voting_proxy_rejects_the_current_proxy() {
        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_account("1.2.18", "bob", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_account_proxy("1.2.17", "1.2.18");
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        assert!(matches!(
            wallet.set_voting_proxy("alice", Some("bob"), false),
            Err(WalletError::Assert(message)) if message.contains("is already set to bob")
        ));
    }

    #[test]
    fn desired_counts_are_written_to_the_account_options() {
        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_account_votes("1.2.17", &["1:0", "0:1"], 0, 0);
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        let tx = wallet
            .set_desired_witness_and_committee_member_count("alice", 1, 1, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AccountUpdate(update) => {
                let options = update.new_options.as_ref().unwrap();
                assert_eq!((options.num_witness, options.num_committee), (1, 1));
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn desired_counts_must_not_exceed_the_votes() {
        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_account_votes("1.2.17", &["1:0", "0:1"], 0, 0);
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        // Only one witness vote.
        assert!(matches!(
            wallet.set_desired_witness_and_committee_member_count("alice", 2, 1, false),
            Err(WalletError::Assert(message)) if message.contains("fewer witnesses")
        ));
    }

    #[test]
    fn desired_counts_reject_the_current_counts() {
        let (public, wif) = alice();
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17")
            .with_account_votes("1.2.17", &["1:0", "0:1"], 1, 1);
        let mut wallet = unlocked_wallet(node);
        wallet.import_key("alice", &wif).unwrap();
        assert!(matches!(
            wallet.set_desired_witness_and_committee_member_count("alice", 1, 1, false),
            Err(WalletError::Assert(message)) if message.contains("is already voting for")
        ));
    }

    #[test]
    fn withdraw_vesting_from_a_witness_pay_balance() {
        let (_node, mut wallet) = vesting_fixture();
        let tx = wallet.withdraw_vesting("alice", "1", "BTS", false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::VestingBalanceWithdraw(withdraw) => {
                assert_eq!(withdraw.vesting_balance.to_string(), "1.13.0");
                assert_eq!(withdraw.owner, AccountId::new(17).unwrap());
                assert_eq!(
                    withdraw.amount,
                    Asset::new(100_000, AssetId::new(0).unwrap())
                );
            }
            other => panic!("unexpected op {other:?}"),
        }
        assert_eq!(tx.signatures.len(), 1);
        assert!(wallet.remote.broadcast_transactions().is_empty());
    }

    #[test]
    fn withdraw_vesting_accepts_a_vesting_balance_id_and_broadcasts() {
        let (_node, mut wallet) = vesting_fixture();
        wallet.withdraw_vesting("1.13.0", "0.5", "BTS", true).unwrap();
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
        // The witness-id form resolves the witness by id.
        wallet.withdraw_vesting("1.6.0", "0.5", "BTS", false).unwrap();
        assert!(matches!(
            wallet.withdraw_vesting("1.13.9", "0.5", "BTS", false),
            Err(WalletError::Assert(message)) if message.contains("not found")
        ));
    }

    #[test]
    fn withdraw_vesting_rejects_a_zero_amount() {
        let (_node, mut wallet) = vesting_fixture();
        for amount in ["0", "-1"] {
            assert!(matches!(
                wallet.withdraw_vesting("alice", amount, "BTS", false),
                Err(WalletError::Assert(message)) if message.contains("amount must be positive")
            ));
        }
    }

    #[test]
    fn withdraw_vesting_leaves_the_balance_check_to_the_chain() {
        let (node, mut wallet) = vesting_fixture();
        let node = FixtureNode {
            broadcast_error: Some("insufficient balance".to_string()),
            ..node
        };
        wallet.remote = node;
        // More than the vesting balance holds: built locally...
        let tx = wallet.withdraw_vesting("alice", "10", "BTS", false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::VestingBalanceWithdraw(withdraw) => {
                assert_eq!(
                    withdraw.amount,
                    Asset::new(1_000_000, AssetId::new(0).unwrap())
                );
            }
            other => panic!("unexpected op {other:?}"),
        }
        // ...and rejected by the chain on broadcast.
        assert!(matches!(
            wallet.withdraw_vesting("alice", "10", "BTS", true),
            Err(WalletError::BroadcastFailed(message)) if message.contains("insufficient balance")
        ));
    }

    #[test]
    fn withdraw_vesting_rejects_an_unknown_witness() {
        let (_node, mut wallet) = vesting_fixture();
        assert!(matches!(
            wallet.withdraw_vesting("nobody", "1", "BTS", false),
            Err(WalletError::Assert(message)) if message.contains("No account or witness named nobody")
        ));
    }

    #[test]
    fn withdraw_vesting_needs_a_witness_pay_balance() {
        let (_node, mut wallet) = voting_fixture();
        assert!(matches!(
            wallet.withdraw_vesting("alice", "1", "BTS", false),
            Err(WalletError::Assert(message)) if message.contains("pay balance")
        ));
    }

    // ---- asset administration ----

    /// Asset options whose core exchange rate is core/`asset`, which both
    /// `asset_update_operation` and a feed need.
    fn core_exchange_options(asset: u64) -> AssetOptions {
        AssetOptions {
            core_exchange_rate: AssetPrice::new(
                Asset::new(1, AssetId::default()),
                Asset::new(1, AssetId::new(asset).unwrap()),
            ),
            ..AssetOptions::default()
        }
    }

    /// The options `asset_create_operation` needs: a positive core exchange
    /// rate whose non-core side is the placeholder asset `1.3.1`.
    fn create_options() -> AssetOptions {
        core_exchange_options(1)
    }

    #[test]
    fn creating_an_asset_builds_and_signs_the_create_operation() {
        let (_, mut wallet, _) = fixture();
        let options = create_options();
        let tx = wallet
            .create_asset("alice", "NEW", 4, options.clone(), None, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetCreate(create) => {
                assert_eq!(create.issuer, AccountId::new(17).unwrap());
                assert_eq!(create.symbol, "NEW");
                assert_eq!(create.precision, 4);
                assert_eq!(create.common_options, options);
                assert!(create.bitasset_opts.is_none());
            }
            other => panic!("unexpected op {other:?}"),
        }
        assert_eq!(tx.signatures.len(), 1);
        assert!(wallet.remote.broadcast_transactions().is_empty());
        // JSON: [tag, {issuer, symbol, precision, common_options, ...}].
        let value = tx.transaction.operations[0].to_variant(MAX_DEPTH).unwrap();
        let array = value.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 10);
        let body = array[1].get_object().unwrap();
        assert_eq!(body.index("symbol").unwrap().as_string().unwrap(), "NEW");
        assert_eq!(body.index("precision").unwrap().as_uint64().unwrap(), 4);
        assert_eq!(
            body.index("issuer").unwrap().as_string().unwrap(),
            "1.2.17"
        );
        assert!(body.index("bitasset_opts").unwrap().is_null());
        assert!(!body
            .index("is_prediction_market")
            .unwrap()
            .as_bool()
            .unwrap());
    }

    #[test]
    fn creating_an_asset_checks_the_symbol_issuer_and_options() {
        let (_, mut wallet, _) = fixture();
        assert!(matches!(
            wallet.create_asset("alice", "BTS", 5, AssetOptions::default(), None, false),
            Err(WalletError::Assert(message)) if message.contains("already exists")
        ));
        assert!(matches!(
            wallet.create_asset("nobody", "NEW", 5, AssetOptions::default(), None, false),
            Err(WalletError::AccountNotFound(_))
        ));
        let mut options = create_options();
        options.max_supply = fc_base::safe::Safe::new(0);
        assert!(matches!(
            wallet.create_asset("alice", "NEW", 5, options, None, false),
            Err(WalletError::Assert(message)) if message.contains("max_supply")
        ));
    }

    #[test]
    fn creating_a_market_issued_asset_carries_the_bitasset_options() {
        let (_, mut wallet, _) = fixture();
        let bitasset = BitassetOptions::default();
        let tx = wallet
            .create_asset(
                "alice",
                "MIA",
                2,
                create_options(),
                Some(bitasset.clone()),
                true,
            )
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetCreate(create) => assert_eq!(create.bitasset_opts, Some(bitasset)),
            other => panic!("unexpected op {other:?}"),
        }
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
    }

    #[test]
    fn updating_an_asset_replaces_its_options() {
        let (_, mut wallet, _) = fixture();
        let options = core_exchange_options(1);
        let tx = wallet
            .update_asset("USD", None, options.clone(), false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetUpdate(update) => {
                assert_eq!(update.issuer, AccountId::new(17).unwrap());
                assert_eq!(update.asset_to_update, AssetId::new(1).unwrap());
                assert_eq!(update.new_options, options);
                assert!(update.new_issuer.is_none());
            }
            other => panic!("unexpected op {other:?}"),
        }
        let value = tx.transaction.operations[0].to_variant(MAX_DEPTH).unwrap();
        let array = value.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 11);
        assert!(array[1]
            .get_object()
            .unwrap()
            .index("new_issuer")
            .unwrap()
            .is_null());
    }

    #[test]
    fn updating_an_asset_rejects_a_new_issuer_and_unknown_assets() {
        let (_, mut wallet, _) = fixture();
        let options = core_exchange_options(1);
        assert!(matches!(
            wallet.update_asset("USD", Some("bob"), options.clone(), false),
            Err(WalletError::Assert(message)) if message.contains("no longer supported")
        ));
        assert!(matches!(
            wallet.update_asset("NOPE", None, options, false),
            Err(WalletError::Assert(message)) if message.contains("No asset with that symbol exists")
        ));
    }

    #[test]
    fn updating_the_asset_issuer_builds_the_issuer_operation() {
        let (_, mut wallet, _) = fixture();
        let tx = wallet.update_asset_issuer("USD", "bob", false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetUpdateIssuer(update) => {
                assert_eq!(update.issuer, AccountId::new(17).unwrap());
                assert_eq!(update.asset_to_update, AssetId::new(1).unwrap());
                assert_eq!(update.new_issuer, AccountId::new(18).unwrap());
            }
            other => panic!("unexpected op {other:?}"),
        }
        assert!(matches!(
            wallet.update_asset_issuer("USD", "alice", false),
            Err(WalletError::Assert(message)) if message.contains("must differ")
        ));
        assert!(matches!(
            wallet.update_asset_issuer("NOPE", "bob", false),
            Err(WalletError::Assert(message)) if message.contains("No asset")
        ));
        assert!(matches!(
            wallet.update_asset_issuer("USD", "nobody", false),
            Err(WalletError::AccountNotFound(_))
        ));
    }

    #[test]
    fn updating_bitasset_options_validates_them() {
        let (_, mut wallet, _) = fixture();
        let tx = wallet
            .update_bitasset("USD", BitassetOptions::default(), false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetUpdateBitasset(update) => {
                assert_eq!(update.issuer, AccountId::new(17).unwrap());
                assert_eq!(update.asset_to_update, AssetId::new(1).unwrap());
                assert_eq!(update.new_options, BitassetOptions::default());
            }
            other => panic!("unexpected op {other:?}"),
        }
        let mut invalid = BitassetOptions::default();
        invalid.minimum_feeds = 0;
        assert!(matches!(
            wallet.update_bitasset("USD", invalid, false),
            Err(WalletError::Assert(message)) if message.contains("minimum_feeds")
        ));
        assert!(matches!(
            wallet.update_bitasset("NOPE", BitassetOptions::default(), false),
            Err(WalletError::Assert(message)) if message.contains("No asset")
        ));
    }

    #[test]
    fn updating_feed_producers_resolves_each_account() {
        let (_, mut wallet, _) = fixture();
        let tx = wallet
            .update_asset_feed_producers(
                "USD",
                &["alice".to_string(), "bob".to_string()],
                false,
            )
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetUpdateFeedProducers(update) => {
                assert_eq!(update.issuer, AccountId::new(17).unwrap());
                assert!(update
                    .new_feed_producers
                    .contains(&AccountId::new(17).unwrap()));
                assert!(update
                    .new_feed_producers
                    .contains(&AccountId::new(18).unwrap()));
            }
            other => panic!("unexpected op {other:?}"),
        }
        assert!(matches!(
            wallet.update_asset_feed_producers("USD", &["nobody".to_string()], false),
            Err(WalletError::AccountNotFound(_))
        ));
    }

    #[test]
    fn publishing_a_feed_builds_the_publish_operation() {
        let (_, mut wallet, _) = fixture();
        let usd = AssetId::new(1).unwrap();
        let core = AssetId::default();
        let feed = PriceFeed {
            settlement_price: AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
            core_exchange_rate: AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
            ..PriceFeed::default()
        };
        let tx = wallet
            .publish_asset_feed("alice", "USD", feed, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetPublishFeed(publish) => {
                assert_eq!(publish.publisher, AccountId::new(17).unwrap());
                assert_eq!(publish.asset_id, usd);
                assert_eq!(publish.feed, feed);
            }
            other => panic!("unexpected op {other:?}"),
        }
        // A feed without a settlement price fails the operation's validation.
        let null_feed = PriceFeed {
            core_exchange_rate: AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
            ..PriceFeed::default()
        };
        assert!(matches!(
            wallet.publish_asset_feed("alice", "USD", null_feed, false),
            Err(WalletError::Assert(message)) if message.contains("settlement price must not be null")
        ));
    }

    #[test]
    fn claiming_the_fee_pool_uses_the_core_asset() {
        let (_, mut wallet, _) = fixture();
        // The default fee is in the core asset, which is what the operation
        // wants: the claimed amount is core, the fee is not the pool asset.
        let tx = wallet.claim_asset_fee_pool("USD", "1.5", false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetClaimPool(claim) => {
                assert_eq!(claim.issuer, AccountId::new(17).unwrap());
                assert_eq!(claim.asset_id, AssetId::new(1).unwrap());
                assert_eq!(claim.amount_to_claim, Asset::new(150_000, AssetId::default()));
            }
            other => panic!("unexpected op {other:?}"),
        }
        // Paying the fee in the pool asset itself is rejected.
        let (node, mut wallet, _) = fixture();
        let mut node = node;
        node.fees = node
            .fees
            .clone()
            .with_fee(47, Asset::new(100, AssetId::new(1).unwrap()));
        wallet.remote = node;
        assert!(matches!(
            wallet.claim_asset_fee_pool("USD", "1", false),
            Err(WalletError::Assert(message)) if message.contains("fee asset must differ")
        ));
        assert!(matches!(
            wallet.claim_asset_fee_pool("NOPE", "1", false),
            Err(WalletError::Assert(message)) if message.contains("No asset")
        ));
    }

    #[test]
    fn global_settling_an_asset_checks_the_price() {
        let (_, mut wallet, _) = fixture();
        let usd = AssetId::new(1).unwrap();
        let price = AssetPrice::new(Asset::new(1, usd), Asset::new(1, AssetId::default()));
        let tx = wallet.global_settle_asset("USD", price, false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::AssetGlobalSettle(settle) => {
                assert_eq!(settle.issuer, AccountId::new(17).unwrap());
                assert_eq!(settle.asset_to_settle, usd);
                assert_eq!(settle.settle_price, price);
            }
            other => panic!("unexpected op {other:?}"),
        }
        // The price's base must be the settled asset.
        let wrong = AssetPrice::new(Asset::new(1, AssetId::default()), Asset::new(1, usd));
        assert!(matches!(
            wallet.global_settle_asset("USD", wrong, false),
            Err(WalletError::Assert(message)) if message.contains("must be the base asset")
        ));
    }

    #[test]
    fn bidding_collateral_uses_the_bitasset_backing_asset() {
        let (node, mut wallet, _) = fixture();
        wallet.remote = node.with_bitasset_data("1.3.1", "1.4.0", "1.3.0");
        let tx = wallet.bid_collateral("alice", "1", "USD", "2", false).unwrap();
        match &tx.transaction.operations[0] {
            Operation::BidCollateral(bid) => {
                assert_eq!(bid.bidder, AccountId::new(17).unwrap());
                assert_eq!(bid.debt_covered, Asset::new(100, AssetId::new(1).unwrap()));
                assert_eq!(
                    bid.additional_collateral,
                    Asset::new(200_000, AssetId::default())
                );
            }
            other => panic!("unexpected op {other:?}"),
        }
        // BTS is not a bitasset.
        assert!(matches!(
            wallet.bid_collateral("alice", "1", "BTS", "1", false),
            Err(WalletError::Assert(message)) if message.contains("Not a bitasset")
        ));
        // Debt without collateral is rejected by the operation.
        assert!(matches!(
            wallet.bid_collateral("alice", "1", "USD", "0", false),
            Err(WalletError::Assert(message)) if message.contains("both amounts must be positive")
        ));
    }

    #[test]
    fn asset_administration_broadcasts_when_asked() {
        let (_, mut wallet, _) = fixture();
        wallet
            .update_asset("USD", None, core_exchange_options(1), true)
            .unwrap();
        wallet.update_asset_issuer("USD", "bob", true).unwrap();
        wallet
            .update_bitasset("USD", BitassetOptions::default(), true)
            .unwrap();
        wallet
            .update_asset_feed_producers("USD", &["alice".to_string()], true)
            .unwrap();
        wallet.claim_asset_fee_pool("USD", "1", true).unwrap();
        let usd = AssetId::new(1).unwrap();
        let core = AssetId::default();
        let feed = PriceFeed {
            settlement_price: AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
            core_exchange_rate: AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
            ..PriceFeed::default()
        };
        wallet.publish_asset_feed("alice", "USD", feed, true).unwrap();
        wallet
            .global_settle_asset(
                "USD",
                AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
                true,
            )
            .unwrap();
        wallet.remote = wallet.remote.clone().with_bitasset_data("1.3.1", "1.4.0", "1.3.0");
        wallet
            .bid_collateral("alice", "1", "USD", "2", true)
            .unwrap();
        assert_eq!(wallet.remote.broadcast_transactions().len(), 8);
    }

    #[test]
    fn asset_operations_report_chain_rejections() {
        let (node, mut wallet, _) = fixture();
        let mut node = node;
        node.broadcast_error = Some("asset symbol already exists".to_string());
        wallet.remote = node;
        assert!(matches!(
            wallet.create_asset("alice", "NEW", 4, create_options(), None, true),
            Err(WalletError::BroadcastFailed(message)) if message.contains("asset symbol already exists")
        ));
    }

    // ---- proposals and account storage ----

    /// The global properties with `parameters` set to the given chain
    /// parameters, as the chain would report them.
    fn with_parameters(node: FixtureNode, parameters: &ChainParametersObject) -> FixtureNode {
        let mut global = MutableVariantObject::new();
        global.set("parameters", parameters.to_variant(MAX_DEPTH).unwrap());
        node.with_global_properties(global.as_variant())
    }

    #[test]
    fn proposing_a_parameter_change_wraps_it_in_a_proposal() {
        let (node, mut wallet, _) = fixture();
        let current = ChainParametersObject::default();
        wallet.remote = with_parameters(node, &current);
        let mut changed = MutableVariantObject::new();
        changed.set("maximum_transaction_size", Variant::uint64(2_097_152));
        let changed = changed.into_object();
        let expiration = TimePointSec::new(1_700_000_000);
        let tx = wallet
            .propose_parameter_change("alice", expiration, &changed, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::ProposalCreate(proposal) => {
                assert_eq!(proposal.expiration_time, expiration);
                assert_eq!(
                    proposal.review_period_seconds,
                    Some(current.committee_proposal_review_period)
                );
                assert_eq!(proposal.fee_paying_account, AccountId::new(17).unwrap());
                assert_eq!(proposal.proposed_ops.len(), 1);
                match &proposal.proposed_ops[0].op {
                    Operation::CommitteeMemberUpdateGlobalParameters(update) => {
                        assert_eq!(update.new_parameters.maximum_transaction_size, 2_097_152);
                        // Untouched parameters keep the chain's values.
                        assert_eq!(
                            update.new_parameters.maximum_block_size,
                            current.maximum_block_size
                        );
                    }
                    other => panic!("unexpected op {other:?}"),
                }
            }
            other => panic!("unexpected op {other:?}"),
        }
        assert_eq!(tx.signatures.len(), 1);
        assert!(wallet.remote.broadcast_transactions().is_empty());
        // JSON: the proposal embeds the update as [tag, {new_parameters: ..}].
        let value = tx.transaction.operations[0].to_variant(MAX_DEPTH).unwrap();
        let array = value.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 22);
        assert_eq!(
            array[1]
                .get_object()
                .unwrap()
                .index("expiration_time")
                .unwrap()
                .as_string()
                .unwrap(),
            "2023-11-14T22:13:20"
        );
        let proposed = array[1]
            .get_object()
            .unwrap()
            .index("proposed_ops")
            .unwrap()
            .get_array()
            .unwrap();
        let inner = proposed[0]
            .get_object()
            .unwrap()
            .index("op")
            .unwrap()
            .get_array()
            .unwrap();
        assert_eq!(inner[0].as_uint64().unwrap(), 31);
        let parameters = inner[1]
            .get_object()
            .unwrap()
            .index("new_parameters")
            .unwrap()
            .get_object()
            .unwrap();
        assert_eq!(
            parameters
                .index("maximum_transaction_size")
                .unwrap()
                .as_uint64()
                .unwrap(),
            2_097_152
        );
    }

    #[test]
    fn parameter_changes_reject_current_fees_and_bad_values() {
        let (node, mut wallet, _) = fixture();
        wallet.remote = with_parameters(node, &ChainParametersObject::default());
        let mut changed = MutableVariantObject::new();
        changed.set("current_fees", Variant::Null);
        assert!(matches!(
            wallet.propose_parameter_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Assert(message)) if message.contains("current_fees")
        ));
        let mut changed = MutableVariantObject::new();
        changed.set("maximum_transaction_size", Variant::string("huge"));
        assert!(matches!(
            wallet.propose_parameter_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Json(_))
        ));
        // The new parameters must themselves be valid.
        let mut changed = MutableVariantObject::new();
        changed.set("maximum_time_until_expiration", Variant::uint64(1));
        assert!(matches!(
            wallet.propose_parameter_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Assert(message)) if message.contains("Maximum transaction expiration")
        ));
        // Unknown names are ignored, as in the C++ reflection visitor.
        let mut changed = MutableVariantObject::new();
        changed.set("no_such_parameter", Variant::uint64(1));
        wallet
            .propose_parameter_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false,
            )
            .unwrap();
    }

    #[test]
    fn proposed_parameter_changes_broadcast_and_report_chain_rejections() {
        let (node, mut wallet, _) = fixture();
        wallet.remote = with_parameters(node, &ChainParametersObject::default());
        wallet.remote.broadcast_error = Some("proposal rejected".to_string());
        let mut changed = MutableVariantObject::new();
        changed.set("maximum_transaction_size", Variant::uint64(2_097_152));
        let changed = changed.into_object();
        assert!(matches!(
            wallet.propose_parameter_change("alice", TimePointSec::new(1), &changed, true),
            Err(WalletError::BroadcastFailed(message)) if message.contains("proposal rejected")
        ));
        wallet.remote.broadcast_error = None;
        wallet
            .propose_parameter_change("alice", TimePointSec::new(1), &changed, true)
            .unwrap();
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
    }

    #[test]
    fn proposing_a_fee_change_round_trips_the_fee_schedule() {
        let (node, mut wallet, _) = fixture();
        let current = ChainParametersObject {
            current_fees: ProtocolFeeSchedule {
                parameters: [
                    FeeParameters::Transfer(TransferFeeParams {
                        fee: 100,
                        price_per_kbyte: 10,
                    }),
                    FeeParameters::AccountUpdate(AccountUpdateFeeParams {
                        fee: 200,
                        price_per_kbyte: 5,
                    }),
                ]
                .into_iter()
                .collect(),
                scale: 100,
            },
            ..ChainParametersObject::default()
        };
        wallet.remote = with_parameters(node, &current);
        // The inner and outer fees come from the wallet's fee schedule.
        wallet.remote.fees = wallet
            .remote
            .fees
            .clone()
            .with_fee(31, Asset::new(321, AssetId::default()))
            .with_fee(22, Asset::new(654, AssetId::default()));
        let mut changed = MutableVariantObject::new();
        let mut transfer = MutableVariantObject::new();
        transfer.set("fee", Variant::uint64(500));
        transfer.set("price_per_kbyte", Variant::uint64(20));
        changed.set("transfer", transfer.as_variant());
        changed.set("scale", Variant::Int64(50));
        let tx = wallet
            .propose_fee_change(
                "alice",
                TimePointSec::new(1_700_000_000),
                &changed.into_object(),
                false,
            )
            .unwrap();
        let proposal = match &tx.transaction.operations[0] {
            Operation::ProposalCreate(proposal) => proposal.clone(),
            other => panic!("unexpected op {other:?}"),
        };
        assert_eq!(proposal.fee, Asset::new(654, AssetId::default()));
        let update = match &proposal.proposed_ops[0].op {
            Operation::CommitteeMemberUpdateGlobalParameters(update) => update.clone(),
            other => panic!("unexpected op {other:?}"),
        };
        assert_eq!(update.fee, Asset::new(321, AssetId::default()));
        let fees = update.new_parameters.current_fees.as_ref().unwrap();
        assert_eq!(fees.scale, 50);
        assert_eq!(
            fees.get::<TransferFeeParams>(),
            Some(&TransferFeeParams {
                fee: 500,
                price_per_kbyte: 20,
            })
        );
        // The unnamed operation keeps its current parameters.
        assert_eq!(
            fees.get::<AccountUpdateFeeParams>(),
            Some(&AccountUpdateFeeParams {
                fee: 200,
                price_per_kbyte: 5,
            })
        );
    }

    #[test]
    fn fee_changes_accept_numeric_keys() {
        let (node, mut wallet, _) = fixture();
        wallet.remote = with_parameters(node, &ChainParametersObject::default());
        let mut changed = MutableVariantObject::new();
        let mut transfer = MutableVariantObject::new();
        transfer.set("fee", Variant::uint64(7));
        transfer.set("price_per_kbyte", Variant::uint64(8));
        changed.set("0", transfer.as_variant());
        let changed = changed.into_object();
        let tx = wallet
            .propose_fee_change("alice", TimePointSec::new(1), &changed, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::ProposalCreate(proposal) => match &proposal.proposed_ops[0].op {
                Operation::CommitteeMemberUpdateGlobalParameters(update) => {
                    let fees = update.new_parameters.current_fees.as_ref().unwrap();
                    assert_eq!(
                        fees.get::<TransferFeeParams>(),
                        Some(&TransferFeeParams {
                            fee: 7,
                            price_per_kbyte: 8,
                        })
                    );
                }
                other => panic!("unexpected op {other:?}"),
            },
            other => panic!("unexpected op {other:?}"),
        }
        assert!(wallet.remote.broadcast_transactions().is_empty());
        wallet
            .propose_fee_change("alice", TimePointSec::new(1), &changed, true)
            .unwrap();
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
    }

    #[test]
    fn fee_changes_reject_unknown_operations_and_bad_scales() {
        let (node, mut wallet, _) = fixture();
        wallet.remote = with_parameters(node, &ChainParametersObject::default());
        let mut changed = MutableVariantObject::new();
        changed.set("no_such_op", Variant::Null);
        assert!(matches!(
            wallet.propose_fee_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Assert(message)) if message.contains("unknown operation")
        ));
        let mut changed = MutableVariantObject::new();
        changed.set("scale", Variant::Int64(-1));
        assert!(matches!(
            wallet.propose_fee_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Assert(message)) if message.contains("must not be negative")
        ));
        let mut changed = MutableVariantObject::new();
        changed.set("scale", Variant::Uint64(u64::from(u32::MAX) + 1));
        assert!(matches!(
            wallet.propose_fee_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Assert(message)) if message.contains("too large")
        ));
        // A fee body that does not parse is a JSON error.
        let mut changed = MutableVariantObject::new();
        let mut transfer = MutableVariantObject::new();
        transfer.set("fee", Variant::string("not a number"));
        changed.set("transfer", transfer.as_variant());
        assert!(matches!(
            wallet.propose_fee_change(
                "alice",
                TimePointSec::new(1),
                &changed.into_object(),
                false
            ),
            Err(WalletError::Json(_))
        ));
    }

    #[test]
    fn account_store_map_packs_the_custom_operation() {
        let (node, mut wallet, _) = fixture();
        let mut node = node;
        node.fees = node
            .fees
            .clone()
            .with_fee(35, Asset::new(100, AssetId::default()));
        wallet.remote = node;
        let key_values = BTreeMap::from([
            ("a".to_string(), Some("b".to_string())),
            ("c".to_string(), None),
        ]);
        let tx = wallet
            .account_store_map("alice", "cat", true, &key_values, false)
            .unwrap();
        match &tx.transaction.operations[0] {
            Operation::Custom(custom) => {
                assert_eq!(custom.payer, AccountId::new(17).unwrap());
                assert_eq!(custom.id, 0);
                assert!(custom.required_auths.is_empty());
                // static variant tag 0, remove, catalog, then the map.
                assert_eq!(
                    custom.data.as_slice(),
                    &[0, 1, 3, b'c', b'a', b't', 2, 1, b'a', 1, 1, b'b', 1, b'c', 0]
                );
            }
            other => panic!("unexpected op {other:?}"),
        }
        // The JSON data field is the hex of the packed payload.
        let value = tx.transaction.operations[0].to_variant(MAX_DEPTH).unwrap();
        let array = value.get_array().unwrap();
        assert_eq!(array[0].as_uint64().unwrap(), 35);
        assert_eq!(
            array[1]
                .get_object()
                .unwrap()
                .index("data")
                .unwrap()
                .as_string()
                .unwrap(),
            "000103636174020161010162016300"
        );
    }

    #[test]
    fn account_store_map_needs_an_unlocked_wallet_and_reports_rejections() {
        let (node, mut wallet, _) = fixture();
        let mut node = node;
        node.fees = node
            .fees
            .clone()
            .with_fee(35, Asset::new(100, AssetId::default()));
        wallet.remote = node;
        wallet.lock().unwrap();
        assert!(matches!(
            wallet.account_store_map("alice", "cat", false, &BTreeMap::new(), false),
            Err(WalletError::WalletLocked)
        ));
        wallet.unlock("password").unwrap();
        wallet.remote.broadcast_error = Some("catalog too long".to_string());
        assert!(matches!(
            wallet.account_store_map("alice", "cat", false, &BTreeMap::new(), true),
            Err(WalletError::BroadcastFailed(message)) if message.contains("catalog too long")
        ));
        wallet.remote.broadcast_error = None;
        wallet
            .account_store_map("alice", "cat", false, &BTreeMap::new(), true)
            .unwrap();
        assert_eq!(wallet.remote.broadcast_transactions().len(), 1);
        // The custom operation has to pay a positive fee.
        let (_, mut wallet, _) = fixture();
        assert!(matches!(
            wallet.account_store_map("alice", "cat", false, &BTreeMap::new(), false),
            Err(WalletError::Assert(message)) if message.contains("fee must be positive")
        ));
    }
}
