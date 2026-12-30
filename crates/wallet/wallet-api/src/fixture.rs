//! An in-memory chain for wallet tests.
//!
//! [`FixtureNode`] implements [`RemoteNode`] over plain maps: accounts,
//! assets, balances, orders, blocks and a recorded broadcast log. It is the
//! fixture database of the wallet tests, and wallet-cli uses it too.

use std::cell::RefCell;
use std::rc::Rc;
use std::collections::BTreeMap;

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use protocol::asset::asset::Asset;
use protocol::auth::authority::Authority;
use protocol::auth::compat::{FlatSet, PublicKey, WeightType};
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;
use protocol::types::address::Address;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::public_key::PublicKeyType;

use crate::error::{WalletError, WalletResult};
use crate::objects::{AccountObject, AssetObject, JsonObject, MAX_DEPTH};
use crate::remote::{FeeSchedule, RemoteNode};

/// The chain id the fixture reports by default.
pub const FIXTURE_CHAIN_ID: &str =
    "4018d7844c78f6a6c41c6a552b898022310fc5dec06da467ee7905a8dad512c8";

/// State produced by applying broadcast transactions to the fixture chain.
///
/// `RemoteNode` takes `&self`, so the applied overlays live behind a `RefCell`
/// alongside the recorded broadcasts.
#[derive(Clone, Debug, Default)]
pub struct AppliedState {
    /// Account objects by id, overriding the initial set.
    pub accounts: BTreeMap<String, AccountObject>,
    /// Name to id map for accounts created by broadcast transactions.
    pub name_to_id: BTreeMap<String, String>,
    /// Balance overrides by (account id, asset id).
    pub balances: BTreeMap<(String, String), i64>,
    /// Applied operation history entries.
    pub history: Vec<Variant>,
    /// Next account number for created accounts.
    pub next_account_number: u32,
    /// Assets created by broadcast transactions, keyed by id and symbol.
    pub assets: BTreeMap<String, AssetObject>,
    /// Next asset number for created assets.
    pub next_asset_number: u32,
    /// Account storage rows written by custom operations (`1.12.n`).
    pub storage: Vec<Variant>,
    /// Next account storage object number.
    pub next_storage_number: u32,
    /// Vote weights by `vote_id` string (`"type:instance"`).
    pub witness_votes: BTreeMap<String, i64>,
    /// ISO timestamp of the last applied block.
    pub last_block_time: String,
    /// HTLC objects, in the `wallet_api::get_htlc` JSON shape (`1.16.n`).
    pub htlcs: Vec<Variant>,
    /// Next HTLC object number.
    pub next_htlc_number: u32,
    /// Custom authorities created by broadcast transactions.
    pub custom_authorities: Vec<protocol::auth::custom_authority::CustomAuthorityCreateOperation>,
    /// Head block number advanced by synchronous broadcasts.
    pub head_block_number: u32,
    /// Bitasset data objects (`2.4.n`), keyed by object id and symbol.
    pub bitassets: BTreeMap<String, Variant>,
    /// Dynamic asset data objects (`2.3.n`), keyed by object id.
    pub dynamic_data: BTreeMap<String, Variant>,
    /// Fee pools by asset id, in core units.
    pub fee_pools: BTreeMap<String, i64>,
    /// Next bitasset data object number.
    pub next_bitasset_number: u32,
    /// Call orders created by `CallOrderUpdate`, in `CallOrderObject` shape.
    pub call_orders: Vec<Variant>,
    /// Next call order object number.
    pub next_call_order_number: u32,
    /// Force settlement orders (`2.5.n`).
    pub settle_orders: Vec<Variant>,
    /// Limit orders (`1.7.n`), in order of creation.
    pub limit_orders: Vec<Variant>,
    /// Next limit order object number.
    pub next_limit_order_number: u32,
    /// Next force settlement object number.
    pub next_settle_number: u32,
    /// Unspent blind commitments, stored as their hex digest.
    pub blind_balances: Vec<String>,
}

/// An in-memory node.
#[derive(Clone)]
pub struct FixtureNode {
    /// The chain id.
    pub chain_id: String,
    /// Account objects by id.
    pub accounts: BTreeMap<String, AccountObject>,
    /// Asset objects by id.
    pub assets: BTreeMap<String, AssetObject>,
    /// Balances: (account id, asset id) to amount.
    pub balances: BTreeMap<(String, String), i64>,
    /// Objects by id, for `get_objects`.
    pub objects: BTreeMap<String, Variant>,
    /// Limit orders.
    pub limit_orders: Vec<Variant>,
    /// Call orders.
    pub call_orders: Vec<Variant>,
    /// Force settlement orders.
    pub settle_orders: Vec<Variant>,
    /// Collateral bids.
    pub collateral_bids: Vec<Variant>,
    /// Blocks by height.
    pub blocks: BTreeMap<u32, Variant>,
    /// Operation history entries.
    pub history: Vec<Variant>,
    /// Genesis balance objects, for `get_balance_objects`.
    pub balance_objects: Vec<Variant>,
    /// Witness objects by id.
    pub witnesses: BTreeMap<String, Variant>,
    /// Committee member objects by id.
    pub committee_members: BTreeMap<String, Variant>,
    /// The chain's fees.
    pub fees: FeeSchedule,
    /// `maximum_time_until_expiration`.
    pub max_expiration: u32,
    /// The global properties JSON.
    pub global_properties: Variant,
    /// The dynamic global properties JSON.
    pub dynamic_global_properties: Variant,
    /// The chain properties JSON.
    pub chain_properties: Variant,
    /// Transactions received by `broadcast_transaction`.
    pub broadcasts: Rc<RefCell<Vec<SignedTransaction>>>,
    /// State applied from those transactions.
    pub applied: Rc<RefCell<AppliedState>>,
    /// When set, broadcasting fails with this message.
    pub broadcast_error: Option<String>,
    /// Accounts with the network node API enabled.
    pub network_enabled: bool,
    /// Callbacks registered with `set_block_applied_callback`.
    pub block_applied_callbacks: Rc<RefCell<Vec<Rc<dyn Fn(&Variant)>>>>,
}

impl std::fmt::Debug for FixtureNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixtureNode")
            .field("chain_id", &self.chain_id)
            .field("accounts", &self.accounts.len())
            .field("assets", &self.assets.len())
            .finish_non_exhaustive()
    }
}

fn zero_object() -> Variant {
    Variant::Object(fc_base::variant_object::VariantObject::new())
}

fn properties(time: u32, head_block_number: u32, maximum_time_until_expiration: u32) -> (Variant, Variant, Variant) {
    let mut dynamic = MutableVariantObject::new();
    dynamic.set("head_block_number", Variant::uint64(head_block_number as u64));
    dynamic.set(
        "head_block_id",
        Variant::string(
            "0000000000000000000000000000000000000000",
        ),
    );
    dynamic.set("time", Variant::string(iso_time(time)));
    dynamic.set(
        "next_maintenance_time",
        Variant::string(iso_time(time.saturating_add(3600))),
    );
    dynamic.set("last_irreversible_block_num", Variant::uint64(head_block_number.saturating_sub(10) as u64));
    dynamic.set("recent_slots_filled", Variant::string("0"));
    let mut parameters = MutableVariantObject::new();
    parameters.set(
        "maximum_time_until_expiration",
        Variant::uint64(maximum_time_until_expiration as u64),
    );
    let mut global = MutableVariantObject::new();
    global.set("parameters", parameters.as_variant());
    global.set("active_witnesses", Variant::array(Vec::new()));
    global.set("active_committee_members", Variant::array(Vec::new()));
    let mut chain = MutableVariantObject::new();
    chain.set("chain_id", Variant::string(FIXTURE_CHAIN_ID));
    chain.set("immutable_parameters", MutableVariantObject::new().as_variant());
    (dynamic.as_variant(), global.as_variant(), chain.as_variant())
}

/// A UTC timestamp in ISO form, without timezone.
pub fn iso_time(seconds: u32) -> String {
    fc_base::time::TimePointSec::new(seconds).to_iso_string()
}

impl Default for FixtureNode {
    fn default() -> Self {
        Self::new()
    }
}

impl FixtureNode {
    /// An empty chain.
    pub fn new() -> Self {
        let mut fees = FeeSchedule::new();
        // One fee for every operation alternative, so any operation can be
        // built. 20 BTS, like the default transfer fee parameters.
        let mut which = 0;
        while which < 78 {
            fees.parameters.insert(which, Asset::default());
            which += 1;
        }
        let (dynamic, global, chain) = properties(1_600_000_000, 100, 86_400);
        FixtureNode {
            chain_id: FIXTURE_CHAIN_ID.to_string(),
            accounts: BTreeMap::new(),
            assets: BTreeMap::new(),
            balances: BTreeMap::new(),
            objects: BTreeMap::new(),
            limit_orders: Vec::new(),
            call_orders: Vec::new(),
            settle_orders: Vec::new(),
            collateral_bids: Vec::new(),
            blocks: BTreeMap::new(),
            history: Vec::new(),
            balance_objects: Vec::new(),
            witnesses: BTreeMap::new(),
            committee_members: BTreeMap::new(),
            fees,
            max_expiration: 86_400,
            global_properties: global,
            dynamic_global_properties: dynamic,
            chain_properties: chain,
            broadcasts: Rc::new(RefCell::new(Vec::new())),
            applied: Rc::new(RefCell::new(AppliedState {
                next_account_number: 20,
                next_asset_number: 1,
                next_storage_number: 0,
                ..AppliedState::default()
            })),
            broadcast_error: None,
            network_enabled: false,
            block_applied_callbacks: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Set the chain id.
    pub fn with_chain_id(mut self, chain_id: &str) -> Self {
        self.chain_id = chain_id.to_string();
        self
    }

    /// Set one operation's fee.
    pub fn with_fee(mut self, which: u64, fee: Asset) -> Self {
        self.fees.parameters.insert(which, fee);
        self
    }

    /// Add an account. `keys` become its active and owner authorities; the
    /// first is its memo key.
    pub fn with_account(mut self, id: &str, name: &str, keys: &[PublicKeyType]) -> Self {
        let account = make_account(id, name, keys);
        self.objects.insert(id.to_string(), account.to_variant(MAX_DEPTH).unwrap());
        self.accounts.insert(id.to_string(), account);
        self
    }

    /// Add an asset.
    pub fn with_asset(
        mut self,
        id: &str,
        symbol: &str,
        precision: u8,
        issuer: &str,
    ) -> Self {
        let asset = make_asset(id, symbol, precision, issuer);
        self.objects.insert(id.to_string(), asset.to_variant(MAX_DEPTH).unwrap());
        self.assets.insert(id.to_string(), asset);
        self
    }

    /// Give an asset a BitAsset data object (`1.4.x`) whose options name
    /// `short_backing_asset`.
    pub fn with_bitasset_data(
        mut self,
        asset_id: &str,
        bitasset_data_id: &str,
        short_backing_asset: &str,
    ) -> Self {
        if let Some(asset) = self.assets.get(asset_id).cloned() {
            let mut top = MutableVariantObject::new();
            top.extend_from_object(&asset.0);
            top.set("bitasset_data_id", Variant::string(bitasset_data_id));
            let asset = AssetObject::new(top.into());
            self.objects
                .insert(asset_id.to_string(), asset.to_variant(MAX_DEPTH).unwrap());
            self.assets.insert(asset_id.to_string(), asset);
        }
        let mut data = MutableVariantObject::new();
        data.set("id", Variant::string(bitasset_data_id));
        let mut options = MutableVariantObject::new();
        options.set("short_backing_asset", Variant::string(short_backing_asset));
        data.set("options", options.as_variant());
        self.objects
            .insert(bitasset_data_id.to_string(), data.as_variant());
        if let Some(asset) = self.applied.borrow_mut().assets.get_mut(asset_id) {
            let mut top = MutableVariantObject::new();
            top.extend_from_object(&asset.0);
            top.set("bitasset_data_id", Variant::string(bitasset_data_id));
            *asset = AssetObject::new(top.into());
        }
        self
    }

    /// Set a balance.
    pub fn with_balance(mut self, account: &str, asset: &str, amount: i64) -> Self {
        self.balances
            .insert((account.to_string(), asset.to_string()), amount);
        self
    }

    /// Add a limit order.
    pub fn with_limit_order(mut self, order: Variant) -> Self {
        self.limit_orders.push(order);
        self
    }

    /// Add a call order.
    pub fn with_call_order(mut self, order: Variant) -> Self {
        self.call_orders.push(order);
        self
    }

    /// Add history.
    pub fn with_history(mut self, entry: Variant) -> Self {
        self.history.push(entry);
        self
    }

    /// Add a block.
    pub fn with_block(mut self, height: u32, block: Variant) -> Self {
        self.blocks.insert(height, block);
        self
    }

    /// Add any object by id, for `get_objects`.
    pub fn with_object(mut self, id: &str, object: Variant) -> Self {
        self.objects.insert(id.to_string(), object);
        self
    }

    /// Add a genesis balance object owned by `owner`.
    pub fn with_balance_object(mut self, id: &str, owner: &Address, balance: Asset) -> Self {
        let object = make_balance_object(id, owner, balance, None);
        self.balance_objects.push(object);
        self
    }

    /// Add a genesis balance object with a linear vesting policy.
    pub fn with_vesting_balance_object(
        mut self,
        id: &str,
        owner: &Address,
        balance: Asset,
        begin: u32,
        cliff: u32,
        duration: u32,
        begin_balance: i64,
    ) -> Self {
        let policy = Some((begin, cliff, duration, begin_balance));
        let object = make_balance_object(id, owner, balance, policy);
        self.balance_objects.push(object);
        self
    }

    /// Add a vesting balance object (1.13.x) for `get_objects`.
    pub fn with_vesting_balance(mut self, id: &str, owner: &str, balance: Asset) -> Self {
        let mut object = MutableVariantObject::new();
        object.set("id", Variant::string(id));
        object.set("owner", Variant::string(owner));
        object.set("balance", balance.to_variant(MAX_DEPTH).unwrap());
        object.set(
            "policy",
            Variant::array(vec![Variant::uint64(2), zero_object()]),
        );
        object.set("balance_type", Variant::string("witness"));
        self.objects.insert(id.to_string(), object.as_variant());
        self
    }

    /// Add a witness object.
    pub fn with_witness(self, id: &str, account: &str, vote_id: &str) -> Self {
        self.with_witness_pay_vb(id, account, vote_id, None)
    }

    /// Add a witness object with an optional pay vesting balance.
    pub fn with_witness_pay_vb(
        mut self,
        id: &str,
        account: &str,
        vote_id: &str,
        pay_vb: Option<&str>,
    ) -> Self {
        let mut object = MutableVariantObject::new();
        object.set("id", Variant::string(id));
        object.set("witness_account", Variant::string(account));
        object.set("vote_id", Variant::string(vote_id));
        object.set(
            "pay_vb",
            match pay_vb {
                Some(id) => Variant::string(id),
                None => Variant::Null,
            },
        );
        self.witnesses.insert(id.to_string(), object.as_variant());
        self
    }

    /// Add a committee member object.
    pub fn with_committee_member(
        mut self,
        id: &str,
        account: &str,
        vote_id: &str,
    ) -> Self {
        let mut object = MutableVariantObject::new();
        object.set("id", Variant::string(id));
        object.set("committee_member_account", Variant::string(account));
        object.set("vote_id", Variant::string(vote_id));
        self.committee_members
            .insert(id.to_string(), object.as_variant());
        self
    }

    /// Rewrite one field of an account's options, in both the typed map and
    /// the `get_objects` map.
    fn update_account_options(
        &mut self,
        account_id: &str,
        change: impl FnOnce(&mut MutableVariantObject),
    ) {
        if let Some(account) = self.accounts.get(account_id).cloned() {
            let mut top = MutableVariantObject::new();
            top.extend_from_object(&account.0);
            let mut options = match account.get("options").and_then(|value| value.get_object().ok()) {
                Some(existing) => {
                    let mut options = MutableVariantObject::new();
                    options.extend_from_object(existing);
                    options
                }
                None => MutableVariantObject::new(),
            };
            change(&mut options);
            top.set("options", options.as_variant());
            let account = AccountObject::new(top.into());
            self.objects
                .insert(account_id.to_string(), account.to_variant(MAX_DEPTH).unwrap());
            self.accounts.insert(account_id.to_string(), account);
        }
    }

    /// Set an account's votes and desired witness/committee counts.
    pub fn with_account_votes(
        mut self,
        account_id: &str,
        votes: &[&str],
        num_witness: u16,
        num_committee: u16,
    ) -> Self {
        self.update_account_options(account_id, |options| {
            options.set(
                "votes",
                Variant::array(
                    votes
                        .iter()
                        .map(|vote| Variant::string(vote.to_string()))
                        .collect(),
                ),
            );
            options.set("num_witness", Variant::uint64(num_witness as u64));
            options.set("num_committee", Variant::uint64(num_committee as u64));
        });
        self
    }

    /// Set an account's voting proxy.
    pub fn with_account_proxy(mut self, account_id: &str, voting_account: &str) -> Self {
        self.update_account_options(account_id, |options| {
            options.set("voting_account", Variant::string(voting_account));
        });
        self
    }

    /// Enable the network node API.
    pub fn with_network(mut self) -> Self {
        self.network_enabled = true;
        self
    }

    /// Set the global properties JSON.
    pub fn with_global_properties(mut self, properties: Variant) -> Self {
        self.global_properties = properties;
        self
    }

    /// The transactions broadcast so far.
    /// A witness object with its `total_votes` updated from applied votes.
    pub fn witness_object_with_votes(&self, id: &str) -> WalletResult<Option<Variant>> {
        let Some(object) = self.witnesses.get(id) else {
            return Ok(None);
        };
        let vote_id = object
            .get_object()
            .ok()
            .and_then(|object| object.get("vote_id"))
            .and_then(|value| value.as_string().ok())
            .unwrap_or_default();
        let mut mutable = MutableVariantObject::from(object.get_object()?.clone());
        let weight = self.applied.borrow().witness_votes.get(&vote_id).copied().unwrap_or(0);
        let base = object
            .get_object()
            .ok()
            .and_then(|object| object.get("total_votes"))
            .and_then(|value| value.as_int64().ok())
            .unwrap_or(0);
        mutable.set("total_votes", Variant::int64(base.saturating_add(weight)));
        Ok(Some(mutable.as_variant()))
    }

    pub fn broadcast_transactions(&self) -> Vec<SignedTransaction> {
        self.broadcasts.borrow().clone()
    }

    fn account_by_name(&self, name: &str) -> Option<&AccountObject> {
        self.accounts
            .values()
            .find(|account| account.name().map(|n| n == name).unwrap_or(false))
    }

    fn account_id(&self, name_or_id: &str) -> WalletResult<String> {
        if let Some(id) = self.applied.borrow().name_to_id.get(name_or_id) {
            return Ok(id.clone());
        }
        if let Some(account) = self.accounts.get(name_or_id) {
            return account.id();
        }
        if let Some(account) = self.account_by_name(name_or_id) {
            return account.id();
        }
        Err(WalletError::AccountNotFound(name_or_id.to_string()))
    }

    fn asset_id(&self, symbol_or_id: &str) -> WalletResult<String> {
        let applied = self.applied.borrow();
        if let Some(asset) = applied.assets.get(symbol_or_id) {
            return asset.id();
        }
        for asset in applied.assets.values() {
            if asset.symbol()?.eq_ignore_ascii_case(symbol_or_id) {
                return asset.id();
            }
        }
        drop(applied);
        if let Some(asset) = self.assets.get(symbol_or_id) {
            return asset.id();
        }
        for asset in self.assets.values() {
            if asset.symbol()?.eq_ignore_ascii_case(symbol_or_id) {
                return asset.id();
            }
        }
        Err(WalletError::AssetNotFound(symbol_or_id.to_string()))
    }

    /// The authority of an account field, as the protocol type.
    fn authority(&self, id: &str, field: &str) -> Option<Authority> {
        let applied = self.applied.borrow();
        let account = applied.accounts.get(id).or_else(|| self.accounts.get(id))?;
        let value = account.get(field)?;
        Authority::from_variant(value, MAX_DEPTH).ok()
    }

    /// Every key that could sign for an account.
    fn account_keys(&self, id: &str) -> Vec<PublicKey> {
        let mut result = Vec::new();
        let applied = self.applied.borrow();
        let account = applied.accounts.get(id).or_else(|| self.accounts.get(id));
        if let Some(account) = account {
            for key in account.all_keys().unwrap_or_default() {
                result.push(to_op_key(&key));
            }
        }
        result
    }
}

/// Convert a wallet public key to the operation public key type.
pub fn to_op_key(key: &PublicKeyType) -> PublicKey {
    PublicKey::new(key.key_data.0)
}

/// Convert an operation public key to the wallet type.
pub fn from_op_key(key: &PublicKey) -> PublicKeyType {
    use fc_crypto::ecc::PublicKeyData;
    PublicKeyType::new(PublicKeyData::new(key.key_data))
}

/// Apply the operations of a broadcast transaction to the fixture's applied
/// overlay, so wallet tests observe account, balance and history changes.
fn adjust_balance(
    node: &FixtureNode,
    applied: &mut AppliedState,
    who: &str,
    asset: &str,
    delta: i64,
) {
    let key = (who.to_string(), asset.to_string());
    let current = applied
        .balances
        .get(&key)
        .copied()
        .or_else(|| node.balances.get(&key).copied())
        .unwrap_or(0);
    applied.balances.insert(key, current + delta);
}

/// Format an HTLC's hash as `wallet_api::get_htlc` does.
fn htlc_hash_variant(hash: &protocol::ops::htlc::HtlcHash, size: u16) -> Variant {
    use protocol::ops::htlc::HtlcHash;
    let (algo, bytes) = match hash {
        HtlcHash::Ripemd160(v) => ("RIPEMD160", v.0.to_vec()),
        HtlcHash::Sha1(v) => ("SHA1", v.0.to_vec()),
        HtlcHash::Sha256(v) => ("SHA256", v.0.to_vec()),
        HtlcHash::Hash160(v) => ("HASH160", v.0.to_vec()),
    };
    let mut object = MutableVariantObject::new();
    object.set("hash_algo", Variant::string(algo));
    object.set("preimage_hash", Variant::string(&fc_crypto::hex::to_hex(&bytes)));
    object.set("preimage_size", Variant::uint64(size as u64));
    object.as_variant()
}

/// Build the `wallet_api::get_htlc` formatted object for a newly created HTLC.
fn make_htlc_object(
    node: &FixtureNode,
    applied: &AppliedState,
    id: &str,
    create: &protocol::ops::htlc::HtlcCreateOperation,
) -> Variant {
    let name_or_id = |account: &str| {
        applied
            .name_to_id
            .iter()
            .find(|(_, candidate)| *candidate == account)
            .map(|(name, _)| name.clone())
            .or_else(|| {
                applied
                    .accounts
                    .get(account)
                    .and_then(|a| a.name().ok())
                    .or_else(|| node.accounts.get(account).and_then(|a| a.name().ok()))
            })
            .unwrap_or_else(|| account.to_string())
    };
    let asset_id = create.amount.asset_id.to_string();
    let (symbol, precision) = applied
        .assets
        .get(&asset_id)
        .or_else(|| node.assets.get(&asset_id))
        .and_then(|asset| Some((asset.symbol().ok()?, asset.precision().ok()?)))
        .unwrap_or((asset_id.clone(), 0));
    let scale = 10i64.pow(precision as u32);
    let amount = create.amount.amount.get();
    let text = format!("{}.{:0width$}", amount / scale, amount % scale, width = precision as usize);

    let mut transfer = MutableVariantObject::new();
    transfer.set("from", Variant::string(&name_or_id(&create.from.to_string())));
    transfer.set("to", Variant::string(&name_or_id(&create.to.to_string())));
    transfer.set("asset", Variant::string(&symbol));
    transfer.set("amount", Variant::string(&text));

    let mut time_lock = MutableVariantObject::new();
    time_lock.set("expiration", Variant::string(&applied.last_block_time));
    time_lock.set("time_left", Variant::string(""));

    let mut conditions = MutableVariantObject::new();
    conditions.set(
        "htlc_lock",
        htlc_hash_variant(&create.preimage_hash, create.preimage_size),
    );
    conditions.set("time_lock", time_lock.as_variant());

    let mut object = MutableVariantObject::new();
    object.set("id", Variant::string(id));
    object.set("transfer", transfer.as_variant());
    object.set("conditions", conditions.as_variant());
    object.as_variant()
}

/// Whether a custom authority applies to `op`, including its restrictions.
fn custom_authority_applies(
    ca: &protocol::auth::custom_authority::CustomAuthorityCreateOperation,
    op: &Operation,
) -> bool {
    use protocol::auth::custom_authority::RestrictionArgument;
    use protocol::custom_auths::restriction::RestrictionFunction;
    if !ca.enabled || ca.operation_type.0 != op.which() {
        return false;
    }
    for restriction in &ca.restrictions {
        let Operation::Transfer(transfer) = op else { return false };
        // `transfer_operation` reflected members: fee=0, from=1, to=2, amount=3.
        if restriction.member_index.0 != 2
            || restriction.restriction_type.0 != RestrictionFunction::Eq as u64
        {
            return false;
        }
        match &restriction.argument {
            RestrictionArgument::Account(id) if *id == transfer.to => {}
            _ => return false,
        }
    }
    true
}

/// Recompute the fixture's witness `total_votes` from account balances and
/// their `options.votes`, as the chain's witness vote tally does (weight =
/// liquid core balance).
fn recompute_witness_votes(node: &FixtureNode, applied: &mut AppliedState) {
    applied.witness_votes.clear();
    let all_accounts: Vec<AccountObject> = applied
        .accounts
        .values()
        .cloned()
        .chain(node.accounts.values().cloned())
        .collect();
    for account in all_accounts {
        let Ok(id) = account.id() else { continue };
        let Ok(options) = account.options() else { continue };
        let balance = applied
            .balances
            .get(&(id.clone(), "1.3.0".to_string()))
            .copied()
            .or_else(|| node.balances.get(&(id, "1.3.0".to_string())).copied())
            .unwrap_or(0)
            .max(0) as i64;
        for vote in options.votes.iter() {
            *applied.witness_votes.entry(vote.to_string()).or_insert(0) += balance;
        }
    }
}

/// Refresh the `fee_pool` field of an asset's dynamic data object.
fn update_fee_pool(applied: &mut AppliedState, asset_id: &str) {
    let pool = applied.fee_pools.get(asset_id).copied().unwrap_or(0);
    let dynamic_id = applied
        .assets
        .get(asset_id)
        .and_then(|asset| asset.get("dynamic_asset_data_id"))
        .and_then(|value| value.as_string().ok())
        .unwrap_or_default();
    if let Some(object) = applied.dynamic_data.get_mut(&dynamic_id)
        && let Ok(mut mutable) = MutableVariantObject::from_variant(object, MAX_DEPTH)
    {
        mutable.set("fee_pool", Variant::int64(pool));
        *object = mutable.as_variant();
    }
}

/// The bitasset data object id (`1.4.n`) belonging to an asset id (`1.3.n`).
fn bitasset_id_for(node: &FixtureNode, applied: &AppliedState, asset_id: &str) -> Option<String> {
    applied
        .assets
        .get(asset_id)
        .or_else(|| node.assets.get(asset_id))
        .and_then(|asset| asset.bitasset_data_id())
}

/// Apply a limit order (with matching against resting opposite orders) to the
/// fixture's balances and order book.
fn apply_limit_order(node: &FixtureNode, applied: &mut AppliedState, create: &protocol::asset::market::LimitOrderCreateOperation) {
    let seller = create.seller.to_string();
    let sell_asset = create.amount_to_sell.asset_id.to_string();
    let sell_amount = create.amount_to_sell.amount.get();
    let receive_asset = create.min_to_receive.asset_id.to_string();
    let receive_amount = create.min_to_receive.amount.get();
    if sell_amount <= 0 || receive_amount <= 0 {
        return;
    }
    adjust_balance(node, applied, &seller, &sell_asset, -sell_amount);
    let mut remaining_sell = sell_amount;
    let mut i = 0;
    while i < applied.limit_orders.len() && remaining_sell > 0 {
        let maker = match applied.limit_orders[i].get_object().ok() {
            Some(obj) => obj.clone(),
            None => { i += 1; continue; }
        };
        let get_i64 = |obj: &fc_base::variant_object::VariantObject, key: &str| -> i64 {
            obj.get(key).and_then(|v| v.as_int64().ok()).unwrap_or(0)
        };
        let get_str = |obj: &fc_base::variant_object::VariantObject, key: &str| -> String {
            obj.get(key).and_then(|v| v.as_string().ok()).unwrap_or_default()
        };
        let maker_sell = get_i64(&maker, "for_sale");
        let maker_receive = get_i64(&maker, "to_receive");
        if get_str(&maker, "sell_asset") != receive_asset
            || get_str(&maker, "receive_asset") != sell_asset
            || maker_sell <= 0 || maker_receive <= 0
        {
            i += 1;
            continue;
        }
        // Maker gives `maker_sell` of receive_asset per `maker_receive` of sell_asset.
        // Taker demands at least `receive_amount` of receive_asset per `sell_amount` of sell_asset.
        if (maker_sell as i128) * (sell_amount as i128) < (receive_amount as i128) * (maker_receive as i128) {
            i += 1;
            continue;
        }
        let max_taker_spend = ((maker_sell as i128) * (maker_receive as i128)
            / (maker_sell as i128).max(1)) as i64;
        let spend = remaining_sell.min(max_taker_spend).min(maker_receive);
        let give = ((spend as i128) * (maker_sell as i128) / (maker_receive as i128)) as i64;
        if spend <= 0 || give <= 0 {
            i += 1;
            continue;
        }
        let maker_account = get_str(&maker, "seller");
        adjust_balance(node, applied, &maker_account, &sell_asset, spend);
        adjust_balance(node, applied, &maker_account, &receive_asset, -give);
        adjust_balance(node, applied, &seller, &receive_asset, give);
        remaining_sell -= spend;
        let mut updated = MutableVariantObject::from_variant(&applied.limit_orders[i], MAX_DEPTH).unwrap_or_default();
        updated.set("for_sale", Variant::int64(maker_sell - give));
        updated.set("to_receive", Variant::int64(maker_receive - spend));
        if maker_sell - give <= 0 {
            applied.limit_orders.remove(i);
        } else {
            applied.limit_orders[i] = updated.as_variant();
            i += 1;
        }
    }
    if remaining_sell > 0 && !create.fill_or_kill {
        let to_receive = ((remaining_sell as i128) * (receive_amount as i128)
            / (sell_amount as i128)) as i64;
        let id = format!("1.7.{}", applied.next_limit_order_number);
        applied.next_limit_order_number += 1;
        let mut obj = MutableVariantObject::new();
        obj.set("id", Variant::string(&id));
        obj.set("seller", Variant::string(&seller));
        obj.set("sell_asset", Variant::string(&sell_asset));
        obj.set("receive_asset", Variant::string(&receive_asset));
        obj.set("for_sale", Variant::int64(remaining_sell));
        obj.set("to_receive", Variant::int64(to_receive));
        obj.set("sell_price", create.min_to_receive.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
        applied.limit_orders.push(obj.as_variant());
    } else if remaining_sell > 0 {
        adjust_balance(node, applied, &seller, &sell_asset, remaining_sell);
    }
}

fn apply_transaction(node: &FixtureNode, tx: &SignedTransaction) {
    use crate::objects::JsonObject;

    let mut applied = node.applied.borrow_mut();
    let tx_id = tx.id().map(|id| id.to_string()).unwrap_or_default();
    let mut created_htlc: Option<String> = None;
    let block_time = if applied.last_block_time.is_empty() {
        iso_time(1_500_000_000)
    } else {
        applied.last_block_time.clone()
    };
    for op in &tx.transaction.operations {
        let tag = op.variant_name().to_string();
        match op {
            Operation::AccountUpgrade(upgrade) => {
                let id = upgrade.account_to_upgrade.to_string();
                let mut account = applied
                    .accounts
                    .get(&id)
                    .cloned()
                    .or_else(|| node.accounts.get(&id).cloned());
                if let Some(account) = account.as_mut()
                    && upgrade.upgrade_to_lifetime_member
                {
                    let mut updated = MutableVariantObject::from(account.as_object().clone());
                    updated.set("membership_expiration_date", Variant::string("2106-02-07T06:28:15"));
                    if let Ok(updated) = AccountObject::from_variant(&updated.as_variant()) {
                        applied.accounts.insert(id.clone(), updated);
                    }
                }
            }
            Operation::Transfer(transfer) => {
                let asset = transfer.amount.asset_id.to_string();
                let amount = transfer.amount.amount.get();
                adjust_balance(node, &mut applied, &transfer.from.to_string(), &asset, -amount);
                adjust_balance(node, &mut applied, &transfer.to.to_string(), &asset, amount);
                let fee = &transfer.fee;
                adjust_balance(
                    node,
                    &mut applied,
                    &transfer.from.to_string(),
                    &fee.asset_id.to_string(),
                    -fee.amount.get(),
                );
            }
            Operation::OverrideTransfer(transfer) => {
                let asset = transfer.amount.asset_id.to_string();
                let amount = transfer.amount.amount.get();
                adjust_balance(node, &mut applied, &transfer.from.to_string(), &asset, -amount);
                adjust_balance(node, &mut applied, &transfer.to.to_string(), &asset, amount);
            }
            Operation::AssetIssue(issue) => {
                let asset = issue.asset_to_issue.asset_id.to_string();
                let amount = issue.asset_to_issue.amount.get();
                adjust_balance(node, &mut applied, &issue.issue_to_account.to_string(), &asset, amount);
            }
            Operation::AssetReserve(reserve) => {
                let asset = reserve.amount_to_reserve.asset_id.to_string();
                let amount = reserve.amount_to_reserve.amount.get();
                adjust_balance(node, &mut applied, &reserve.payer.to_string(), &asset, -amount);
            }
            Operation::AssetFundFeePool(fund) => {
                let asset_id = fund.asset_id.to_string();
                adjust_balance(node, &mut applied, &fund.from_account.to_string(), "1.3.0", -fund.amount.get());
                *applied.fee_pools.entry(asset_id.clone()).or_insert(0) += fund.amount.get();
                update_fee_pool(&mut applied, &asset_id);
            }
            Operation::AssetClaimPool(claim) => {
                let asset_id = claim.asset_id.to_string();
                let amount = claim.amount_to_claim.amount.get();
                *applied.fee_pools.entry(asset_id.clone()).or_insert(0) -= amount;
                adjust_balance(node, &mut applied, &claim.issuer.to_string(), "1.3.0", amount);
                update_fee_pool(&mut applied, &asset_id);
            }
            Operation::AssetUpdateBitasset(update) => {
                let asset_id = bitasset_id_for(node, &applied, &update.asset_to_update.to_string())
                    .unwrap_or_default();
                if let Some(object) = applied.bitassets.get_mut(&asset_id) {
                    if let Ok(mut mutable) = MutableVariantObject::from_variant(object, MAX_DEPTH) {
                        mutable.set("options", update.new_options.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                        *object = mutable.as_variant();
                    }
                }
            }
            Operation::AssetUpdateFeedProducers(update) => {
                let asset_id = bitasset_id_for(node, &applied, &update.asset_to_update.to_string())
                    .unwrap_or_default();
                let producers: Vec<Variant> = update
                    .new_feed_producers
                    .iter()
                    .map(|id| Variant::string(&id.to_string()))
                    .collect();
                let mut feeds: Vec<Variant> = Vec::new();
                for producer in &producers {
                    let mut entry = MutableVariantObject::new();
                    entry.set("publisher", producer.clone());
                    entry.set("feed", zero_object());
                    feeds.push(entry.as_variant());
                }
                if let Some(object) = applied.bitassets.get_mut(&asset_id) {
                    if let Ok(mut mutable) = MutableVariantObject::from_variant(object, MAX_DEPTH) {
                        mutable.set("feed_producers", Variant::array(producers));
                        mutable.set("feeds", Variant::array(feeds));
                        *object = mutable.as_variant();
                    }
                }
            }
            Operation::AssetPublishFeed(publish) => {
                let asset_id = bitasset_id_for(node, &applied, &publish.asset_id.to_string())
                    .unwrap_or_default();
                let feed = publish.feed.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object());
                if let Some(object) = applied.bitassets.get_mut(&asset_id) {
                    if let Ok(mut mutable) = MutableVariantObject::from_variant(object, MAX_DEPTH) {
                        let mut feeds = mutable
                            .get("feeds")
                            .and_then(|v| v.get_array().ok())
                            .cloned()
                            .unwrap_or_default();
                        let mut entry = MutableVariantObject::new();
                        entry.set("publisher", Variant::string(&publish.publisher.to_string()));
                        entry.set("feed", feed.clone());
                        feeds.push(entry.as_variant());
                        mutable.set("feeds", Variant::array(feeds));
                        let mut current = MutableVariantObject::new();
                        current.set("settlement_price", feed.get_object().ok()
                            .and_then(|o| o.get("settlement_price").cloned())
                            .unwrap_or(Variant::Null));
                        current.set("core_exchange_rate", feed.get_object().ok()
                            .and_then(|o| o.get("core_exchange_rate").cloned())
                            .unwrap_or(Variant::Null));
                        mutable.set("current_feed", current.as_variant());
                        *object = mutable.as_variant();
                    }
                }
            }
            Operation::AssetCreate(create) => {
                let number = applied.next_asset_number;
                applied.next_asset_number += 1;
                let id = format!("1.3.{number}");
                let mut object = MutableVariantObject::new();
                object.set("id", Variant::string(&id));
                object.set("symbol", Variant::string(&create.symbol));
                object.set("precision", Variant::uint64(create.precision as u64));
                object.set("issuer", Variant::string(&create.issuer.to_string()));
                object.set("options", create.common_options.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                let dynamic_id = format!("2.3.{number}");
                object.set("dynamic_asset_data_id", Variant::string(&dynamic_id));
                let mut dynamic = MutableVariantObject::new();
                dynamic.set("id", Variant::string(&dynamic_id));
                dynamic.set("fee_pool", Variant::int64(0));
                applied.dynamic_data.insert(dynamic_id, dynamic.as_variant());
                if let Some(bit_opts) = &create.bitasset_opts {
                    let bit_id = format!("1.4.{}", applied.next_bitasset_number);
                    applied.next_bitasset_number += 1;
                    let mut bit = MutableVariantObject::new();
                    bit.set("id", Variant::string(&bit_id));
                    bit.set("options", bit_opts.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                    bit.set("short_backing_asset", Variant::string("1.3.0"));
                    bit.set("feeds", Variant::array(Vec::new()));
                    bit.set("feed_producers", Variant::array(Vec::new()));
                    let mut current = MutableVariantObject::new();
                    current.set("settlement_price", Variant::Null);
                    bit.set("current_feed", current.as_variant());
                    let bit_variant = bit.as_variant();
                    applied.bitassets.insert(bit_id.clone(), bit_variant.clone());
                    applied.bitassets.insert(create.symbol.to_uppercase(), bit_variant.clone());
                    object.set("bitasset_data_id", Variant::string(&bit_id));
                }
                if let Ok(asset) = AssetObject::from_variant(&object.as_variant()) {
                    applied.assets.insert(id.clone(), asset);
                }
            }
            Operation::AccountCreate(create) => {
                let number = applied.next_account_number;
                applied.next_account_number += 1;
                let id = format!("1.2.{number}");
                let mut object = MutableVariantObject::new();
                object.set("id", Variant::string(&id));
                object.set("name", Variant::string(&create.name));
                object.set("registrar", Variant::string(&create.registrar.to_string()));
                object.set("referrer", Variant::string(&create.referrer.to_string()));
                object.set("owner", create.owner.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                object.set("active", create.active.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                object.set("options", create.options.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                object.set("membership_expiration_date", Variant::string("2106-02-07T06:28:15"));
                object.set("statistics", Variant::string("2.6.0"));
                if let Ok(account) = AccountObject::from_variant(&object.as_variant()) {
                    applied.accounts.insert(id.clone(), account);
                    applied.name_to_id.insert(create.name.clone(), id);
                }
            }
            Operation::AssetUpdate(update) => {
                let id = update.asset_to_update.to_string();
                let mut asset = applied
                    .assets
                    .get(&id)
                    .cloned()
                    .or_else(|| node.assets.get(&id).cloned());
                if let Some(asset) = asset.as_mut()
                    && let Ok(mut mutable) = MutableVariantObject::from_variant(&asset.as_object().as_variant(), MAX_DEPTH)
                {
                    mutable.set("options", update.new_options.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()));
                    if let Ok(updated) = AssetObject::from_variant(&mutable.as_variant()) {
                        applied.assets.insert(id.clone(), updated);
                    }
                }
            }
            Operation::AccountUpdate(update) => {
                let id = update.account.to_string();
                let mut account = applied
                    .accounts
                    .get(&id)
                    .cloned()
                    .or_else(|| node.accounts.get(&id).cloned());
                if let Some(account) = account.as_mut()
                    && let Some(options) = &update.new_options
                {
                    let mut updated = MutableVariantObject::from(account.as_object().clone());
                    updated.set(
                        "options",
                        options.to_variant(MAX_DEPTH).unwrap_or_else(|_| zero_object()),
                    );
                    if let Ok(updated) = AccountObject::from_variant(&updated.as_variant()) {
                        applied.accounts.insert(id.clone(), updated);
                    }
                }
                recompute_witness_votes(node, &mut applied);
            }
            Operation::TransferToBlind(blind) => {
                adjust_balance(node, &mut applied, &blind.from.to_string(),
                    &blind.amount.asset_id.to_string(), -blind.amount.amount);
                for out in &blind.outputs {
                    applied.blind_balances.push(fc_crypto::hex::to_hex(&out.commitment.0));
                }
            }
            Operation::BlindTransfer(blind) => {
                for input in &blind.inputs {
                    let hex = fc_crypto::hex::to_hex(&input.commitment.0);
                    if let Some(pos) = applied.blind_balances.iter().position(|c| *c == hex) {
                        applied.blind_balances.remove(pos);
                    }
                }
                for out in &blind.outputs {
                    applied.blind_balances.push(fc_crypto::hex::to_hex(&out.commitment.0));
                }
            }
            Operation::LimitOrderCreate(create) => {
                apply_limit_order(node, &mut applied, create);
            }
            Operation::LimitOrderCancel(cancel) => {
                let id = cancel.order.to_string();
                if let Some(pos) = applied.limit_orders.iter().position(|entry| {
                    entry.get_object().ok()
                        .and_then(|o| o.get("id"))
                        .and_then(|v| v.as_string().ok())
                        .as_deref() == Some(id.as_str())
                }) {
                    let order = applied.limit_orders.remove(pos);
                    if let Some(obj) = order.get_object().ok() {
                        let seller = obj.get("seller").and_then(|v| v.as_string().ok()).unwrap_or_default();
                        let asset = obj.get("sell_asset").and_then(|v| v.as_string().ok()).unwrap_or_default();
                        let amount = obj.get("for_sale").and_then(|v| v.as_int64().ok()).unwrap_or(0);
                        adjust_balance(node, &mut applied, &seller, &asset, amount);
                    }
                }
            }
            Operation::AssetSettle(settle) => {
                let account = settle.account.to_string();
                let asset = settle.amount.asset_id.to_string();
                let amount = settle.amount.amount.get();
                adjust_balance(node, &mut applied, &account, &asset, -amount);
                let id = format!("2.5.{}", applied.next_settle_number);
                applied.next_settle_number += 1;
                let mut obj = MutableVariantObject::new();
                obj.set("id", Variant::string(&id));
                obj.set("account", Variant::string(&account));
                let mut balance = MutableVariantObject::new();
                balance.set("amount", Variant::int64(amount));
                balance.set("asset_id", Variant::string(&asset));
                obj.set("balance", balance.as_variant());
                applied.settle_orders.push(obj.as_variant());
            }
            Operation::CallOrderUpdate(update) => {
                let account = update.funding_account.to_string();
                let debt_asset = update.delta_debt.asset_id.to_string();
                let collateral_asset = update.delta_collateral.asset_id.to_string();
                let debt = update.delta_debt.amount.get();
                let collateral = update.delta_collateral.amount.get();
                adjust_balance(node, &mut applied, &account, &debt_asset, debt);
                adjust_balance(node, &mut applied, &account, &collateral_asset, -collateral);
                let existing = applied.call_orders.iter().position(|entry| {
                    entry.get_object().ok().and_then(|o| o.get("borrower"))
                        .and_then(|v| v.as_string().ok()).as_deref() == Some(account.as_str())
                        && entry.get_object().ok().and_then(|o| o.get("debt_type"))
                        .and_then(|v| v.as_string().ok()).as_deref() == Some(debt_asset.as_str())
                });
                let order = if let Some(pos) = existing {
                    let mut obj = MutableVariantObject::from_variant(&applied.call_orders[pos], MAX_DEPTH)
                        .unwrap_or_default();
                    let old_debt = obj.get("debt").and_then(|v| v.as_int64().ok()).unwrap_or(0);
                    let old_collateral = obj.get("collateral").and_then(|v| v.as_int64().ok()).unwrap_or(0);
                    obj.set("debt", Variant::int64(old_debt + debt));
                    obj.set("collateral", Variant::int64(old_collateral + collateral));
                    applied.call_orders[pos] = obj.as_variant();
                    None
                } else {
                    let id = format!("2.7.{}", applied.next_call_order_number);
                    applied.next_call_order_number += 1;
                    let mut obj = MutableVariantObject::new();
                    obj.set("id", Variant::string(&id));
                    obj.set("borrower", Variant::string(&account));
                    obj.set("debt_type", Variant::string(&debt_asset));
                    obj.set("collateral_type", Variant::string(&collateral_asset));
                    obj.set("debt", Variant::int64(debt));
                    obj.set("collateral", Variant::int64(collateral));
                    obj.set("call_price", zero_object());
                    Some(obj.as_variant())
                };
                if let Some(order) = order {
                    applied.call_orders.push(order);
                }
            }
            Operation::CustomAuthorityCreate(ca) => {
                applied.custom_authorities.push(ca.clone());
                adjust_balance(
                    node,
                    &mut applied,
                    &ca.account.to_string(),
                    &ca.fee.asset_id.to_string(),
                    -ca.fee.amount,
                );
            }
            Operation::HtlcCreate(create) => {
                let asset = create.amount.asset_id.to_string();
                let amount = create.amount.amount.get();
                adjust_balance(node, &mut applied, &create.from.to_string(), &asset, -amount);
                let id = format!("1.16.{}", applied.next_htlc_number);
                applied.next_htlc_number += 1;
                let htlc_object = make_htlc_object(node, &applied, &id, create);
                applied.htlcs.push(htlc_object);
                created_htlc = Some(id);
            }
            Operation::HtlcRedeem(redeem) => {
                let id = redeem.htlc_id.to_string();
                if let Some(pos) = applied.htlcs.iter().position(|entry| {
                    entry
                        .get_object()
                        .ok()
                        .and_then(|o| o.get("id"))
                        .and_then(|v| v.as_string().ok())
                        .as_deref()
                        == Some(id.as_str())
                }) {
                    let htlc = applied.htlcs.remove(pos);
                    if let Some(transfer) = htlc
                        .get_object()
                        .ok()
                        .and_then(|o| o.get("transfer"))
                        .and_then(|v| v.get_object().ok())
                    {
                        if let (Ok(amount), Ok(asset)) = (
                            transfer.index("amount").and_then(|v| v.as_string()),
                            transfer.index("asset").and_then(|v| v.as_string()),
                        ) {
                            let (asset_id, precision) = applied
                                .assets
                                .values()
                                .chain(node.assets.values())
                                .find(|a| a.symbol().map(|s| s == asset).unwrap_or(false))
                                .and_then(|a| Some((a.id().ok()?, a.precision().ok()?)))
                                .unwrap_or(("1.3.0".to_string(), 0));
                            let scale = 10i64.pow(precision as u32);
                            let whole = amount.split('.').next().unwrap_or("0").parse::<i64>().unwrap_or(0);
                            let frac = amount.split('.').nth(1).unwrap_or("0").parse::<i64>().unwrap_or(0);
                            let raw = whole * scale + frac;
                            adjust_balance(node, &mut applied, &redeem.redeemer.to_string(), &asset_id, raw);
                        }
                    }
                }
            }
            Operation::Custom(custom) => {
                if let Ok(store) = crate::api::AccountStorageMap::unpack(&custom.data.0) {
                    let account = custom.payer.to_string();
                    for (key, value) in store.key_values {
                        let pos = applied.storage.iter().position(|entry| {
                            let Variant::Object(obj) = entry else { return false };
                            obj.get("account").and_then(|v| v.as_string().ok()).as_deref() == Some(account.as_str())
                                && obj.get("catalog").and_then(|v| v.as_string().ok()).as_deref() == Some(store.catalog.as_str())
                                && obj.get("key").and_then(|v| v.as_string().ok()).as_deref() == Some(key.as_str())
                        });
                        if store.remove {
                            if let Some(pos) = pos {
                                applied.storage.remove(pos);
                            }
                            continue;
                        }
                        let parsed = value.as_ref().and_then(|text| fc_io::json::from_string(text).ok());
                        if let Some(pos) = pos {
                            let obj = match &applied.storage[pos] {
                                Variant::Object(obj) => obj.clone(),
                                _ => continue,
                            };
                            let mut obj = MutableVariantObject::from(obj);
                            match parsed {
                                Some(v) => { obj.set("value", v); }
                                None => { obj.erase("value"); }
                            }
                            applied.storage[pos] = obj.as_variant();
                        } else {
                            let id = applied.next_storage_number;
                            applied.next_storage_number += 1;
                            let mut obj = MutableVariantObject::new();
                            obj.set("id", Variant::string(&format!("1.12.{id}")));
                            obj.set("account", Variant::string(&account));
                            obj.set("catalog", Variant::string(&store.catalog));
                            obj.set("key", Variant::string(&key));
                            if let Some(v) = parsed {
                                obj.set("value", v);
                            }
                            applied.storage.push(obj.as_variant());
                        }
                    }
                }
            }
            _ => {}
        }
        let accounts: Vec<String> = match op {
            Operation::AccountUpgrade(upgrade) => vec![upgrade.account_to_upgrade.to_string()],
            Operation::Transfer(transfer) => {
                vec![transfer.from.to_string(), transfer.to.to_string()]
            }
            Operation::OverrideTransfer(transfer) => {
                vec![transfer.from.to_string(), transfer.to.to_string()]
            }
            Operation::AssetIssue(issue) => vec![issue.issue_to_account.to_string()],
            Operation::AssetReserve(reserve) => vec![reserve.payer.to_string()],
            Operation::AssetCreate(create) => vec![create.issuer.to_string()],
            Operation::AccountCreate(create) => vec![
                applied
                    .name_to_id
                    .get(&create.name)
                    .cloned()
                    .unwrap_or_else(|| create.registrar.to_string()),
            ],
            Operation::AccountUpdate(update) => vec![update.account.to_string()],
            Operation::HtlcCreate(create) => {
                vec![create.from.to_string(), create.to.to_string()]
            }
            Operation::AssetCreate(create) => vec![create.issuer.to_string()],
            Operation::AssetUpdate(update) => vec![update.issuer.to_string()],
            Operation::AssetUpdateBitasset(update) => vec![update.issuer.to_string()],
            Operation::AssetUpdateFeedProducers(update) => vec![update.issuer.to_string()],
            Operation::AssetPublishFeed(publish) => vec![publish.publisher.to_string()],
            Operation::AssetFundFeePool(fund) => vec![fund.from_account.to_string()],
            Operation::AssetClaimPool(claim) => vec![claim.issuer.to_string()],
            Operation::CallOrderUpdate(update) => vec![update.funding_account.to_string()],
            Operation::LimitOrderCreate(create) => vec![create.seller.to_string()],
            Operation::LimitOrderCancel(cancel) => {
                applied.limit_orders.iter()
                    .find(|o| o.get_object().ok().and_then(|obj| obj.get("id"))
                        .and_then(|v| v.as_string().ok()).as_deref() == Some(&cancel.order.to_string()))
                    .and_then(|o| o.get_object().ok().and_then(|obj| obj.get("seller"))
                        .and_then(|v| v.as_string().ok()))
                    .map(|s| vec![s])
                    .unwrap_or_default()
            }
            Operation::AssetSettle(settle) => vec![settle.account.to_string()],
            Operation::HtlcRedeem(redeem) => vec![redeem.redeemer.to_string()],
            _ => Vec::new(),
        };
        for account_id in accounts {
            let mut entry = MutableVariantObject::new();
            entry.set("id", Variant::string(&format!("1.11.{}", applied.history.len() + 1)));
            entry.set("op_name", Variant::string(&tag));
            entry.set("account", Variant::string(&account_id));
            if let Ok(variant) = op.to_variant(MAX_DEPTH) {
                entry.set("op", variant.clone());
                entry.set("operation", variant);
            }
            entry.set(
                "result",
                match (&op, &created_htlc) {
                    (Operation::HtlcCreate(_), Some(id)) => Variant::string(id),
                    _ => zero_object(),
                },
            );
            entry.set("block_num", Variant::uint64(1));
            entry.set("block_time", Variant::string(&block_time));
            entry.set("transaction_id", Variant::string(&tx_id));
            applied.history.push(entry.as_variant());
        }
        if let Operation::HtlcRedeem(redeem) = op {
            let id = format!("1.11.{}", applied.history.len() + 1);
            let mut redeemed = MutableVariantObject::new();
            redeemed.set("id", Variant::string(&id));
            redeemed.set("op_name", Variant::string("htlc_redeemed_operation"));
            let virtual_op = protocol::ops::htlc::HtlcRedeemedOperation {
                htlc_id: redeem.htlc_id,
                redeemer: redeem.redeemer,
                preimage: redeem.preimage.clone(),
                ..Default::default()
            };
            if let Ok(variant) = Operation::HtlcRedeemed(virtual_op).to_variant(MAX_DEPTH) {
                redeemed.set("op", variant.clone());
                redeemed.set("operation", variant);
            }
            redeemed.set("result", zero_object());
            redeemed.set("block_num", Variant::uint64(1));
            redeemed.set("block_time", Variant::string(&block_time));
            redeemed.set("transaction_id", Variant::string(&tx_id));
            applied.history.push(redeemed.as_variant());
        }
    }
}

impl crate::operation_printer::OperationContext for FixtureNode {
    fn account_name(&self, id: &AccountId) -> String {
        self.accounts
            .get(&id.to_string())
            .and_then(|account| account.name().ok())
            .unwrap_or_else(|| id.to_string())
    }

    fn asset_symbol(&self, id: &AssetId) -> String {
        self.assets
            .get(&id.to_string())
            .and_then(|asset| asset.symbol().ok())
            .unwrap_or_else(|| id.to_string())
    }

    fn asset_precision(&self, id: &AssetId) -> u8 {
        self.assets
            .get(&id.to_string())
            .and_then(|asset| asset.precision().ok())
            .unwrap_or(0)
    }

    fn is_locked(&self) -> bool {
        false
    }
}

/// An authority with one key per entry and the given threshold.
pub fn make_authority(keys: &[PublicKeyType]) -> Variant {
    let mut authority = Authority::with_threshold(1);
    for key in keys {
        authority
            .key_auths
            .insert(to_op_key(key), WeightType::from(1u16));
    }
    authority.to_variant(MAX_DEPTH).unwrap()
}

fn entry_has_account(entry: &Variant, account: &str) -> bool {
    let Variant::Object(fields) = entry else { return true };
    match fields.get("account") {
        Some(value) => value.as_string().map(|text| text == account).unwrap_or(true),
        None => true,
    }
}

/// An account object in the C++ field shape.
pub fn make_account(id: &str, name: &str, keys: &[PublicKeyType]) -> AccountObject {
    let mut object = MutableVariantObject::new();
    object.set("id", Variant::string(id));
    object.set("membership_expiration_date", Variant::string("2106-02-07T06:28:15"));
    object.set("registrar", Variant::string("1.2.0"));
    object.set("referrer", Variant::string("1.2.0"));
    object.set("lifetime_referrer", Variant::string("1.2.0"));
    object.set("network_fee_percentage", Variant::uint64(2000));
    object.set("lifetime_referrer_fee_percentage", Variant::uint64(3000));
    object.set("referrer_rewards_percentage", Variant::uint64(0));
    object.set("name", Variant::string(name));
    object.set("owner", make_authority(keys));
    object.set("active", make_authority(keys));
    let mut options = MutableVariantObject::new();
    options.set(
        "memo_key",
        Variant::string(
            keys.first()
                .map(|key| key.to_base58())
                .unwrap_or_default(),
        ),
    );
    options.set("votes", Variant::array(Vec::new()));
    options.set("num_committee", Variant::uint64(0));
    object.set("options", options.as_variant());
    object.set("num_committee_voted", Variant::uint64(0));
    object.set("statistics", Variant::string("2.6.0"));
    object.set("whitelisting_accounts", Variant::array(Vec::new()));
    object.set("blacklisting_accounts", Variant::array(Vec::new()));
    object.set("whitelisted_accounts", Variant::array(Vec::new()));
    object.set("blacklisted_accounts", Variant::array(Vec::new()));
    object.set("owner_special_authority", Variant::array(vec![Variant::uint64(0)]));
    object.set("active_special_authority", Variant::array(vec![Variant::uint64(0)]));
    object.set("top_n_control_flags", Variant::uint64(0));
    object.set("creation_block_num", Variant::uint64(0));
    object.set("creation_time", Variant::string("1970-01-01T00:00:00"));
    AccountObject(object.into())
}

/// An asset object in the C++ field shape.
pub fn make_asset(id: &str, symbol: &str, precision: u8, issuer: &str) -> AssetObject {
    let mut object = MutableVariantObject::new();
    object.set("id", Variant::string(id));
    object.set("symbol", Variant::string(symbol));
    object.set("precision", Variant::uint64(precision as u64));
    object.set("issuer", Variant::string(issuer));
    let mut core_exchange_rate = MutableVariantObject::new();
    core_exchange_rate.set("base", Asset::new(10, AssetId::new(3).unwrap()).to_variant(MAX_DEPTH).unwrap());
    core_exchange_rate.set("quote", Asset::new(1, AssetId::new(3).unwrap()).to_variant(MAX_DEPTH).unwrap());
    let mut options = MutableVariantObject::new();
    options.set("max_supply", Variant::string("1000000000000000"));
    options.set("market_fee_percent", Variant::uint64(0));
    options.set("max_market_fee", Variant::string("1000000000000000"));
    options.set("issuer_permissions", Variant::uint64(0));
    options.set("flags", Variant::uint64(0));
    options.set("core_exchange_rate", core_exchange_rate.as_variant());
    options.set("whitelist_authorities", Variant::array(Vec::new()));
    options.set("blacklist_authorities", Variant::array(Vec::new()));
    options.set("whitelist_markets", Variant::array(Vec::new()));
    options.set("blacklist_markets", Variant::array(Vec::new()));
    options.set("description", Variant::string(""));
    options.set("extensions", Variant::array(Vec::new()));
    object.set("options", options.as_variant());
    object.set("dynamic_asset_data_id", Variant::string("2.3.0"));
    AssetObject(object.into())
}

/// A balance object in the C++ field shape, with an optional linear vesting
/// policy given as (begin, cliff, duration, begin_balance).
pub fn make_balance_object(
    id: &str,
    owner: &Address,
    balance: Asset,
    linear_vesting: Option<(u32, u32, u32, i64)>,
) -> Variant {
    let mut object = MutableVariantObject::new();
    object.set("id", Variant::string(id));
    object.set("owner", owner.to_variant(MAX_DEPTH).unwrap());
    object.set("balance", balance.to_variant(MAX_DEPTH).unwrap());
    if let Some((begin, cliff, duration, begin_balance)) = linear_vesting {
        // balance_object::vesting_policy is an optional<linear_vesting_policy>,
        // not the static variant vesting_balance_object::policy uses.
        let mut policy = MutableVariantObject::new();
        policy.set("begin_timestamp", Variant::string(iso_time(begin)));
        policy.set("vesting_cliff_seconds", Variant::uint64(cliff as u64));
        policy.set("vesting_duration_seconds", Variant::uint64(duration as u64));
        policy.set("begin_balance", Variant::Int64(begin_balance));
        object.set("vesting_policy", policy.as_variant());
    }
    object.set("last_claim_date", Variant::string("1970-01-01T00:00:00"));
    object.as_variant()
}

impl FixtureNode {
    /// Fire the block-applied callbacks, as a new block notice does.
    pub fn trigger_block_applied(&self, block_id: &Variant) {
        let callbacks: Vec<_> = self.block_applied_callbacks.borrow().clone();
        for callback in callbacks {
            callback(block_id);
        }
    }
}

impl RemoteNode for FixtureNode {
    fn get_chain_id(&self) -> WalletResult<String> {
        Ok(self.chain_id.clone())
    }

    fn set_block_applied_callback(&self, callback: Rc<dyn Fn(&Variant)>) -> WalletResult<()> {
        self.block_applied_callbacks.borrow_mut().push(callback);
        Ok(())
    }

    fn get_chain_properties(&self) -> WalletResult<Variant> {
        Ok(self.chain_properties.clone())
    }

    fn get_global_properties(&self) -> WalletResult<Variant> {
        Ok(self.global_properties.clone())
    }

    fn get_dynamic_global_properties(&self) -> WalletResult<Variant> {
        let mut object = MutableVariantObject::from(self.dynamic_global_properties.get_object()?.clone());
        let applied = self.applied.borrow();
        let base = object
            .get("head_block_number")
            .and_then(|v| v.as_uint64().ok())
            .unwrap_or(0) as u32;
        object.set(
            "head_block_number",
            Variant::uint64(applied.head_block_number.max(base) as u64),
        );
        Ok(object.as_variant())
    }

    fn broadcast_transaction_synchronous(&self, tx: &SignedTransaction) -> WalletResult<Variant> {
        use crate::time::parse_iso_time;
        let props = self.get_dynamic_global_properties()?;
        let time_text = props
            .get_object()?
            .get("time")
            .and_then(|value| value.as_string().ok())
            .unwrap_or_else(|| "1970-01-01T00:00:00".to_string());
        let now = parse_iso_time(&time_text).unwrap_or(0);
        if tx.transaction.expiration.sec_since_epoch() <= now {
            return Err(WalletError::Assert("tx_expired: transaction expired and was not included".to_string()));
        }
        self.broadcast_transaction(tx)?;
        let base = props
            .get_object()?
            .get("head_block_number")
            .and_then(|v| v.as_uint64().ok())
            .unwrap_or(0) as u32;
        let mut applied = self.applied.borrow_mut();
        let block_num = applied.head_block_number.max(base) + 1;
        applied.head_block_number = block_num;
        drop(applied);

        let id = tx
            .id()
            .map(|id| id.to_hex())
            .unwrap_or_default();
        let operations: Vec<Variant> = tx
            .transaction
            .operations
            .iter()
            .filter_map(|op| op.to_variant(MAX_DEPTH).ok())
            .collect();
        let operation_results = vec![zero_object(); operations.len()];
        let mut trx = MutableVariantObject::new();
        trx.set("operations", Variant::array(operations));
        trx.set("operation_results", Variant::array(operation_results));
        let mut confirmation = MutableVariantObject::new();
        confirmation.set("id", Variant::string(&id));
        confirmation.set("block_num", Variant::uint64(block_num as u64));
        confirmation.set("trx_num", Variant::uint64(0));
        confirmation.set("trx", trx.as_variant());
        Ok(confirmation.as_variant())
    }

    fn get_objects(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        let applied = self.applied.borrow();
        Ok(ids
            .iter()
            .map(|id| {
                applied.bitassets.get(id).cloned()
                    .or_else(|| applied.dynamic_data.get(id).cloned())
                    .or_else(|| applied.limit_orders.iter().find(|o| {
                        o.get_object().ok().and_then(|obj| obj.get("id"))
                            .and_then(|v| v.as_string().ok()).as_deref() == Some(id.as_str())
                    }).cloned())
                    .or_else(|| applied.call_orders.iter().find(|o| {
                        o.get_object().ok().and_then(|obj| obj.get("id"))
                            .and_then(|v| v.as_string().ok()).as_deref() == Some(id.as_str())
                    }).cloned())
                    .or_else(|| applied.settle_orders.iter().find(|o| {
                        o.get_object().ok().and_then(|obj| obj.get("id"))
                            .and_then(|v| v.as_string().ok()).as_deref() == Some(id.as_str())
                    }).cloned())
                    .or_else(|| applied.accounts.get(id).map(|a| a.to_variant(MAX_DEPTH).unwrap()))
                    .or_else(|| applied.assets.get(id).map(|a| a.to_variant(MAX_DEPTH).unwrap()))
                    .or_else(|| self.objects.get(id).cloned())
            })
            .collect())
    }

    fn lookup_account_names(&self, names: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        let applied = self.applied.borrow();
        Ok(names
            .iter()
            .map(|name| {
                applied
                    .name_to_id
                    .get(name)
                    .and_then(|id| applied.accounts.get(id))
                    .or_else(|| {
                        let base = self.account_by_name(name)?;
                        let id = base.id().ok()?;
                        applied.accounts.get(&id).or(Some(base))
                    })
                    .map(|account| account.to_variant(MAX_DEPTH).unwrap())
            })
            .collect())
    }

    fn lookup_accounts(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<(String, String)>> {
        let mut entries: Vec<(String, String)> = self
            .accounts
            .values()
            .filter_map(|account| {
                let name = account.name().ok()?;
                let id = account.id().ok()?;
                Some((name, id))
            })
            .filter(|(name, _)| name.as_str() >= lowerbound)
            .collect();
        entries.sort();
        entries.truncate(limit as usize);
        Ok(entries)
    }

    fn get_account_balances(&self, account: &str, assets: &[String]) -> WalletResult<Vec<Asset>> {
        let account_id = self.account_id(account)?;
        let asset_ids: Vec<String> = if assets.is_empty() {
            let mut ids: Vec<String> = self.assets.keys().cloned().collect();
            ids.extend(
                self.applied
                    .borrow()
                    .assets
                    .keys()
                    .filter(|key| key.starts_with("1.3."))
                    .cloned(),
            );
            ids.sort();
            ids.dedup();
            ids
        } else {
            assets
                .iter()
                .map(|asset| self.asset_id(asset))
                .collect::<WalletResult<_>>()?
        };
        let mut result = Vec::new();
        for asset_id in asset_ids {
            let key = (account_id.clone(), asset_id.clone());
            let applied = self.applied.borrow();
            if let Some(amount) = applied.balances.get(&key).or_else(|| self.balances.get(&key)) {
                if *amount != 0 {
                    result.push(Asset::new(
                        *amount,
                        AssetId::parse(&asset_id)
                            .map_err(|error| WalletError::Parse(error.to_string()))?,
                    ));
                }
            }
        }
        Ok(result)
    }

    fn list_assets(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let applied = self.applied.borrow();
        let mut by_symbol: BTreeMap<String, Variant> = self
            .assets
            .values()
            .filter_map(|asset| {
                let symbol = asset.symbol().ok()?;
                Some((symbol, asset.to_variant(MAX_DEPTH).ok()?))
            })
            .collect();
        for asset in applied.assets.values() {
            if let (Ok(symbol), Ok(variant)) = (asset.symbol(), asset.to_variant(MAX_DEPTH)) {
                by_symbol.insert(symbol, variant);
            }
        }
        let mut entries: Vec<(String, Variant)> = by_symbol
            .into_iter()
            .filter(|(symbol, _)| symbol.as_str() >= lowerbound)
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.truncate(limit as usize);
        Ok(entries.into_iter().map(|(_, variant)| variant).collect())
    }

    fn get_account_count(&self) -> WalletResult<u64> {
        Ok(self.accounts.len() as u64)
    }

    fn get_asset_count(&self) -> WalletResult<u64> {
        Ok(self.assets.len() as u64)
    }

    fn get_limit_orders(&self, a: &str, b: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let a = self.asset_id(a).unwrap_or_else(|_| a.to_string());
        let b = self.asset_id(b).unwrap_or_else(|_| b.to_string());
        let applied = self.applied.borrow();
        let matches = |entry: &Variant| -> bool {
            let obj = match entry.get_object().ok() { Some(o) => o, None => return true };
            let matches_side = |key: &str, first: &str, second: &str| -> bool {
                obj.get(key).and_then(|v| v.as_string().ok())
                    .map(|asset| asset == first || asset == second)
                    .unwrap_or(true)
            };
            matches_side("sell_asset", &a, &b) && matches_side("receive_asset", &a, &b)
        };
        let mut entries: Vec<Variant> = applied.limit_orders.iter().filter(|e| matches(e)).cloned().collect();
        entries.extend(self.limit_orders.iter().filter(|e| matches(e)).cloned());
        Ok(entries.into_iter().take(limit as usize).collect())
    }

    fn get_call_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let a = self.asset_id(a).unwrap_or_else(|_| a.to_string());
        let applied = self.applied.borrow();
        let mut entries: Vec<Variant> = applied.call_orders.clone();
        for entry in &self.call_orders {
            let matches = entry.get_object().ok()
                .and_then(|o| o.get("debt_type"))
                .and_then(|v| v.as_string().ok())
                .map(|debt| debt == a)
                .unwrap_or(true);
            if matches {
                entries.push(entry.clone());
            }
        }
        Ok(entries.into_iter().take(limit as usize).collect())
    }

    fn get_settle_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let a = self.asset_id(a).unwrap_or_else(|_| a.to_string());
        let applied = self.applied.borrow();
        let matches = |entry: &Variant| -> bool {
            entry.get_object().ok()
                .and_then(|o| o.get("balance"))
                .and_then(|v| v.get_object().ok())
                .and_then(|o| o.get("asset_id"))
                .and_then(|v| v.as_string().ok())
                .map(|asset| asset == a.as_str())
                .unwrap_or(true)
        };
        let mut entries: Vec<Variant> = applied.settle_orders.iter().filter(|e| matches(e)).cloned().collect();
        entries.extend(self.settle_orders.iter().filter(|e| matches(e)).cloned());
        Ok(entries.into_iter().take(limit as usize).collect())
    }

    fn get_collateral_bids(&self, _a: &str, limit: u32, _start: u32) -> WalletResult<Vec<Variant>> {
        Ok(self
            .collateral_bids
            .iter()
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn get_account_limit_orders(
        &self,
        _name_or_id: &str,
        _base: &str,
        _quote: &str,
        limit: u32,
        _ostart_id: Option<String>,
        _ostart_price: Option<Variant>,
    ) -> WalletResult<Vec<Variant>> {
        Ok(self
            .limit_orders
            .iter()
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn get_full_accounts(&self, names: &[String], _subscribe: bool) -> WalletResult<Vec<(String, Variant)>> {
        let mut result = Vec::new();
        for name in names {
            let account = self
                .accounts
                .get(name)
                .or_else(|| self.account_by_name(name));
            if let Some(account) = account {
                let id = account.id()?;
                let mut object = MutableVariantObject::new();
                object.set("account", account.to_variant(MAX_DEPTH)?);
                let balances = self.get_account_balances(&id, &[])?;
                object.set(
                    "balances",
                    Variant::array(balances.iter().map(|b| b.to_variant(MAX_DEPTH).unwrap()).collect()),
                );
                object.set("limit_orders", Variant::array(self.limit_orders.clone()));
                result.push((name.clone(), object.as_variant()));
            }
        }
        Ok(result)
    }

    fn get_balance_objects(&self, addrs: &[Address]) -> WalletResult<Vec<Variant>> {
        let wanted: Vec<String> = addrs.iter().map(|address| address.to_string()).collect();
        let mut result = Vec::new();
        // Like the by_owner index: one pass per address, in the order asked.
        for owner in &wanted {
            for object in &self.balance_objects {
                let matches = object
                    .get_object()
                    .ok()
                    .and_then(|object| object.get("owner"))
                    .and_then(|value| value.as_string().ok())
                    .map(|text| &text == owner)
                    .unwrap_or(false);
                if matches {
                    result.push(object.clone());
                }
            }
        }
        Ok(result)
    }

    fn get_witnesses(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        ids.iter()
            .map(|id| self.witness_object_with_votes(id))
            .collect()
    }

    fn get_committee_members(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        Ok(ids
            .iter()
            .map(|id| self.committee_members.get(id).cloned())
            .collect())
    }

    fn lookup_witness_accounts(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<(String, String)>> {
        let applied = self.applied.borrow();
        let mut entries: Vec<(String, String)> = Vec::new();
        for (id, object) in &self.witnesses {
            let Ok(obj) = object.get_object() else { continue };
            let account_id = obj.get("witness_account").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let name = applied
                .accounts
                .get(&account_id)
                .and_then(|account| account.name().ok())
                .or_else(|| self.accounts.get(&account_id).and_then(|account| account.name().ok()))
                .unwrap_or(account_id);
            if name >= lowerbound.to_string() {
                entries.push((name, id.clone()));
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.truncate(limit as usize);
        Ok(entries)
    }

    fn lookup_committee_member_accounts(
        &self,
        lowerbound: &str,
        limit: u32,
    ) -> WalletResult<Vec<(String, String)>> {
        let applied = self.applied.borrow();
        let mut entries: Vec<(String, String)> = Vec::new();
        for (id, object) in &self.committee_members {
            let Ok(obj) = object.get_object() else { continue };
            let account_id = obj.get("committee_member_account").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let name = applied
                .accounts
                .get(&account_id)
                .and_then(|account| account.name().ok())
                .or_else(|| self.accounts.get(&account_id).and_then(|account| account.name().ok()))
                .unwrap_or(account_id);
            if name >= lowerbound.to_string() {
                entries.push((name, id.clone()));
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.truncate(limit as usize);
        Ok(entries)
    }

    fn get_witness_by_account(&self, account_name_or_id: &str) -> WalletResult<Option<Variant>> {
        let account = self.account_id(account_name_or_id)?;
        let id = self
            .witnesses
            .iter()
            .find(|(_, object)| {
                object
                    .get_object()
                    .ok()
                    .and_then(|object| object.get("witness_account"))
                    .and_then(|value| value.as_string().ok())
                    .map(|owner| owner == account)
                    .unwrap_or(false)
            })
            .map(|(id, _)| id.clone());
        match id {
            Some(id) => self.witness_object_with_votes(&id),
            None => Ok(None),
        }
    }

    fn get_committee_member_by_account(
        &self,
        account_name_or_id: &str,
    ) -> WalletResult<Option<Variant>> {
        let account = self.account_id(account_name_or_id)?;
        Ok(self
            .committee_members
            .values()
            .find(|object| {
                object
                    .get_object()
                    .ok()
                    .and_then(|object| object.get("committee_member_account"))
                    .and_then(|value| value.as_string().ok())
                    .map(|owner| owner == account)
                    .unwrap_or(false)
            })
            .cloned())
    }

    fn get_key_references(&self, keys: &[PublicKeyType]) -> WalletResult<Vec<Vec<String>>> {
        let mut result = Vec::new();
        for key in keys {
            let mut accounts = Vec::new();
            for account in self.accounts.values() {
                if account.all_keys().unwrap_or_default().contains(key) {
                    accounts.push(account.id()?);
                }
            }
            result.push(accounts);
        }
        Ok(result)
    }

    fn is_public_key_registered(&self, public_key: &str) -> WalletResult<bool> {
        let key = PublicKeyType::from_base58(public_key)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        Ok(self
            .accounts
            .values()
            .any(|account| account.all_keys().unwrap_or_default().contains(&key)))
    }

    fn get_blinded_balances(&self, commitments: &[String]) -> WalletResult<Vec<String>> {
        let applied = self.applied.borrow();
        Ok(applied.blind_balances.iter()
            .filter(|c| commitments.contains(c))
            .cloned()
            .collect())
    }

    fn verify_authority(&self, tx: &SignedTransaction) -> WalletResult<()> {
        use protocol::types::hash_types::ChainIdType;
        let chain_id = ChainIdType::from_hex(&self.chain_id)
            .map_err(|error| WalletError::Parse(format!("{error:?}")))?;
        let get_active = |id: AccountId| self.authority(&id.to_string(), "active");
        let get_owner = |id: AccountId| self.authority(&id.to_string(), "owner");
        let get_custom = |account: AccountId, op: &Operation| -> Vec<Authority> {
            let applied = self.applied.borrow();
            applied
                .custom_authorities
                .iter()
                .filter(|ca| ca.account == account && custom_authority_applies(ca, op))
                .map(|ca| ca.auth.clone())
                .collect()
        };
        tx
            .verify_authority(&chain_id, &get_active, &get_owner, &get_custom, false, false, 200)
            .map_err(|error| WalletError::Assert(error.to_string()))
    }

    fn get_potential_signatures(&self, tx: &SignedTransaction) -> WalletResult<Vec<PublicKeyType>> {
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        tx.as_transaction().get_required_authorities(
            &mut active,
            &mut owner,
            &mut other,
            false,
        );
        let mut result: Vec<PublicKeyType> = Vec::new();
        for account in active.iter().chain(owner.iter()) {
            for key in self.account_keys(&account.to_string()) {
                let key = from_op_key(&key);
                if !result.contains(&key) {
                    result.push(key);
                }
            }
        }
        {
            let applied = self.applied.borrow();
            for ca in &applied.custom_authorities {
                for op in &tx.transaction.operations {
                    if custom_authority_applies(ca, op) {
                        for account in ca.auth.account_auths.keys() {
                            for key in self.account_keys(&account.to_string()) {
                                if !result.contains(&from_op_key(&key)) {
                                    result.push(from_op_key(&key));
                                }
                            }
                        }
                    }
                }
            }
        }
        for authority in &other {
            for (key, _) in authority.key_auths.iter() {
                let key = from_op_key(key);
                if !result.contains(&key) {
                    result.push(key);
                }
            }
        }
        Ok(result)
    }

    fn get_required_signatures(
        &self,
        tx: &SignedTransaction,
        available_keys: &[PublicKeyType],
    ) -> WalletResult<Vec<PublicKeyType>> {
        let available: FlatSet<PublicKey> =
            available_keys.iter().map(to_op_key).collect();
        let chain_id = protocol::types::hash_types::ChainIdType::from_hex(&self.chain_id)
            .unwrap_or_default();
        let signature_keys = tx.get_signature_keys(&chain_id).unwrap_or_default();
        let get_active = |id: AccountId| self.authority(&id.to_string(), "active");
        let get_owner = |id: AccountId| self.authority(&id.to_string(), "owner");
        let required = protocol::core::transaction::get_required_signatures(
            &tx.transaction.operations,
            &available,
            &signature_keys,
            &get_active,
            &get_owner,
            false,
            false,
            200,
        );
        Ok(required.iter().map(from_op_key).collect())
    }

    fn get_htlc(&self, id: &str) -> WalletResult<Option<Variant>> {
        let applied = self.applied.borrow();
        if let Some(htlc) = applied.htlcs.iter().find(|entry| {
            entry
                .get_object()
                .ok()
                .and_then(|o| o.get("id"))
                .and_then(|v| v.as_string().ok())
                .as_deref()
                == Some(id)
        }) {
            return Ok(Some(htlc.clone()));
        }
        Ok(self.objects.get(id).cloned())
    }

    fn get_account_storage(&self, account: &str, catalog: &str) -> WalletResult<Vec<Variant>> {
        let id = self.account_id(account)?;
        let applied = self.applied.borrow();
        Ok(applied
            .storage
            .iter()
            .filter(|entry| {
                let Variant::Object(obj) = entry else { return false };
                obj.get("account").and_then(|v| v.as_string().ok()).as_deref() == Some(id.as_str())
                    && obj.get("catalog").and_then(|v| v.as_string().ok()).as_deref() == Some(catalog)
            })
            .cloned()
            .collect())
    }

    fn get_account_history(
        &self,
        _name: &str,
        _stop: &str,
        limit: u32,
        _start: &str,
    ) -> WalletResult<Vec<Variant>> {
        let applied = self.applied.borrow();
        let wanted = self.account_id(_name).ok();
        let start_text = _start.to_string();
        let ceiling = if start_text.ends_with(".0") {
            u64::MAX
        } else {
            start_text
                .rsplit('.')
                .next()
                .and_then(|text| text.parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        };
        let mut entries: Vec<Variant> = applied
            .history
            .iter()
            .rev()
            .filter(|entry| {
                let Variant::Object(obj) = *entry else { return true };
                let instance = obj
                    .get("id")
                    .and_then(|v| v.as_string().ok())
                    .and_then(|text| text.rsplit('.').next().and_then(|n| n.parse::<u64>().ok()))
                    .unwrap_or(0);
                if ceiling != u64::MAX && instance >= ceiling {
                    return false;
                }
                let Some(wanted) = &wanted else { return true };
                entry_has_account(entry, wanted)
            })
            .cloned()
            .collect();
        entries.extend(self.history.iter().cloned());
        Ok(entries.into_iter().take(limit as usize).collect())
    }

    fn get_relative_account_history(
        &self,
        _name: &str,
        _stop: u32,
        limit: u32,
        _start: u32,
    ) -> WalletResult<Vec<Variant>> {
        let applied = self.applied.borrow();
        let wanted = self.account_id(_name).ok();
        let start_text = _start.to_string();
        let ceiling = if start_text.ends_with(".0") {
            u64::MAX
        } else {
            start_text
                .rsplit('.')
                .next()
                .and_then(|text| text.parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        };
        let mut entries: Vec<Variant> = applied
            .history
            .iter()
            .rev()
            .filter(|entry| {
                let Variant::Object(obj) = *entry else { return true };
                let instance = obj
                    .get("id")
                    .and_then(|v| v.as_string().ok())
                    .and_then(|text| text.rsplit('.').next().and_then(|n| n.parse::<u64>().ok()))
                    .unwrap_or(0);
                if ceiling != u64::MAX && instance >= ceiling {
                    return false;
                }
                let Some(wanted) = &wanted else { return true };
                entry_has_account(entry, wanted)
            })
            .cloned()
            .collect();
        entries.extend(self.history.iter().cloned());
        Ok(entries.into_iter().take(limit as usize).collect())
    }

    fn get_account_history_by_operations(
        &self,
        account: &str,
        operation_types: &[u16],
        start: u32,
        limit: u32,
    ) -> WalletResult<crate::results::AccountHistoryOperationDetail> {
        use crate::objects::JsonObject;
        let wanted = self.account_id(account)?;
        let applied = self.applied.borrow();
        let mut entries: Vec<Variant> = applied.history.clone();
        entries.extend(self.history.iter().cloned());
        let mut details = Vec::new();
        for entry in entries {
            let obj = entry.get_object()?;
            let op_tag = obj
                .get("op_name")
                .and_then(|v| v.as_string().ok())
                .unwrap_or_default();
            let which = protocol::core::operations::Operation::all_variants()
                .into_iter()
                .find(|op| op.variant_name() == op_tag)
                .map(|op| op.which() as u16)
                .unwrap_or(u16::MAX);
            if !operation_types.is_empty() && !operation_types.contains(&which) {
                continue;
            }
            let op_account = obj
                .get("account")
                .and_then(|value| value.as_string().ok())
                .unwrap_or_default();
            let matches_account = self.account_id(&op_account).map(|id| id == wanted).unwrap_or(false)
                || op_account == wanted;
            if !matches_account {
                continue;
            }
            let mut full = MutableVariantObject::from(obj.clone());
            if full.get("block_time").is_none() {
                full.set("block_time", Variant::string(&iso_time(1_500_000_000)));
            }
            if full.get("transaction_id").is_none() {
                full.set("transaction_id", Variant::string(""));
            }
            let op_obj = crate::objects::OperationHistoryObject::from_variant(&full.as_variant())?;
            let description = crate::results::history_operation(&op_obj)
                .map(|op| {
                    crate::operation_printer::OperationPrinter {
                        context: self,
                        result: full.get("result"),
                        block_num: op_obj.block_num().unwrap_or(1),
                        last_irreversible_block_num: 0,
                    }
                    .print(&op)
                    .description
                })
                .unwrap_or_default();
            details.push(crate::results::OperationDetailEx {
                memo: String::new(),
                description,
                op: op_obj,
                transaction_id: full
                    .get("transaction_id")
                    .and_then(|v| v.as_string().ok())
                    .unwrap_or_default(),
            });
        }
        let total_count = details.len() as u32;
        let page: Vec<_> = details
            .into_iter()
            .skip(start as usize)
            .take(limit as usize)
            .collect();
        let result_count = page.len() as u32;
        Ok(crate::results::AccountHistoryOperationDetail {
            total_count,
            result_count,
            details: page,
        })
    }

    fn get_market_history(
        &self,
        _a: &str,
        _b: &str,
        _bucket: u32,
        _start: u32,
        _end: u32,
    ) -> WalletResult<Vec<Variant>> {
        Ok(Vec::new())
    }

    fn get_block(&self, num: u32) -> WalletResult<Option<Variant>> {
        Ok(self.blocks.get(&num).cloned())
    }

    fn get_order_book(&self, base: &str, quote: &str, _limit: u32) -> WalletResult<Variant> {
        let base = self.get_asset_object(base)?;
        let quote = self.get_asset_object(quote)?;
        let mut object = MutableVariantObject::new();
        object.set("base", base.to_variant(MAX_DEPTH)?);
        object.set("quote", quote.to_variant(MAX_DEPTH)?);
        object.set("bids", Variant::array(Vec::new()));
        object.set("asks", Variant::array(Vec::new()));
        Ok(object.as_variant())
    }

    fn broadcast_transaction(&self, tx: &SignedTransaction) -> WalletResult<()> {
        if let Some(error) = &self.broadcast_error {
            return Err(WalletError::BroadcastFailed(error.clone()));
        }
        self.broadcasts.borrow_mut().push(tx.clone());
        apply_transaction(self, tx);
        Ok(())
    }

    fn get_current_fees(&self) -> WalletResult<FeeSchedule> {
        Ok(self.fees.clone())
    }

    fn get_maximum_time_until_expiration(&self) -> WalletResult<u32> {
        Ok(self.max_expiration)
    }

    fn network_add_nodes(&self, _nodes: &[String]) -> WalletResult<()> {
        if self.network_enabled {
            Ok(())
        } else {
            Err(WalletError::Unsupported(
                "network node API is not available".to_string(),
            ))
        }
    }

    fn network_get_connected_peers(&self) -> WalletResult<Vec<Variant>> {
        if self.network_enabled {
            Ok(Vec::new())
        } else {
            Err(WalletError::Unsupported(
                "network node API is not available".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{derive_private_key, public_key_from_secret};

    fn key(secret: &protocol::types::public_key::PublicKeyType) -> String {
        secret.to_base58()
    }

    #[test]
    fn accounts_and_balances_are_queryable() {
        let secret = derive_private_key("BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.0")
            .with_balance("1.2.17", "1.3.0", 1_000_000);
        assert_eq!(node.get_account_id("alice").unwrap(), "1.2.17");
        assert_eq!(node.get_account_id("1.2.17").unwrap(), "1.2.17");
        assert_eq!(node.get_asset_id("BTS").unwrap(), "1.3.0");
        let balances = node.get_account_balances("alice", &[]).unwrap();
        assert_eq!(balances.len(), 1);
        assert_eq!(balances[0].amount.value(), 1_000_000);
        assert!(matches!(
            node.get_account_id("nobody"),
            Err(WalletError::AccountNotFound(_))
        ));
    }

    #[test]
    fn a_missing_chain_key_is_an_error() {
        let node = FixtureNode::new();
        assert!(matches!(
            node.get_asset_id("NOPE"),
            Err(WalletError::AssetNotFound(_))
        ));
    }

    #[test]
    fn broadcasts_are_recorded() {
        let node = FixtureNode::new();
        let tx = SignedTransaction::default();
        node.broadcast_transaction(&tx).unwrap();
        assert_eq!(node.broadcast_transactions().len(), 1);
        let _ = key;
    }
}

#[cfg(test)]
mod scratch_tests {
    use super::*;
    use crate::keys::{derive_private_key, public_key_from_secret};

    #[test]
    fn authority_round_trips_and_keys_are_found() {
        let secret = derive_private_key("BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let node = FixtureNode::new().with_account("1.2.17", "alice", &[public]);
        let account = node.accounts.get("1.2.17").unwrap();
        assert_eq!(account.all_keys().unwrap(), vec![public]);
        let authority = Authority::from_variant(account.get("active").unwrap(), MAX_DEPTH);
        assert!(authority.is_ok(), "{authority:?}");
    }

    #[test]
    fn required_signatures_are_computed() {
        use protocol::asset::asset::Asset;
        use protocol::ops::transfer::TransferOperation;
        use protocol::types::ids::AccountId;
        let secret = derive_private_key("BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let node = FixtureNode::new().with_account("1.2.17", "alice", &[public]);
        let mut tx = SignedTransaction::default();
        tx.transaction.operations.push(protocol::core::operations::Operation::Transfer(
            TransferOperation {
                from: AccountId::new(17).unwrap(),
                to: AccountId::new(18).unwrap(),
                amount: Asset::default(),
                ..TransferOperation::default()
            },
        ));
        let potential = node.get_potential_signatures(&tx).unwrap();
        assert_eq!(potential, vec![public]);
        let required = node.get_required_signatures(&tx, &potential).unwrap();
        assert_eq!(required, vec![public]);
    }
    #[test]
    fn broadcast_applies_account_upgrade_and_transfer() {
        use protocol::asset::asset::{Asset, Price};
        use protocol::auth::account::AccountUpgradeOperation;
        use protocol::core::operations::Operation;
        use protocol::ops::transfer::TransferOperation;
        use protocol::types::ids::AccountId;

        let secret = derive_private_key("BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let mut node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_account("1.2.18", "bob", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.0");
        node.balances
            .insert(("1.2.17".to_string(), "1.3.0".to_string()), 10_000);
        let mut alice = node.accounts.get("1.2.17").unwrap().clone();
        let mut initial = MutableVariantObject::from(alice.as_object().clone());
        initial.set("membership_expiration_date", Variant::string("2020-01-01T00:00:00"));
        alice = AccountObject::from_variant(&initial.as_variant()).unwrap();
        node.accounts.insert("1.2.17".to_string(), alice);

        let before = node.lookup_account_names(&["alice".to_string()]).unwrap();
        assert_eq!(before.len(), 1);
        let before = AccountObject::from_variant(before[0].as_ref().unwrap()).unwrap();
        assert!(!before.is_lifetime_member().unwrap());

        let mut tx = SignedTransaction::default();
        tx.transaction.operations.push(Operation::AccountUpgrade(
            AccountUpgradeOperation {
                account_to_upgrade: AccountId::new(17).unwrap(),
                upgrade_to_lifetime_member: true,
                ..AccountUpgradeOperation::default()
            },
        ));
        tx.transaction.operations.push(Operation::Transfer(
            TransferOperation {
                from: AccountId::new(17).unwrap(),
                to: AccountId::new(18).unwrap(),
                amount: Asset::new(1_000, AssetId::default()),
                ..TransferOperation::default()
            },
        ));
        node.broadcast_transaction(&tx).unwrap();

        let after = node.lookup_account_names(&["alice".to_string()]).unwrap();
        let after = AccountObject::from_variant(after[0].as_ref().unwrap()).unwrap();
        assert!(after.is_lifetime_member().unwrap());
        assert_ne!(
            before.field_string("membership_expiration_date").unwrap(),
            after.field_string("membership_expiration_date").unwrap()
        );
        let balances = node.get_account_balances("alice", &["1.3.0".to_string()]).unwrap();
        assert_eq!(balances[0].amount.get(), 9_000);
        let bob_balances = node.get_account_balances("bob", &["1.3.0".to_string()]).unwrap();
        assert_eq!(bob_balances[0].amount.get(), 1_000);
        assert_eq!(node.applied.borrow().history.len(), 3);
    }

}
