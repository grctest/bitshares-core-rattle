//! The chain interface the wallet talks to.
//!
//! The C++ wallet holds `fc::api<login_api>` and reaches `database_api`,
//! `network_broadcast_api`, `history_api`, `network_node_api` and `debug_api`
//! through it. Rattle has no reflection-based RPC, so the same surface is a
//! trait: [`RemoteNode`]. A real client implements it over the node's
//! websocket API and [`crate::fixture::FixtureNode`] implements it over an
//! in-memory chain for tests.

use std::collections::BTreeMap;
use std::rc::Rc;

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_base::variant_object::MutableVariantObject;
use protocol::asset::asset::Asset;
use protocol::asset::fee_schedule::FeeSchedule as ProtocolFeeSchedule;
use protocol::core::operations::Operation;
use protocol::types::address::Address;
use protocol::types::public_key::PublicKeyType;

use protocol::core::transaction::SignedTransaction;

use crate::error::{WalletError, WalletResult};
use crate::objects::{AccountObject, AssetObject, JsonObject, MAX_DEPTH};

/// The fees the chain charges, `graphene::protocol::fee_schedule`.
///
/// The C++ keeps one `fee_parameters` per operation alternative. Here each
/// alternative's fee is an [`Asset`], keyed by `operation::which()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeSchedule {
    /// The fee of each operation, by alternative index.
    pub parameters: BTreeMap<u64, Asset>,
    /// The fee scale, in hundredths of a percent.
    pub scale: u32,
    /// The complete protocol fee schedule, when the data came from a node.
    /// It lets `fee(op)` compute fees that depend on the operation's fields.
    pub schedule: Option<ProtocolFeeSchedule>,
}

impl Default for FeeSchedule {
    fn default() -> Self {
        FeeSchedule {
            parameters: BTreeMap::new(),
            scale: 10000,
            schedule: None,
        }
    }
}

impl FeeSchedule {
    /// A fee schedule with no fees.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from the node's protocol fee schedule.
    pub fn from_protocol(schedule: ProtocolFeeSchedule) -> Self {
        FeeSchedule {
            scale: schedule.scale,
            schedule: Some(schedule),
            parameters: BTreeMap::new(),
        }
    }

    /// Add one operation's fee.
    pub fn with_fee(mut self, which: u64, fee: Asset) -> Self {
        self.parameters.insert(which, fee);
        self.schedule = None;
        self
    }

    /// The fee for an operation.
    pub fn fee(&self, op: &Operation) -> Asset {
        if let Some(schedule) = &self.schedule {
            if let Ok(fee) = schedule.calculate_fee(op) {
                return fee;
            }
        }
        self.parameters
            .get(&op.which())
            .copied()
            .unwrap_or_default()
    }

    /// `fee_schedule::set_fee(op)`: write the operation's fee field.
    ///
    /// The operation is round-tripped through its JSON form, which is the
    /// same field set that `FC_REFLECT` exposes in the C++.
    pub fn set_fee(&self, op: &mut Operation) -> WalletResult<Asset> {
        let fee = self.fee(op);
        set_operation_fee(op, fee)?;
        Ok(fee)
    }

    /// `fee_schedule::set_fee(op, core_exchange_rate)`: pay in another asset,
    /// converting through a market price.
    pub fn set_fee_with_price(
        &self,
        op: &mut Operation,
        core_exchange_rate: &Variant,
    ) -> WalletResult<Asset> {
        let fee = self.fee(op);
        let price = Price::from_variant(core_exchange_rate)?;
        let converted = price.convert(fee)?;
        set_operation_fee(op, converted)?;
        Ok(converted)
    }
}

/// Write `fee` into an operation's `fee` field through its JSON form.
pub fn set_operation_fee(op: &mut Operation, fee: Asset) -> WalletResult<()> {
    let value = op.to_variant(MAX_DEPTH)?;
    // `static_variant` JSON is `[which, body]`.
    let array = value
        .get_array()
        .map_err(|_| WalletError::Parse("operation is not a static variant".to_string()))?;
    if array.len() != 2 {
        return Err(WalletError::Parse(
            "operation is not a static variant".to_string(),
        ));
    }
    let object = array[1].get_object()?;
    let mut mutable = MutableVariantObject::new();
    mutable.extend_from_object(object);
    mutable.set("fee", fee.to_variant(MAX_DEPTH)?);
    let updated = Variant::Array(vec![array[0].clone(), mutable.as_variant()]);
    *op = Operation::from_variant(&updated, MAX_DEPTH)
        .map_err(|error| WalletError::Parse(error.message()))?;
    Ok(())
}

/// `graphene::protocol::price`: base per quote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Price {
    /// The base amount.
    pub base: Asset,
    /// The quote amount.
    pub quote: Asset,
}

impl Price {
    /// A price.
    pub fn new(base: Asset, quote: Asset) -> Self {
        Price { base, quote }
    }

    /// Read the `{"base": asset, "quote": asset}` JSON form.
    pub fn from_variant(value: &Variant) -> WalletResult<Self> {
        let object = value.get_object()?;
        let base = Asset::from_variant(object.index("base")?, MAX_DEPTH)?;
        let quote = Asset::from_variant(object.index("quote")?, MAX_DEPTH)?;
        Ok(Price { base, quote })
    }

    /// The JSON form.
    pub fn to_variant_value(&self) -> WalletResult<Variant> {
        let mut object = MutableVariantObject::new();
        object.set("base", self.base.to_variant(MAX_DEPTH)?);
        object.set("quote", self.quote.to_variant(MAX_DEPTH)?);
        Ok(object.as_variant())
    }

    /// `price::convert(asset)`.
    pub fn convert(&self, amount: Asset) -> WalletResult<Asset> {
        if self.base.asset_id != amount.asset_id || self.quote.amount.value() <= 0 {
            return Err(WalletError::Assert(format!(
                "cannot convert {} through this price",
                amount
            )));
        }
        let scaled = i128::from(amount.amount.value())
            .checked_mul(i128::from(self.quote.amount.value()))
            .ok_or_else(|| WalletError::Assert("price conversion overflows".into()))?
            / i128::from(self.base.amount.value());
        let value = i64::try_from(scaled)
            .map_err(|_| WalletError::Assert("price conversion overflows".into()))?;
        Ok(Asset::new(value, self.quote.asset_id))
    }
}

/// The chain services the wallet needs.
pub trait RemoteNode {
    /// Whether the connection to the node is still usable. Offline fixtures
    /// are always connected; a live websocket reports a closed transport.
    fn is_connected(&self) -> bool {
        true
    }

    /// `database_api::get_chain_id`.
    fn get_chain_id(&self) -> WalletResult<String>;

    /// `database_api::get_chain_properties`.
    fn get_chain_properties(&self) -> WalletResult<Variant>;

    /// `database_api::get_global_properties`.
    fn get_global_properties(&self) -> WalletResult<Variant>;

    /// `database_api::get_dynamic_global_properties`.
    fn get_dynamic_global_properties(&self) -> WalletResult<Variant>;

    /// `database_api::get_objects`.
    fn get_objects(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>>;

    /// `database_api::lookup_account_names`.
    fn lookup_account_names(&self, names: &[String]) -> WalletResult<Vec<Option<Variant>>>;

    /// `database_api::lookup_accounts`, as (name, id) pairs.
    fn lookup_accounts(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<(String, String)>>;

    /// `database_api::get_account_balances`.
    fn get_account_balances(&self, account: &str, assets: &[String]) -> WalletResult<Vec<Asset>>;

    /// `database_api::list_assets`.
    fn list_assets(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_account_count`.
    fn get_account_count(&self) -> WalletResult<u64>;

    /// `database_api::get_asset_count`.
    fn get_asset_count(&self) -> WalletResult<u64>;

    /// `database_api::get_limit_orders`.
    fn get_limit_orders(&self, a: &str, b: &str, limit: u32) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_call_orders`.
    fn get_call_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_settle_orders`.
    fn get_settle_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_collateral_bids`.
    fn get_collateral_bids(&self, a: &str, limit: u32, start: u32) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_account_limit_orders`.
    fn get_account_limit_orders(
        &self,
        name_or_id: &str,
        base: &str,
        quote: &str,
        limit: u32,
        ostart_id: Option<String>,
        ostart_price: Option<Variant>,
    ) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_full_accounts`, as (name, full account) pairs.
    fn get_full_accounts(&self, names: &[String], subscribe: bool) -> WalletResult<Vec<(String, Variant)>>;

    /// `database_api::get_balance_objects`: the genesis balances whose owner
    /// is one of the addresses.
    fn get_balance_objects(&self, addrs: &[Address]) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_witnesses`.
    fn get_witnesses(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>>;

    /// `database_api::get_committee_members`.
    fn get_committee_members(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>>;

    /// `database_api::lookup_witness_accounts`, as (account name, witness id) pairs.
    fn lookup_witness_accounts(&self, _lowerbound: &str, _limit: u32) -> WalletResult<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    /// `database_api::lookup_committee_member_accounts`, as
    /// (account name, committee member id) pairs.
    fn lookup_committee_member_accounts(
        &self,
        _lowerbound: &str,
        _limit: u32,
    ) -> WalletResult<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    /// `database_api::get_witness_by_account`.
    fn get_witness_by_account(&self, account_name_or_id: &str) -> WalletResult<Option<Variant>>;

    /// `database_api::get_committee_member_by_account`.
    fn get_committee_member_by_account(
        &self,
        account_name_or_id: &str,
    ) -> WalletResult<Option<Variant>>;

    /// `database_api::get_key_references`.
    fn get_key_references(&self, keys: &[PublicKeyType]) -> WalletResult<Vec<Vec<String>>>;

    /// `database_api::is_public_key_registered`.
    fn is_public_key_registered(&self, public_key: &str) -> WalletResult<bool>;

    /// `database_api::get_potential_signatures`.
    fn get_potential_signatures(&self, tx: &protocol::core::transaction::SignedTransaction) -> WalletResult<Vec<PublicKeyType>>;

    /// `database_api::get_required_signatures`.
    fn get_required_signatures(
        &self,
        tx: &protocol::core::transaction::SignedTransaction,
        available_keys: &[PublicKeyType],
    ) -> WalletResult<Vec<PublicKeyType>>;

    /// `history_api::get_account_history_by_operations`.
    fn get_account_history_by_operations(
        &self,
        _account: &str,
        _operation_types: &[u16],
        _start: u32,
        _limit: u32,
    ) -> WalletResult<crate::results::AccountHistoryOperationDetail> {
        Ok(crate::results::AccountHistoryOperationDetail::default())
    }

    /// `network_broadcast_api::broadcast_transaction_synchronous`.
    fn broadcast_transaction_synchronous(&self, _tx: &SignedTransaction) -> WalletResult<Variant> {
        Err(WalletError::BroadcastFailed(
            "synchronous broadcast is not supported by this node".to_string(),
        ))
    }

    /// `database_api::get_blinded_balances`: commitments that still hold funds.
    fn get_blinded_balances(&self, _commitments: &[String]) -> WalletResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// Chain-level authority verification of a signed transaction.
    fn verify_authority(&self, _tx: &SignedTransaction) -> WalletResult<()> {
        Ok(())
    }

    /// `wallet_api::get_htlc`: an HTLC object in its formatted JSON shape.
    fn get_htlc(&self, _id: &str) -> WalletResult<Option<Variant>> {
        Ok(None)
    }

    /// Custom-operations plugin account storage rows.
    fn get_account_storage(&self, _account: &str, _catalog: &str) -> WalletResult<Vec<Variant>> {
        Ok(Vec::new())
    }

    /// `history_api::get_account_history`.
    fn get_account_history(
        &self,
        name: &str,
        stop: &str,
        limit: u32,
        start: &str,
    ) -> WalletResult<Vec<Variant>>;

    /// `history_api::get_relative_account_history`.
    fn get_relative_account_history(
        &self,
        name: &str,
        stop: u32,
        limit: u32,
        start: u32,
    ) -> WalletResult<Vec<Variant>>;

    /// `history_api::get_market_history`.
    fn get_market_history(
        &self,
        a: &str,
        b: &str,
        bucket: u32,
        start: u32,
        end: u32,
    ) -> WalletResult<Vec<Variant>>;

    /// `database_api::get_block`.
    fn get_block(&self, num: u32) -> WalletResult<Option<Variant>>;

    /// `database_api::get_order_book`.
    fn get_order_book(&self, base: &str, quote: &str, limit: u32) -> WalletResult<Variant>;

    /// `network_broadcast_api::broadcast_transaction`.
    fn broadcast_transaction(
        &self,
        tx: &protocol::core::transaction::SignedTransaction,
    ) -> WalletResult<()>;

    /// `database_api::set_block_applied_callback`.
    ///
    /// The C++ wallet registers a callback that calls `resync()` after every
    /// block. A transport that supports server callbacks stores `callback`
    /// and invokes it when the node reports a new block.
    fn set_block_applied_callback(&self, _callback: Rc<dyn Fn(&Variant)>) -> WalletResult<()> {
        Ok(())
    }

    /// `database_api::get_vesting_balances`.
    fn get_vesting_balances(&self, _account: &str) -> WalletResult<Vec<Variant>> {
        Ok(Vec::new())
    }

    /// The fees the chain charges now.
    fn get_current_fees(&self) -> WalletResult<FeeSchedule>;

    /// `chain_parameters::maximum_time_until_expiration`.
    fn get_maximum_time_until_expiration(&self) -> WalletResult<u32>;

    /// `network_node_api::add_node`.
    fn network_add_nodes(&self, _nodes: &[String]) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "network node API is not available".to_string(),
        ))
    }

    /// `network_node_api::get_connected_peers`.
    fn network_get_connected_peers(&self) -> WalletResult<Vec<Variant>> {
        Err(WalletError::Unsupported(
            "network node API is not available".to_string(),
        ))
    }

    /// `debug_api::debug_make_uia`.
    fn dbg_make_uia(&self, _creator: &str, _symbol: &str) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "debug API is not available".to_string(),
        ))
    }

    /// `debug_api::debug_make_mia`.
    fn dbg_make_mia(&self, _creator: &str, _symbol: &str) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "debug API is not available".to_string(),
        ))
    }

    /// `debug_api::debug_push_blocks`.
    fn dbg_push_blocks(&self, _src_filename: &str, _count: u32) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "debug API is not available".to_string(),
        ))
    }

    /// `debug_api::debug_generate_blocks`.
    fn dbg_generate_blocks(&self, _debug_wif_key: &str, _count: u32) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "debug API is not available".to_string(),
        ))
    }

    /// `debug_api::debug_stream_json_objects`.
    fn dbg_stream_json_objects(&self, _filename: &str) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "debug API is not available".to_string(),
        ))
    }

    /// `debug_api::debug_update_object`.
    fn dbg_update_object(&self, _update: &Variant) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "debug API is not available".to_string(),
        ))
    }

    /// Resolve an account by name or `1.2.x` id.
    fn get_account_object(&self, name_or_id: &str) -> WalletResult<AccountObject> {
        if maybe_id(name_or_id) {
            if let Some(Some(object)) = self.get_objects(&[name_or_id.to_string()])?.into_iter().next() {
                if !object.is_null() {
                    return AccountObject::from_variant(&object);
                }
            }
        }
        let objects = self.lookup_account_names(&[name_or_id.to_string()])?;
        if let Some(Some(object)) = objects.into_iter().next() {
            if !object.is_null() {
                return AccountObject::from_variant(&object);
            }
        }
        Err(WalletError::AccountNotFound(name_or_id.to_string()))
    }

    /// Resolve an asset by symbol or `1.3.x` id.
    fn get_asset_object(&self, symbol_or_id: &str) -> WalletResult<AssetObject> {
        if maybe_id(symbol_or_id) {
            if let Some(Some(object)) = self.get_objects(&[symbol_or_id.to_string()])?.into_iter().next() {
                if !object.is_null() {
                    return AssetObject::from_variant(&object);
                }
            }
        }
        let assets = self.list_assets(symbol_or_id, 100)?;
        for entry in assets {
            let asset = AssetObject::from_variant(&entry)?;
            let symbol = asset.symbol()?;
            if symbol.eq_ignore_ascii_case(symbol_or_id) {
                return Ok(asset);
            }
        }
        Err(WalletError::AssetNotFound(symbol_or_id.to_string()))
    }

    /// The account's id, as `1.2.x`.
    fn get_account_id(&self, name_or_id: &str) -> WalletResult<String> {
        self.get_account_object(name_or_id)?.id()
    }

    /// The asset's id, as `1.3.x`.
    fn get_asset_id(&self, symbol_or_id: &str) -> WalletResult<String> {
        self.get_asset_object(symbol_or_id)?.id()
    }
}

/// `maybe_id`: a name that starts with a digit is tried as an object id.
pub fn maybe_id(name_or_id: &str) -> bool {
    name_or_id
        .chars()
        .next()
        .map(|character| character.is_ascii_digit())
        .unwrap_or(false)
}

/// A chain id from its hex string.
pub fn chain_id_from_string(text: &str) -> WalletResult<protocol::types::hash_types::ChainIdType> {
    protocol::types::hash_types::ChainIdType::from_hex(text)
        .map_err(|_| WalletError::InvalidChainId(text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::types::ids::AssetId;

    #[test]
    fn maybe_id_only_accepts_leading_digits() {
        assert!(maybe_id("1.2.17"));
        assert!(!maybe_id("alice"));
        assert!(!maybe_id(""));
    }

    #[test]
    fn fee_schedule_sets_the_operation_fee() {
        let mut op = Operation::default();
        let fee = Asset::new(1234, AssetId::default());
        let schedule = FeeSchedule::new().with_fee(0, fee);
        assert_eq!(schedule.fee(&op), fee);
        assert_eq!(schedule.set_fee(&mut op).unwrap(), fee);
        let variant = op.to_variant(MAX_DEPTH).unwrap();
        let array = variant.get_array().unwrap();
        let printed =
            Asset::from_variant(array[1].get_object().unwrap().index("fee").unwrap(), MAX_DEPTH)
                .unwrap();
        assert_eq!(printed, fee);
    }

    #[test]
    fn price_converts_between_assets() {
        let core = Asset::new(100, AssetId::default());
        let other = Asset::new(250, AssetId::new(3).unwrap());
        let price = Price::new(core, other);
        let converted = price.convert(Asset::new(10, AssetId::default())).unwrap();
        assert_eq!(converted, Asset::new(25, AssetId::new(3).unwrap()));
        assert!(price.convert(Asset::new(1, AssetId::new(9).unwrap())).is_err());
    }
}
