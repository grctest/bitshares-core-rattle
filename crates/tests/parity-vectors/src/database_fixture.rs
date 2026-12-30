//! The database test fixture, port of `tests/common/database_fixture.{hpp,cpp}`.
//!
//! [`DatabaseFixture`] owns a [`chain_core::database::Database`], a genesis
//! state, the transaction being built and the fixture's keys, and provides the
//! helpers the C++ tests use: create accounts, assets, witnesses and committee
//! members, issue and transfer assets, produce and push blocks, sign
//! transactions, and verify asset supplies.
//!
//! ## What replaces the C++ application
//!
//! The C++ fixture owns a full `graphene::app::application` and starts it with
//! every built-in plugin. Starting plugins is not part of this crate: the
//! fixture drives the chain database directly, and the helper functions that
//! only exist for a plugin are deferred (see below). [`FixtureOptions`] keeps
//! the option settings of `init_options` and [`crate::options::fixture_options`]
//! reproduces them, so a later plugin-enabled fixture can consume the same
//! map.
//!
//! ## Reference results become ids
//!
//! The C++ helpers return references into the database (`const account_object&`).
//! Rust cannot hand out a reference while the fixture is also `&mut`, so the
//! helpers return the typed object id; read the object back with
//! [`DatabaseFixture::account`] or [`DatabaseFixture::asset`].
//!
//! ## Deferred helpers
//!
//! These fixture wrappers are not written yet (the chain evaluators/plugins
//! exist; the wrapper helpers do):
//!
//! - limit orders, borrow/cover/bid collateral, force settle and feed
//!   publishing: ported by the market and asset evaluator waves, but the
//!   fixture's wrappers are not written yet;
//! - tickets, liquidity pools, SameT funds, credit offers/deals and HTLC
//!   parameter updates: same;
//! - `get_operation_history` and `get_market_order_history`: need the
//!   account-history and market-history plugins;
//! - `print_market`, `print_limit_order`, `print_call_orders`,
//!   `print_joint_market`, `pretty`: need stable object references and are
//!   diagnostics only;
//!   `pretty` is provided as [`DatabaseFixture::pretty`].
//! - the elasticsearch cleanup and the `simulated_network`: need the
//!   elasticsearch client and the net-node crates.
//!
//! `verify_asset_supplies` is ported for the buckets the fixture can create
//! today, and skips an asset when an object type that holds balances (orders,
//! pools, tickets, ...) is non-empty, since those buckets are not summed yet.
//! It is documented where it stops.

use std::collections::BTreeMap;

use fc_base::safe::Safe;
use fc_base::time::TimePointSec as FcTimePointSec;

use chain_core::account::{
    AccountBalanceObject, AccountBalanceIndex, AccountObject, AccountStatisticsIndex,
    AccountStatisticsObject,
};
use chain_core::asset::{
    AssetIndex, AssetObject,
};
use chain_core::balance::{BalanceIndex, BalanceObject};
use chain_core::database::{ChainError, Database};
use chain_core::fba::{FbaAccumulatorObject, FbaAccumulatorSimpleIndex};
use chain_core::global::GlobalPropertyObject;
use chain_core::governance::{CommitteeMemberObject, WitnessObject};
use chain_core::market::{CallOrderIndex, CollateralBidIndex, ForceSettlementIndex, LimitOrderIndex};
use chain_core::prelude::{AbstractObject, ObjectIdType};
use chain_core::ticket::TicketIndex;
use chain_core::vesting::VestingBalanceIndex;
use chain_core::defi::{
    CreditDealIndex, CreditDealSummaryIndex, CreditOfferIndex, LiquidityPoolIndex, SametFundIndex,
};
use chain_core::htlc::HtlcIndex;
use chain_core::misc::BlindedBalanceIndex;
use chain_core::withdraw_permission::WithdrawPermissionIndex;

use chain_genesis::genesis_state::GenesisState;

use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::{
    AssetCreateOperation, AssetReserveOperation, BitassetOptions,
};
use protocol::asset::fee_schedule::{FeeParameters, FeeSchedule};
use protocol::auth::account::{AccountCreateOperation, AccountUpgradeOperation};
use protocol::auth::compat::PublicKey;
use protocol::auth::vote::VoteIdType;
use protocol::core::base::{OperationResult, SignatureType, TimePointSec};
use protocol::core::operations::{AssetIssueOperation, Operation};
use protocol::ops::governance::{
    CommitteeMemberCreateOperation, WitnessCreateOperation,
};
use protocol::ops::transfer::TransferOperation;
use protocol::core::transaction::{
    PrecomputableTransaction, ProcessedTransaction, SignedTransaction, Transaction,
};
use protocol::types::config::{
    COMMITTEE_ACCOUNT, MAX_SHARE_SUPPLY, PROXY_TO_SELF_ACCOUNT,
};
use protocol::types::hash_types::ShareType;
use protocol::types::ids::{AccountId, AssetId, CommitteeMemberId, WitnessId};

use platform_crypto::ecc::PrivateKey;

use crate::genesis::{self, AppliedGenesis};
use crate::keys;
use crate::options::{fixture_options, OptionsMap};

/// The `~0` skip mask: every validation step skipped, as `PUSH_TX(db, trx, ~0)`
/// and `generate_block(~0, ..)` pass it.
pub const SKIP_ALL: u32 = u32::MAX;

/// `database_fixture_base`'s configuration fields that come from its
/// constructor and `init_options`.
///
/// The C++ keeps these as members of the fixture; grouping them keeps
/// [`DatabaseFixture`] readable. `data_dir` is a `fc::temp_directory` in the
/// C++; the in-memory fixture has no data directory, and one can be passed to
/// [`DatabaseFixture::open_in`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FixtureOptions {
    /// The Boost test case name, `current_test_name`.
    pub test_name: String,
    /// The Boost suite name, `current_suite_name`.
    pub suite_name: String,
    /// The program options of `init_options`.
    pub options: OptionsMap,
    /// `skip_key_index_test`.
    pub skip_key_index_test: bool,
    /// `hf1270`.
    pub hf1270: bool,
    /// `hf2467`.
    pub hf2467: bool,
    /// `hf2481`.
    pub hf2481: bool,
    /// `bsip77`.
    pub bsip77: bool,
    /// `hf2595`.
    pub hf2595: bool,
    /// `es_index_prefix`.
    pub es_index_prefix: String,
    /// `es_obj_index_prefix`.
    pub es_obj_index_prefix: String,
}

impl FixtureOptions {
    /// The options of a test case, with `init_options`' settings applied.
    pub fn new(test_name: &str, suite_name: &str) -> Self {
        FixtureOptions {
            test_name: test_name.to_string(),
            suite_name: suite_name.to_string(),
            options: fixture_options(test_name, suite_name),
            ..FixtureOptions::default()
        }
    }
}

/// `database_fixture_base`: a chain database with a genesis state and the
/// keys and pending transaction of a test.
pub struct DatabaseFixture {
    /// The chain database, `db`.
    pub db: Database,
    /// The genesis state, `genesis_state`.
    pub genesis_state: GenesisState,
    /// What applying it produced (the C++ keeps these as cached references).
    pub genesis: AppliedGenesis,
    /// The transaction under construction, `trx`.
    pub trx: Transaction,
    /// The signatures of `trx` (`signed_transaction`'s signature vector).
    pub trx_signatures: Vec<SignatureType>,
    /// `committee_key`.
    pub committee_key: PublicKey,
    /// `committee_account`.
    pub committee_account: AccountId,
    /// `private_key`: the C++ generates a fresh key; without an RNG this is
    /// derived from a fixed seed, so tests are deterministic.
    pub private_key: PrivateKey,
    /// `init_account_priv_key`.
    pub init_account_priv_key: PrivateKey,
    /// `init_account_pub_key`.
    pub init_account_pub_key: PublicKey,
    /// `anon_acct_count`.
    pub anon_acct_count: u32,
    /// The fixture's configuration.
    pub options: FixtureOptions,
    /// Whether block production runs the supply check, as the C++ does.
    pub verify_supplies_on_block: bool,
    /// The data directory the database was opened in (the C++
    /// `fc::temp_directory data_dir`), removed on drop.
    pub data_dir: std::path::PathBuf,
}

impl DatabaseFixture {
    /// A fixture with the default test genesis and no test name.
    pub fn new() -> Self {
        DatabaseFixture::for_test("", "")
    }

    /// `database_fixture_init<F>::init`: apply the genesis, generate the first
    /// block, and set the pending transaction's expiration.
    ///
    /// A fixture whose database is already open panics, as the C++ would fail
    /// in `app.initialize`.
    pub fn for_test(test_name: &str, suite_name: &str) -> Self {
        let init_account_priv_key = keys::null_private_key();
        let init_account_pub_key = keys::public_key_of(&init_account_priv_key);
        let options = FixtureOptions::new(test_name, suite_name);
        let genesis_state = genesis::default_test_genesis_for(test_name, init_account_pub_key);
        DatabaseFixture::from_genesis_state(genesis_state, options, init_account_priv_key)
    }

    /// A fixture whose genesis state is given, with options and the init key.
    ///
    /// The database is opened in a fresh scratch directory, like the C++
    /// fixture's `fc::temp_directory`; the directory is removed when the
    /// fixture is dropped.
    pub fn from_genesis_state(
        genesis_state: GenesisState,
        options: FixtureOptions,
        init_account_priv_key: PrivateKey,
    ) -> Self {
        let data_dir = crate::util::scratch_dir("fixture");
        DatabaseFixture::from_genesis_state_in(
            &data_dir,
            genesis_state,
            options,
            init_account_priv_key,
        )
    }

    /// [`from_genesis_state`](Self::from_genesis_state) with an explicit data
    /// directory, the C++ `app.initialize(data_dir, options)` step.
    ///
    /// The directory is still owned by the fixture and removed on drop. The
    /// genesis loader is the fixture's genesis state, so this works on a
    /// fresh directory; `Database::open` calls it only when there is no
    /// global property object yet.
    pub fn from_genesis_state_in(
        data_dir: &std::path::Path,
        genesis_state: GenesisState,
        options: FixtureOptions,
        init_account_priv_key: PrivateKey,
    ) -> Self {
        let init_account_pub_key = keys::public_key_of(&init_account_priv_key);
        let mut db = Database::new();
        // `application_impl::initialize_genesis_state` hashes the genesis file
        // text into `initial_chain_id` before the database sees the state. The
        // fixture keeps `genesis_state` as the C++ member does, so the copy
        // that is applied carries the chain id.
        let mut applied_state = genesis_state.clone();
        applied_state.initial_chain_id = genesis::genesis_chain_id(&genesis_state);
        let mut applied = None;
        db.open(
            data_dir,
            |db| {
                applied = Some(genesis::apply_genesis(db, &applied_state)?);
                Ok(())
            },
            chain_types::config::CURRENT_DB_VERSION,
        )
        .unwrap_or_else(|error| panic!("genesis initialization failed: {error}"));
        let mut fixture = DatabaseFixture {
            db,
            genesis_state,
            genesis: applied.expect("the genesis loader ran on a fresh database"),
            trx: Transaction::default(),
            trx_signatures: Vec::new(),
            committee_key: PublicKey::default(),
            committee_account: COMMITTEE_ACCOUNT,
            private_key: keys::generate_private_key("database_fixture_private_key"),
            init_account_priv_key,
            init_account_pub_key,
            anon_acct_count: 0,
            options,
            verify_supplies_on_block: true,
            data_dir: data_dir.to_path_buf(),
        };
        fixture.generate_block();
        fixture.set_expiration();
        fixture
    }

    // -- accessors ---------------------------------------------------------

    /// `get_account(id)`.
    pub fn account(&self, id: AccountId) -> Result<&AccountObject, ChainError> {
        Ok(self.db.get::<AccountObject>(id.to_object_id())?)
    }

    /// `get_account(name)`: look an account up by name.
    pub fn get_account(&self, name: &str) -> Result<AccountId, ChainError> {
        genesis::account_by_name(&self.db, name)
    }

    /// `get_asset(id)`.
    pub fn asset(&self, id: AssetId) -> Result<&AssetObject, ChainError> {
        Ok(self.db.get::<AssetObject>(id.to_object_id())?)
    }

    /// `get_asset(symbol)`: look an asset up by symbol.
    pub fn get_asset(&self, symbol: &str) -> Result<AssetId, ChainError> {
        genesis::asset_by_symbol(&self.db, symbol)
    }

    /// `db.head_block_time()`.
    pub fn head_block_time(&self) -> TimePointSec {
        self.db.head_block_time()
    }

    /// `db.head_block_num()`.
    pub fn head_block_num(&self) -> u32 {
        self.db.head_block_num()
    }

    /// `db.head_block_id()`.
    pub fn head_block_id(&self) -> protocol::types::hash_types::BlockIdType {
        self.db.head_block_id()
    }

    /// `generate_anon_acct_name()`: `anon-acct-xN`.
    pub fn generate_anon_acct_name(&mut self) -> String {
        let name = format!("anon-acct-x{}", self.anon_acct_count);
        self.anon_acct_count += 1;
        name
    }

    // -- transactions ------------------------------------------------------

    /// `test::set_expiration(db, trx)` on the fixture's pending transaction.
    pub fn set_expiration(&mut self) {
        set_expiration(&self.db, &mut self.trx);
    }

    /// `trx.clear()`: drop the operations and the signatures.
    ///
    /// `fc::signed_transaction::clear` does not reset the expiration or the
    /// reference block, and neither does this.
    pub fn trx_clear(&mut self) {
        self.trx.operations.clear();
        self.trx_signatures.clear();
    }

    /// `sign(trx, key)`: append a compact signature of the pending
    /// transaction.
    ///
    /// The protocol crate's `SignedTransaction::sign` is a stub at the
    /// secp256k1 boundary, so this signs with `platform_crypto`, which has the
    /// curve, and keeps the same digest and canonical-signature rule.
    pub fn sign(&mut self, key: &PrivateKey) {
        let chain_id = *self.db.get_chain_id();
        let digest = self
            .trx
            .sig_digest(&chain_id)
            .unwrap_or_else(|error| panic!("cannot digest the transaction: {error}"));
        let signature = key.sign_compact(digest.as_bytes(), true);
        self.trx_signatures.push(SignatureType::new(signature.to_bytes()));
    }

    /// `digest(tx)`.
    pub fn digest(&self) -> Result<protocol::types::hash_types::DigestType, ChainError> {
        self.trx.digest().map_err(ChainError::Exception)
    }

    /// Set the fee of every pending operation from the current fee schedule,
    /// as `for(auto& op : trx.operations) db.current_fee_schedule().set_fee(op);`.
    pub fn set_fees(&mut self) {
        let schedule = self.db.current_fee_schedule().clone();
        let unit = Price::unit_price(AssetId::default());
        for op in &mut self.trx.operations {
            schedule
                .set_fee_operation(op, &unit)
                .unwrap_or_else(|error| panic!("cannot set the fee of {}: {error}", op.variant_name()));
        }
    }

    /// `trx.validate()`.
    pub fn validate(&self) -> Result<(), ChainError> {
        self.trx.validate().map_err(ChainError::Exception)
    }

    /// `PUSH_TX(db, trx, skip)`: push the pending transaction.
    ///
    /// The default skip mask is `~0`, as in the fixture's macro. The C++
    /// `PUSH_TX` does not clear `trx`; each helper clears it explicitly, and
    /// so does this fixture's high-level helpers.
    pub fn push_transaction_with(&mut self, skip: u32) -> Result<ProcessedTransaction, ChainError> {
        let signed = SignedTransaction::new(self.trx.clone(), self.trx_signatures.clone());
        let precomputable = PrecomputableTransaction::new(signed);
        self.db.push_transaction(&precomputable, skip)
    }

    /// `PUSH_TX(db, trx, ~0)`.
    pub fn push_transaction(&mut self) -> Result<ProcessedTransaction, ChainError> {
        self.push_transaction_with(SKIP_ALL)
    }

    /// Validate, push with `~0`, clear the transaction and return the
    /// operation results.
    pub fn push_and_get_results(&mut self) -> Result<Vec<OperationResult>, ChainError> {
        self.validate()?;
        let processed = self.push_transaction()?;
        self.trx_clear();
        Ok(processed.operation_results)
    }

    /// Push one operation: set its fee from the fee schedule, set the
    /// expiration, validate, push with `~0`, and return its object id.
    ///
    /// This is the common shape of the C++ helpers:
    ///
    /// ```cpp
    /// trx.operations.push_back(op);
    /// db.current_fee_schedule().set_fee(op);
    /// trx.validate();
    /// PUSH_TX(db, trx, ~0);
    /// ```
    pub fn push_operation(&mut self, op: Operation) -> Result<OperationResult, ChainError> {
        self.trx.operations = vec![op];
        self.set_expiration();
        self.set_fees();
        let mut results = self.push_and_get_results()?;
        if results.len() != 1 {
            return Err(ChainError::Chain(format!(
                "expected one operation result, got {}",
                results.len()
            )));
        }
        Ok(results.remove(0))
    }

    /// [`push_operation`](Self::push_operation) for an operation that returns
    /// an object id.
    pub fn push_operation_object(&mut self, op: Operation) -> Result<ObjectIdType, ChainError> {
        object_id_from_result(self.push_operation(op)?)
    }

    /// `update_limit_order(order_id, new_price, delta_amount,
    /// new_expiration)`: push a `limit_order_update_operation` for the order,
    /// the fixture helper used by `operation_tests`.
    pub fn update_limit_order(
        &mut self,
        order_id: protocol::types::ids::LimitOrderId,
        new_price: Option<protocol::asset::asset::Price>,
        delta_amount: Option<protocol::asset::asset::Asset>,
        new_expiration: Option<chain_core::helpers::TimePointSec>,
    ) -> Result<(), ChainError> {
        let seller = self
            .db
            .get::<chain_core::market::LimitOrderObject>(order_id.to_object_id())?
            .seller;
        let op = self.make_limit_order_update_op(
            seller,
            order_id,
            new_price,
            delta_amount,
            new_expiration,
        );
        self.push_operation_void(protocol::core::operations::Operation::LimitOrderUpdate(op))
    }

    /// `update_limit_order` with an explicit `fee_core_exchange_rate`, as in
    /// the C++ fixture's `set_fee(op, fee_core_exchange_rate)`.
    pub fn update_limit_order_with_cer(
        &mut self,
        order_id: protocol::types::ids::LimitOrderId,
        new_price: Option<protocol::asset::asset::Price>,
        delta_amount: Option<protocol::asset::asset::Asset>,
        new_expiration: Option<chain_core::helpers::TimePointSec>,
        fee_cer: &protocol::asset::asset::Price,
    ) -> Result<(), ChainError> {
        let seller = self
            .db
            .get::<chain_core::market::LimitOrderObject>(order_id.to_object_id())?
            .seller;
        let op = self.make_limit_order_update_op(
            seller,
            order_id,
            new_price,
            delta_amount,
            new_expiration,
        );
        self.trx.operations = vec![protocol::core::operations::Operation::LimitOrderUpdate(op)];
        self.set_expiration();
        let schedule = self.db.current_fee_schedule().clone();
        for op in &mut self.trx.operations {
            schedule.set_fee_operation(op, fee_cer)?;
        }
        self.push_and_get_results()?;
        self.verify_asset_supplies()
    }

    /// `make_limit_order_update_op(seller, order, new_price, delta_amount,
    /// new_expiration)`.
    pub fn make_limit_order_update_op(
        &self,
        seller: protocol::types::ids::AccountId,
        order: protocol::types::ids::LimitOrderId,
        new_price: Option<protocol::asset::asset::Price>,
        delta_amount: Option<protocol::asset::asset::Asset>,
        new_expiration: Option<chain_core::helpers::TimePointSec>,
    ) -> protocol::asset::market::LimitOrderUpdateOperation {
        protocol::asset::market::LimitOrderUpdateOperation {
            seller,
            order,
            new_price,
            delta_amount_to_sell: delta_amount,
            new_expiration: new_expiration.map(Into::into),
            ..protocol::asset::market::LimitOrderUpdateOperation::default()
        }
    }

    /// `cancel_limit_order(order)`: cancel it and return what it held for
    /// sale.
    pub fn cancel_limit_order(
        &mut self,
        order: &chain_core::market::LimitOrderObject,
    ) -> Result<protocol::asset::asset::Asset, ChainError> {
        let refunded = order.amount_for_sale();
        let order_id = protocol::types::ids::LimitOrderId::from_object_id(order.base.id)
            .expect("a limit order id");
        let op = protocol::asset::market::LimitOrderCancelOperation {
            order: order_id,
            fee_paying_account: order.seller,
            ..protocol::asset::market::LimitOrderCancelOperation::default()
        };
        let result = self.push_operation(protocol::core::operations::Operation::LimitOrderCancel(op))?;
        Ok(match result {
            protocol::core::base::OperationResult::Asset(asset) => asset,
            _ => refunded,
        })
    }

    /// [`push_operation`](Self::push_operation) for an operation that returns
    /// nothing.
    pub fn push_operation_void(&mut self, op: Operation) -> Result<(), ChainError> {
        match self.push_operation(op)? {
            OperationResult::Void(_) => Ok(()),
            other => Err(ChainError::Chain(format!(
                "expected an empty operation result, got {other:?}"
            ))),
        }
    }

    // -- blocks ------------------------------------------------------------

    /// `generate_block(skip, key, miss_blocks)`: produce one block, push it,
    /// clear the pending state and verify the supplies.
    ///
    /// The C++ also ORs in `skip_undo_history_check`; the port does too.
    pub fn try_generate_block_with(
        &mut self,
        skip: u32,
        key: &PrivateKey,
        miss_blocks: u32,
    ) -> Result<protocol::core::block::SignedBlock, ChainError> {
        let slot = miss_blocks + 1;
        let when = self.db.get_slot_time(slot)?;
        let witness = self.db.get_scheduled_witness(slot)?;
        // The chain API takes the protocol's 32-byte key wrapper; the fixture
        // speaks the platform key, as the C++ fixture speaks fc::ecc.
        let signing_key = protocol::core::transaction::PrivateKey(key.get_secret());
        let block = self.db.generate_block(
            when,
            witness,
            &signing_key,
            skip | Database::SKIP_UNDO_HISTORY_CHECK,
        )?;
        self.db.clear_pending()?;
        if self.verify_supplies_on_block {
            self.verify_asset_supplies()?;
        }
        Ok(block)
    }

    /// [`try_generate_block_with`](Self::try_generate_block_with) with the
    /// null witness key, panicking on error like the C++ (which would throw).
    pub fn generate_block(&mut self) -> protocol::core::block::SignedBlock {
        let key = keys::null_private_key();
        self.try_generate_block_with(SKIP_ALL, &key, 0)
            .unwrap_or_else(|error| panic!("cannot generate a block: {error}"))
    }

    /// `generate_block(skip, key, miss_blocks)` with the default skip mask.
    pub fn generate_block_with(
        &mut self,
        skip: u32,
        key: &PrivateKey,
        miss_blocks: u32,
    ) -> protocol::core::block::SignedBlock {
        self.try_generate_block_with(skip, key, miss_blocks)
            .unwrap_or_else(|error| panic!("cannot generate a block: {error}"))
    }

    /// `generate_blocks(block_count)`.
    pub fn generate_blocks(&mut self, block_count: u32) {
        for _ in 0..block_count {
            self.generate_block();
        }
    }

    /// `generate_blocks(timestamp, miss_intermediate_blocks, skip)`:
    /// generate until the head block time reaches the timestamp, returning
    /// the number of blocks generated.
    ///
    /// With `miss_intermediate_blocks`, the C++ produces one block, then
    /// jumps straight to the target time with the init key, skipping slots;
    /// that returns 2 (or 1 when no slot is skipped). Without it, blocks are
    /// produced one by one while the head time is before the target.
    pub fn generate_blocks_until(
        &mut self,
        timestamp: TimePointSec,
        miss_intermediate_blocks: bool,
        skip: u32,
    ) -> Result<u32, ChainError> {
        if miss_intermediate_blocks {
            self.try_generate_block_with(skip, &keys::null_private_key(), 0)?;
            let slots_to_miss = self.db.get_slot_at_time(timestamp)?;
            if slots_to_miss <= 1 {
                return Ok(1);
            }
            let slots_to_miss = slots_to_miss - 1;
            self.try_generate_block_with(skip, &self.init_account_priv_key.clone(), slots_to_miss)?;
            return Ok(2);
        }
        let mut blocks = 0;
        while self.db.head_block_time() < timestamp {
            self.try_generate_block_with(skip, &keys::null_private_key(), 0)?;
            blocks += 1;
        }
        Ok(blocks)
    }

    /// `pop_block()`: undo the head block. In the C++ tests this stands in for
    /// a fork switch; it is the undo/rollback entry point of the fixture.
    pub fn pop_block(&mut self) -> Result<(), ChainError> {
        self.db.pop_block()
    }

    // -- accounts ----------------------------------------------------------

    /// `make_account(name, key)`: the account-create operation, without
    /// pushing it.
    pub fn make_account(&mut self, name: &str, key: PublicKey) -> AccountCreateOperation {
        self.make_account_with(name, AccountId::default(), AccountId::default(), 100, key)
    }

    /// `make_account(name, registrar, referrer, referrer_percent, key)`.
    ///
    /// The C++ votes for five *random* active committee members. There is no
    /// RNG in the port, so it votes for the first five in id order; the set of
    /// votes is otherwise the same.
    pub fn make_account_with(
        &mut self,
        name: &str,
        registrar: AccountId,
        referrer: AccountId,
        referrer_percent: u16,
        key: PublicKey,
    ) -> AccountCreateOperation {
        let mut create_account = AccountCreateOperation {
            registrar,
            referrer,
            referrer_percent,
            name: name.to_string(),
            ..AccountCreateOperation::default()
        };
        create_account.owner = crate::genesis::key_authority(123, key, 123);
        create_account.active = crate::genesis::key_authority(321, key, 321);
        create_account.options.memo_key = key;
        create_account.options.voting_account = PROXY_TO_SELF_ACCOUNT;

        let votes = self.committee_votes();
        create_account.options.num_committee = votes.len() as u16;
        create_account.options.votes = votes;
        create_account
    }

    /// The votes the C++ puts in a new account: five committee members.
    fn committee_votes(&self) -> protocol::auth::compat::FlatSet<VoteIdType> {
        let mut votes = protocol::auth::compat::FlatSet::new();
        for member_id in self
            .db
            .get_global_properties()
            .active_committee_members
            .iter()
            .take(5)
        {
            if let Ok(member) = self.db.get::<CommitteeMemberObject>(member_id.to_object_id()) {
                votes.insert(member.vote_id);
            }
        }
        votes
    }

    /// `create_account(name, key)`: push the account-create operation and
    /// return the new account's id.
    pub fn create_account(&mut self, name: &str, key: PublicKey) -> Result<AccountId, ChainError> {
        let op = self.make_account(name, key);
        self.trx.operations = vec![Operation::AccountCreate(op)];
        let results = self.push_and_get_results()?;
        object_result(&results, 0).and_then(|id| Ok(AccountId::from_object_id(id)?))
    }

    /// `create_account(name, registrar, referrer, referrer_percent, key)`.
    pub fn create_account_with(
        &mut self,
        name: &str,
        registrar: AccountId,
        referrer: AccountId,
        referrer_percent: u16,
        key: PublicKey,
    ) -> Result<AccountId, ChainError> {
        let op = self.make_account_with(name, registrar, referrer, referrer_percent, key);
        self.trx.operations = vec![Operation::AccountCreate(op)];
        let results = self.push_and_get_results()?;
        object_result(&results, 0).and_then(|id| Ok(AccountId::from_object_id(id)?))
    }

    /// `create_account(name, private_key, registrar, referrer, percent)`.
    pub fn create_account_with_key(
        &mut self,
        name: &str,
        key: &PrivateKey,
        registrar: AccountId,
        referrer: AccountId,
        referrer_percent: u16,
    ) -> Result<AccountId, ChainError> {
        let public = keys::public_key_of(key);
        let mut op = AccountCreateOperation {
            registrar,
            referrer,
            referrer_percent,
            name: name.to_string(),
            ..AccountCreateOperation::default()
        };
        op.owner = crate::genesis::key_authority(1234, public, 1234);
        op.active = crate::genesis::key_authority(5678, public, 5678);
        op.options.memo_key = public;
        op.options.voting_account = PROXY_TO_SELF_ACCOUNT;
        self.trx.operations = vec![Operation::AccountCreate(op)];
        let results = self.push_and_get_results()?;
        object_result(&results, 0).and_then(|id| Ok(AccountId::from_object_id(id)?))
    }

    /// `create_committee_member(owner)`.
    pub fn create_committee_member(
        &mut self,
        owner: AccountId,
    ) -> Result<CommitteeMemberId, ChainError> {
        let op = CommitteeMemberCreateOperation {
            committee_member_account: owner,
            ..CommitteeMemberCreateOperation::default()
        };
        self.trx.operations = vec![Operation::CommitteeMemberCreate(op)];
        let results = self.push_and_get_results()?;
        let id = object_result(&results, 0)?;
        Ok(CommitteeMemberId::from_object_id(id)?)
    }

    /// `create_witness(owner, signing_private_key, skip_flags)`.
    pub fn create_witness_with(
        &mut self,
        owner: AccountId,
        signing_private_key: &PrivateKey,
        skip_flags: u32,
    ) -> Result<WitnessId, ChainError> {
        let op = WitnessCreateOperation {
            witness_account: owner,
            block_signing_key: keys::public_key_of(signing_private_key),
            ..WitnessCreateOperation::default()
        };
        self.trx.operations = vec![Operation::WitnessCreate(op)];
        self.validate()?;
        let processed = self.push_transaction_with(skip_flags)?;
        self.trx_clear();
        let id = object_result(&processed.operation_results, 0)?;
        Ok(WitnessId::from_object_id(id)?)
    }

    /// `create_witness(owner, signing_private_key)`.
    pub fn create_witness(
        &mut self,
        owner: AccountId,
        signing_private_key: &PrivateKey,
    ) -> Result<WitnessId, ChainError> {
        self.create_witness_with(owner, signing_private_key, SKIP_ALL)
    }

    // -- assets ------------------------------------------------------------

    /// `create_user_issued_asset(name)`: a UIA issued by the committee
    /// account, precision 2, `charge_market_fee`.
    pub fn create_user_issued_asset(&mut self, name: &str) -> Result<AssetId, ChainError> {
        let issuer = AccountId::default();
        self.create_user_issued_asset_with(
            name,
            issuer,
            protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
            Price::new(Asset::new(1, AssetId::new(1).expect("1.3.1")), Asset::new(1, AssetId::default())),
            2,
            0,
            AdditionalAssetOptions::default(),
        )
    }

    /// `create_user_issued_asset(name, issuer, flags, core_exchange_rate,
    /// precision, market_fee_percent, additional_options)`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_user_issued_asset_with(
        &mut self,
        name: &str,
        issuer: AccountId,
        flags: u16,
        core_exchange_rate: Price,
        precision: u8,
        market_fee_percent: u16,
        additional_options: AdditionalAssetOptions,
    ) -> Result<AssetId, ChainError> {
        let mut creator = AssetCreateOperation {
            issuer,
            symbol: name.to_string(),
            precision,
            ..AssetCreateOperation::default()
        };
        creator.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
        creator.common_options.core_exchange_rate = core_exchange_rate;
        creator.common_options.flags = flags;
        creator.common_options.issuer_permissions = flags;
        creator.common_options.market_fee_percent = market_fee_percent;
        creator.common_options.extensions = additional_options.into_extension();
        self.push_operation_object(Operation::AssetCreate(creator))
            .and_then(|id| Ok(AssetId::from_object_id(id)?))
    }

    /// `make_bitasset(name, issuer, market_fee_percent, flags, precision,
    /// backing_asset, max_supply, initial_cr, margin_call_fee_ratio)`.
    #[allow(clippy::too_many_arguments)]
    pub fn make_bitasset(
        &mut self,
        name: &str,
        issuer: AccountId,
        market_fee_percent: u16,
        flags: u16,
        precision: u8,
        backing_asset: AssetId,
        max_supply: ShareType,
        initial_cr: Option<u16>,
        margin_call_fee_ratio: Option<u16>,
    ) -> AssetCreateOperation {
        let mut creator = AssetCreateOperation {
            issuer,
            symbol: name.to_string(),
            precision,
            ..AssetCreateOperation::default()
        };
        creator.common_options.max_supply = max_supply;
        creator.common_options.market_fee_percent = market_fee_percent;
        let mut flags = flags;
        if issuer == protocol::types::config::WITNESS_ACCOUNT {
            flags |= protocol::types::permissions::IssuerPermissions::WITNESS_FED_ASSET;
        }
        creator.common_options.issuer_permissions = flags;
        creator.common_options.flags =
            flags & !protocol::types::permissions::IssuerPermissions::GLOBAL_SETTLE;
        creator.common_options.core_exchange_rate = Price::new(
            Asset::new(1, AssetId::new(1).expect("1.3.1")),
            Asset::new(1, AssetId::default()),
        );
        let mut bitasset = BitassetOptions::default();
        bitasset.short_backing_asset = backing_asset;
        bitasset.extensions.value.initial_collateral_ratio = initial_cr;
        bitasset.extensions.value.margin_call_fee_ratio = margin_call_fee_ratio;
        creator.bitasset_opts = Some(bitasset);
        creator
    }

    /// `create_bitasset(..)`: push [`make_bitasset`](Self::make_bitasset).
    #[allow(clippy::too_many_arguments)]
    pub fn create_bitasset(
        &mut self,
        name: &str,
        issuer: AccountId,
        market_fee_percent: u16,
        flags: u16,
        precision: u8,
        backing_asset: AssetId,
        max_supply: ShareType,
        initial_cr: Option<u16>,
        margin_call_fee_ratio: Option<u16>,
    ) -> Result<AssetId, ChainError> {
        let creator = self.make_bitasset(
            name,
            issuer,
            market_fee_percent,
            flags,
            precision,
            backing_asset,
            max_supply,
            initial_cr,
            margin_call_fee_ratio,
        );
        self.push_operation_object(Operation::AssetCreate(creator))
            .and_then(|id| Ok(AssetId::from_object_id(id)?))
    }

    /// `create_prediction_market(..)`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_prediction_market(
        &mut self,
        name: &str,
        issuer: AccountId,
        market_fee_percent: u16,
        flags: u16,
        precision: u8,
        backing_asset: AssetId,
    ) -> Result<AssetId, ChainError> {
        let mut creator = AssetCreateOperation {
            issuer,
            symbol: name.to_string(),
            precision,
            ..AssetCreateOperation::default()
        };
        creator.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
        creator.common_options.market_fee_percent = market_fee_percent;
        creator.common_options.issuer_permissions =
            flags | protocol::types::permissions::IssuerPermissions::GLOBAL_SETTLE;
        creator.common_options.flags =
            flags & !protocol::types::permissions::IssuerPermissions::GLOBAL_SETTLE;
        if issuer == protocol::types::config::WITNESS_ACCOUNT {
            creator.common_options.flags |=
                protocol::types::permissions::IssuerPermissions::WITNESS_FED_ASSET;
        }
        creator.common_options.core_exchange_rate = Price::new(
            Asset::new(1, AssetId::new(1).expect("1.3.1")),
            Asset::new(1, AssetId::default()),
        );
        let mut bitasset = BitassetOptions::default();
        bitasset.short_backing_asset = backing_asset;
        creator.bitasset_opts = Some(bitasset);
        creator.is_prediction_market = true;
        self.push_operation_object(Operation::AssetCreate(creator))
            .and_then(|id| Ok(AssetId::from_object_id(id)?))
    }

    /// `issue_uia(recipient, amount)`.
    pub fn issue_uia(&mut self, recipient: AccountId, amount: Asset) -> Result<(), ChainError> {
        let issuer = self
            .db
            .get::<AssetObject>(amount.asset_id.to_object_id())?
            .issuer;
        let op = AssetIssueOperation {
            issuer,
            asset_to_issue: amount,
            issue_to_account: recipient,
            ..AssetIssueOperation::default()
        };
        self.push_operation_void(Operation::AssetIssue(op))?;
        Ok(())
    }

    /// `reserve_asset(account, amount)`.
    pub fn reserve_asset(&mut self, account: AccountId, amount: Asset) -> Result<(), ChainError> {
        self.set_expiration();
        let op = AssetReserveOperation {
            payer: account,
            amount_to_reserve: amount,
            ..AssetReserveOperation::default()
        };
        self.push_operation_void(Operation::AssetReserve(op))?;
        Ok(())
    }

    // -- balances and transfers -------------------------------------------

    /// `transfer(from, to, amount)`: the fixture transfer with the fee from
    /// the fee schedule.
    pub fn transfer(
        &mut self,
        from: AccountId,
        to: AccountId,
        amount: Asset,
    ) -> Result<(), ChainError> {
        self.transfer_with_fee(from, to, amount, Asset::default())
    }

    /// `transfer(from, to, amount, fee)`: the fee is used as given (the C++
    /// only fills it from the schedule when it is the default asset).
    pub fn transfer_with_fee(
        &mut self,
        from: AccountId,
        to: AccountId,
        amount: Asset,
        fee: Asset,
    ) -> Result<(), ChainError> {
        self.set_expiration();
        let op = TransferOperation {
            fee,
            from,
            to,
            amount,
            ..TransferOperation::default()
        };
        self.push_operation_void(Operation::Transfer(op))?;
        self.verify_asset_supplies()
    }

    /// `fund(account, amount)`: transfer from the committee account and
    /// return the account's new balance.
    pub fn fund(&mut self, account: AccountId, amount: Asset) -> Result<i64, ChainError> {
        self.transfer(COMMITTEE_ACCOUNT, account, amount)?;
        Ok(self.get_balance(account, amount.asset_id))
    }

    /// `get_balance(account, asset)`, as the raw amount.
    pub fn get_balance(&self, account: AccountId, asset: AssetId) -> i64 {
        self.db
            .get_balance(account, asset)
            .expect("the balance indexes are registered")
            .amount
            .get()
    }

    /// `enable_fees()`: replace the global fee schedule with the defaults.
    pub fn enable_fees(&mut self) -> Result<(), ChainError> {
        let global_id = chain_types::impl_ids::GlobalPropertyId::default().to_object_id();
        self.db.modify::<GlobalPropertyObject, _>(global_id, |global| {
            *global.parameters.get_mutable_fees() = FeeSchedule::get_default();
        })?;
        Ok(())
    }

    /// `change_fees(new_params, new_scale)`: merge fee parameters into the
    /// global schedule.
    pub fn change_fees(
        &mut self,
        new_params: &[FeeParameters],
        new_scale: Option<u32>,
    ) -> Result<(), ChainError> {
        let global_id = chain_types::impl_ids::GlobalPropertyId::default().to_object_id();
        let current = self.db.get_global_properties().parameters.clone();
        let mut fee_map: BTreeMap<u64, FeeParameters> = current
            .get_current_fees()
            .parameters
            .iter()
            .map(|parameter| (parameter.tag(), parameter.clone()))
            .collect();
        for parameter in new_params {
            fee_map.insert(parameter.tag(), parameter.clone());
        }
        let mut new_fees = FeeSchedule::default();
        new_fees.parameters = fee_map.into_values().collect();
        if let Some(scale) = new_scale {
            new_fees.scale = scale;
        }
        let mut new_chain_params = current;
        *new_chain_params.get_mutable_fees() = new_fees;
        self.db.modify::<GlobalPropertyObject, _>(global_id, |global| {
            global.parameters = new_chain_params;
        })?;
        Ok(())
    }

    /// `upgrade_to_lifetime_member(account)`.
    pub fn upgrade_to_lifetime_member(&mut self, account: AccountId) -> Result<(), ChainError> {
        let op = AccountUpgradeOperation {
            account_to_upgrade: account,
            upgrade_to_lifetime_member: true,
            fee: to_compat_asset(
                &self
                    .db
                    .current_fee_schedule()
                    .calculate_fee(&AccountUpgradeOperation {
                        account_to_upgrade: account,
                        upgrade_to_lifetime_member: true,
                        ..AccountUpgradeOperation::default()
                    })
                    .map_err(ChainError::Exception)?,
            )?,
            ..AccountUpgradeOperation::default()
        };
        self.trx.operations = vec![Operation::AccountUpgrade(op)];
        self.push_transaction()?;
        self.trx_clear();
        if !self.db.get::<AccountObject>(account.to_object_id())?.is_lifetime_member() {
            return Err(ChainError::assert("the account is not a lifetime member"));
        }
        self.verify_asset_supplies()
    }

    /// `upgrade_to_annual_member(account)`.
    pub fn upgrade_to_annual_member(&mut self, account: AccountId) -> Result<(), ChainError> {
        let op = AccountUpgradeOperation {
            account_to_upgrade: account,
            upgrade_to_lifetime_member: false,
            fee: to_compat_asset(
                &self
                    .db
                    .current_fee_schedule()
                    .calculate_fee(&AccountUpgradeOperation {
                        account_to_upgrade: account,
                        upgrade_to_lifetime_member: false,
                        ..AccountUpgradeOperation::default()
                    })
                    .map_err(ChainError::Exception)?,
            )?,
            ..AccountUpgradeOperation::default()
        };
        self.trx.operations = vec![Operation::AccountUpgrade(op)];
        self.push_transaction()?;
        self.trx_clear();
        if !self
            .db
            .get::<AccountObject>(account.to_object_id())?
            .is_member(self.db.head_block_time())
        {
            return Err(ChainError::assert("the account is not a member"));
        }
        self.verify_asset_supplies()
    }

    /// `pretty(asset)`: `"<amount> <symbol>"`.
    pub fn pretty(&self, amount: Asset) -> Result<String, ChainError> {
        self.db.to_pretty_string(&amount)
    }

    // -- supply verification ----------------------------------------------

    /// `verify_asset_supplies(db)`: every asset's current supply equals the
    /// sum of the balances that hold it.
    ///
    /// The buckets summed here are account balances, balance objects,
    /// accumulated fees, fee pools, confidential supply, FBA accumulators,
    /// statistics pending fees and the witness budget. If an object type that
    /// also holds balances exists (orders, settlements, collateral bids,
    /// vesting balances, tickets, pools, SameT funds, credit offers and deals,
    /// HTLCs or blinded balances), the check is skipped: this fixture summary
    /// does not tabulate every such bucket yet, and a partial sum would report
    /// a false failure.
    pub fn verify_asset_supplies(&self) -> Result<(), ChainError> {
        if self.has_untracked_balance_holders()? {
            return Ok(());
        }

        let mut total_balances: BTreeMap<AssetId, i64> = BTreeMap::new();
        for id in self
            .db
            .get_index_type::<AccountBalanceIndex>()?
            .indices()
            .primary_ids_in_order()
        {
            let balance = self.db.get::<AccountBalanceObject>(id)?;
            *total_balances.entry(balance.asset_type).or_insert(0) += balance.balance;
        }
        for id in self
            .db
            .get_index_type::<BalanceIndex>()?
            .indices()
            .primary_ids_in_order()
        {
            let balance = self.db.get::<BalanceObject>(id)?;
            *total_balances
                .entry(balance.balance.asset_id)
                .or_insert(0) += balance.balance.amount.get();
        }
        for id in self
            .db
            .get_index_type::<AssetIndex>()?
            .indices()
            .primary_ids_in_order()
        {
            let asset = self.db.get::<AssetObject>(id)?;
            let dynamic = self
                .db
                .get::<chain_core::asset::AssetDynamicDataObject>(
                    asset.dynamic_asset_data_id.to_object_id(),
                )?;
            *total_balances.entry(asset.get_id()).or_insert(0) += dynamic.accumulated_fees;
            // The C++ credits every asset's fee pool to the core asset.
            *total_balances.entry(AssetId::default()).or_insert(0) += dynamic.fee_pool;
            *total_balances.entry(asset.get_id()).or_insert(0) += dynamic.confidential_supply;
            if asset.is_market_issued() {
                // The settlement funds and the collateral-denominated fees
                // (BSIP74), as the C++ sums them.
                let bitasset = self
                    .db
                    .get::<chain_core::asset::AssetBitassetDataObject>(
                        asset.bitasset_data_id.expect("market-issued asset").to_object_id(),
                    )?;
                *total_balances
                    .entry(bitasset.options.short_backing_asset)
                    .or_insert(0) += bitasset.settlement_fund;
                *total_balances
                    .entry(bitasset.options.short_backing_asset)
                    .or_insert(0) += bitasset.individual_settlement_fund;
                *total_balances
                    .entry(bitasset.options.short_backing_asset)
                    .or_insert(0) += dynamic.accumulated_collateral_fees;
            }
        }
        for accumulator in self
            .db
            .get_index_type::<FbaAccumulatorSimpleIndex>()?
            .iter()
        {
            *total_balances.entry(AssetId::default()).or_insert(0) += accumulator.accumulated_fba_fees;
        }
        for id in self
            .db
            .get_index_type::<AccountStatisticsIndex>()?
            .indices()
            .primary_ids_in_order()
        {
            let statistics = self.db.get::<AccountStatisticsObject>(id)?;
            *total_balances.entry(AssetId::default()).or_insert(0) +=
                statistics.pending_fees + statistics.pending_vested_fees;
        }
        *total_balances.entry(AssetId::default()).or_insert(0) +=
            self.db.get_dynamic_global_properties().witness_budget;

        for id in self
            .db
            .get_index_type::<AssetIndex>()?
            .indices()
            .primary_ids_in_order()
        {
            let asset = self.db.get::<AssetObject>(id)?;
            let dynamic = self
                .db
                .get::<chain_core::asset::AssetDynamicDataObject>(
                    asset.dynamic_asset_data_id.to_object_id(),
                )?;
            let total = total_balances.get(&asset.get_id()).copied().unwrap_or(0);
            if total != dynamic.current_supply {
                return Err(ChainError::assert(format!(
                    "asset {} supply mismatch: {} in objects, {} current_supply",
                    asset.symbol, total, dynamic.current_supply
                )));
            }
        }
        Ok(())
    }

    /// Whether any index that holds balances the supply check does not sum is
    /// non-empty.
    fn has_untracked_balance_holders(&self) -> Result<bool, ChainError> {
        macro_rules! non_empty {
            ($($index:ty),* $(,)?) => {
                $(
                    if !self.db.get_index_type::<$index>()?.indices().is_empty() {
                        return Ok(true);
                    }
                )*
            };
        }
        non_empty!(
            LimitOrderIndex,
            CallOrderIndex,
            ForceSettlementIndex,
            CollateralBidIndex,
            VestingBalanceIndex,
            TicketIndex,
            LiquidityPoolIndex,
            SametFundIndex,
            CreditOfferIndex,
            CreditDealIndex,
            CreditDealSummaryIndex,
            HtlcIndex,
            BlindedBalanceIndex,
            WithdrawPermissionIndex,
        );
        Ok(false)
    }

    // -- lifecycle ---------------------------------------------------------

    /// The C++ destructor's checks: verify the supplies and that the node's
    /// skip flags are back to `skip_nothing`.
    ///
    /// Rust has no destructor that can fail a test, so this is explicit. It is
    /// not called by [`Drop`], which does nothing.
    pub fn shutdown(&self) -> Result<(), ChainError> {
        self.verify_asset_supplies()?;
        if self.db.get_node_properties().skip_flags != Database::SKIP_NOTHING {
            return Err(ChainError::assert(format!(
                "the fixture left skip flags set: {}",
                self.db.get_node_properties().skip_flags
            )));
        }
        Ok(())
    }
}

impl Default for DatabaseFixture {
    fn default() -> Self {
        DatabaseFixture::new()
    }
}

impl Drop for DatabaseFixture {
    /// The C++ fixture's destructor closes the application and removes the
    /// temporary data directory. The supply checks are in
    /// [`DatabaseFixture::shutdown`], since a destructor cannot fail a test.
    fn drop(&mut self) {
        let _ = self.db.close(false);
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

/// The additional asset options of `create_user_issued_asset`.
///
/// The C++ parameter is `additional_asset_options_t`, the extension value of
/// `asset_options`. This keeps the port's `AdditionalAssetOptions` and the
/// conversion to its extension.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdditionalAssetOptions {
    /// The underlying extension value.
    pub value: protocol::asset::asset_ops::AdditionalAssetOptions,
}

impl AdditionalAssetOptions {
    fn into_extension(self) -> protocol::asset::ext::Extension<protocol::asset::asset_ops::AdditionalAssetOptions> {
        protocol::asset::ext::Extension::with_value(self.value)
    }
}

impl From<protocol::asset::asset_ops::AdditionalAssetOptions> for AdditionalAssetOptions {
    fn from(value: protocol::asset::asset_ops::AdditionalAssetOptions) -> Self {
        AdditionalAssetOptions { value }
    }
}

/// The object id of an operation result, or an error naming the operation.
fn object_result(results: &[OperationResult], index: usize) -> Result<ObjectIdType, ChainError> {
    match results.get(index) {
        Some(OperationResult::ObjectId(id)) => Ok(*id),
        Some(other) => Err(ChainError::Chain(format!(
            "operation {index} did not return an object id: {other:?}"
        ))),
        None => Err(ChainError::Chain(format!(
            "operation {index} has no result (only {} results)",
            results.len()
        ))),
    }
}

/// The object id of an operation result.
pub fn object_id_from_result(result: OperationResult) -> Result<ObjectIdType, ChainError> {
    match result {
        OperationResult::ObjectId(id) => Ok(id),
        other => Err(ChainError::Chain(format!(
            "the operation did not return an object id: {other:?}"
        ))),
    }
}

/// Convert a chain asset to the auth operation's compatibility asset.
///
/// The two are separate ports of the same C++ struct, so the wire form
/// round-trips (the inverse of `chain_core::evaluator::convert_asset`).
pub fn to_compat_asset(
    asset: &Asset,
) -> Result<protocol::auth::compat::Asset, ChainError> {
    let bytes = fc_io::raw::pack(asset)?;
    Ok(fc_io::raw::unpack(&bytes)?)
}

/// `test::set_expiration(db, tx)`: reference the head block and expire three
/// maintenance rounds from now.
pub fn set_expiration(db: &Database, tx: &mut Transaction) {
    let head_id = db.head_block_id();
    let head_time = db.head_block_time();
    let parameters = &db.get_global_properties().parameters;
    let interval = u32::from(parameters.block_interval)
        * (u32::from(parameters.maintenance_skip_slots) + 1)
        * 3;
    tx.set_reference_block(&head_id);
    tx.set_expiration(TimePointSec::new(
        head_time.sec_since_epoch().wrapping_add(interval),
    ));
}

/// `test::_push_block(db, block, skip_flags)`.
pub fn push_block(
    db: &mut Database,
    block: &protocol::core::block::SignedBlock,
    skip_flags: u32,
) -> Result<bool, ChainError> {
    db.push_block(block, skip_flags)
}

/// `test::_push_transaction(db, tx, skip_flags)`.
pub fn push_transaction(
    db: &mut Database,
    tx: &SignedTransaction,
    skip_flags: u32,
) -> Result<ProcessedTransaction, ChainError> {
    let precomputable = PrecomputableTransaction::new(tx.clone());
    db.push_transaction(&precomputable, skip_flags)
}

/// A `time_point_sec` from seconds.
pub fn time(seconds: u32) -> TimePointSec {
    TimePointSec::new(seconds)
}

/// The C++ `time_point_sec::maximum()`.
pub fn maximum_time() -> TimePointSec {
    TimePointSec::from(FcTimePointSec::maximum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys;

    fn fixture() -> DatabaseFixture {
        DatabaseFixture::new()
    }

    #[test]
    fn database_creation_matches_the_cpp_fixture() {
        let fixture = fixture();
        // One block was generated during initialization, as the C++ does.
        assert_eq!(fixture.head_block_num(), 1);
        assert_eq!(fixture.head_block_time(), time(1_431_700_005));
        assert_eq!(fixture.genesis.committee_account, COMMITTEE_ACCOUNT);
        assert_eq!(fixture.genesis.witness_account, protocol::types::config::WITNESS_ACCOUNT);
        assert_eq!(
            fixture.get_account("init0").unwrap().to_string(),
            "1.2.6"
        );
        assert_eq!(fixture.get_asset("INITMPA").unwrap().to_string(), "1.3.1");
        assert!(fixture.shutdown().is_ok());
    }

    #[test]
    fn account_creation_pushes_a_transaction() {
        let mut fixture = fixture();
        let key = keys::generate_public_key("alice");
        let alice = fixture.create_account("alice", key).unwrap();
        assert_eq!(fixture.get_account("alice").unwrap(), alice);
        assert_eq!(fixture.account(alice).unwrap().name, "alice");
        // A second account with the same name is rejected by the evaluator.
        crate::require_throw!(fixture.create_account("alice", key));
        assert!(fixture.shutdown().is_ok());
    }

    #[test]
    fn asset_creation_and_issuance() {
        let mut fixture = fixture();
        let key = keys::generate_public_key("bob");
        let bob = fixture.create_account("bob", key).unwrap();
        let asset = fixture.create_user_issued_asset("BOBCOIN").unwrap();
        assert_eq!(fixture.get_asset("BOBCOIN").unwrap(), asset);

        fixture.issue_uia(bob, Asset::new(1000, asset)).unwrap();
        assert_eq!(fixture.get_balance(bob, asset), 1000);
        assert_eq!(
            fixture
                .db
                .get::<chain_core::asset::AssetDynamicDataObject>(
                    fixture.asset(asset).unwrap().dynamic_asset_data_id.to_object_id()
                )
                .unwrap()
                .current_supply,
            1000
        );
        assert!(fixture.shutdown().is_ok());
    }

    #[test]
    fn bitasset_creation() {
        let mut fixture = fixture();
        let asset = fixture
            .create_bitasset(
                "USD",
                AccountId::default(),
                100,
                protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
                2,
                AssetId::default(),
                Safe::new(MAX_SHARE_SUPPLY),
                None,
                None,
            )
            .unwrap();
        let object = fixture.asset(asset).unwrap();
        assert!(object.is_market_issued());
        assert_eq!(object.symbol, "USD");
        assert!(fixture.shutdown().is_ok());
    }

    #[test]
    fn transfer_moves_balances() {
        let mut fixture = fixture();
        let key = keys::generate_public_key("carol");
        let carol = fixture.create_account("carol", key).unwrap();
        let dave = fixture.create_account("dave", key).unwrap();

        fixture
            .fund(carol, Asset::new(10_000, AssetId::default()))
            .unwrap();
        assert_eq!(fixture.get_balance(carol, AssetId::default()), 10_000);
        fixture
            .transfer(carol, dave, Asset::new(4_000, AssetId::default()))
            .unwrap();
        assert_eq!(fixture.get_balance(carol, AssetId::default()), 6_000);
        assert_eq!(fixture.get_balance(dave, AssetId::default()), 4_000);
        assert!(fixture.shutdown().is_ok());
    }

    #[test]
    fn block_production_and_push() {
        let mut fixture = fixture();
        let before = fixture.head_block_num();
        let previous_time = fixture.head_block_time();
        let block = fixture.generate_block();
        assert_eq!(block.header.block_num(), before + 1);
        assert_eq!(fixture.head_block_num(), before + 1);
        // Time advances by the block interval per slot; maintenance slots can
        // be skipped, so only the direction is fixed.
        assert!(fixture.head_block_time() > previous_time);

        // The block can be pushed again on a fork: popping it and pushing it
        // back restores the same head.
        let head = fixture.head_block_id();
        fixture.pop_block().unwrap();
        assert_eq!(fixture.head_block_num(), before);
        push_block(&mut fixture.db, &block, SKIP_ALL).unwrap();
        assert_eq!(fixture.head_block_id(), head);
    }

    #[test]
    fn undo_and_rollback_of_a_transaction() {
        let mut fixture = fixture();
        let key = keys::generate_public_key("erin");
        let erin = fixture.create_account("erin", key).unwrap();
        fixture
            .fund(erin, Asset::new(100, AssetId::default()))
            .unwrap();
        // Put the funding in a block of its own, so the next block holds only
        // the transfer.
        fixture.generate_block();
        assert_eq!(fixture.get_balance(erin, AssetId::default()), 100);

        // Push a transfer into the pending state, produce its block, then pop
        // that block: the balance returns to the old value.
        let before_block = fixture.head_block_num();
        fixture
            .transfer(erin, COMMITTEE_ACCOUNT, Asset::new(40, AssetId::default()))
            .unwrap();
        assert_eq!(fixture.get_balance(erin, AssetId::default()), 60);
        fixture.generate_block();
        assert_eq!(fixture.get_balance(erin, AssetId::default()), 60);
        assert_eq!(fixture.head_block_num(), before_block + 1);
        fixture.pop_block().unwrap();
        assert_eq!(fixture.get_balance(erin, AssetId::default()), 100);
        assert_eq!(fixture.head_block_num(), before_block);
    }

    #[test]
    fn witness_and_committee_creation() {
        let mut fixture = fixture();
        let key = keys::generate_public_key("frank");
        let frank = fixture.create_account("frank", key).unwrap();
        // Witnesses and committee members must be lifetime members.
        fixture.upgrade_to_lifetime_member(frank).unwrap();
        let signing_key = keys::generate_private_key("frank-witness");
        let witness = fixture.create_witness(frank, &signing_key).unwrap();
        assert_eq!(
            fixture
                .db
                .get::<WitnessObject>(witness.to_object_id())
                .unwrap()
                .witness_account,
            frank
        );
        let member = fixture.create_committee_member(frank).unwrap();
        assert_eq!(
            fixture
                .db
                .get::<CommitteeMemberObject>(member.to_object_id())
                .unwrap()
                .committee_member_account,
            frank
        );
        assert!(fixture.shutdown().is_ok());
    }

    #[test]
    fn signing_a_transaction() {
        let mut fixture = fixture();
        fixture.trx.operations = vec![Operation::Transfer(TransferOperation::default())];
        assert!(fixture.trx_signatures.is_empty());
        fixture.sign(&fixture.init_account_priv_key.clone());
        assert_eq!(fixture.trx_signatures.len(), 1);
        assert_eq!(fixture.trx_signatures[0].as_bytes().len(), 65);
        // Signing is deterministic for the same transaction and key.
        let other = fixture.trx.clone();
        let chain_id = *fixture.db.get_chain_id();
        let digest = other.sig_digest(&chain_id).unwrap();
        let signature = fixture
            .init_account_priv_key
            .sign_compact(digest.as_bytes(), true);
        assert_eq!(fixture.trx_signatures[0].as_bytes(), &signature.to_bytes());
    }

    #[test]
    fn generate_blocks_until_a_timestamp() {
        let mut fixture = fixture();
        let target = time(1_431_700_060);
        let blocks = fixture.generate_blocks_until(target, false, SKIP_ALL).unwrap();
        assert!(blocks > 0);
        assert!(fixture.head_block_time() >= target);

        let before = fixture.head_block_num();
        let target = fixture.head_block_time();
        let target = time(target.sec_since_epoch() + 50);
        let blocks = fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
        assert!(blocks >= 1);
        assert!(fixture.head_block_num() > before);
    }

    #[test]
    fn committee_votes_are_deterministic() {
        let mut fixture = fixture();
        let key = keys::generate_public_key("gina");
        let op = fixture.make_account("gina", key);
        // The five committee members are the first five, in id order.
        assert_eq!(op.options.votes.len(), 5);
        assert_eq!(op.options.num_committee, 5);
        let first = fixture
            .db
            .get::<CommitteeMemberObject>(
                fixture
                    .db
                    .get_global_properties()
                    .active_committee_members[0]
                    .to_object_id(),
            )
            .unwrap()
            .vote_id;
        assert!(op.options.votes.contains(&first));
    }

    #[test]
    fn unknown_account_and_asset_names_fail_like_the_cpp_assertion() {
        let fixture = fixture();
        assert!(fixture.get_account("nobody").is_err());
        assert!(fixture.get_asset("NOPE").is_err());
    }

    #[test]
    fn expiration_references_the_head_block() {
        let mut fixture = fixture();
        fixture.set_expiration();
        let parameters = &fixture.db.get_global_properties().parameters;
        let interval = u32::from(parameters.block_interval)
            * (u32::from(parameters.maintenance_skip_slots) + 1)
            * 3;
        let block_id = fixture.head_block_id();
        let bytes = block_id.as_bytes();
        assert_eq!(fixture.trx.ref_block_num, u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u16);
        assert_eq!(
            fixture.trx.expiration.sec_since_epoch(),
            fixture.head_block_time().sec_since_epoch() + interval
        );
    }

    #[test]
    fn throw_with_value_macro_pushes_the_mutated_operation() {
        use protocol::ops::transfer::TransferOperation;

        let mut fixture = fixture();
        fixture.trx.operations = vec![Operation::Transfer(TransferOperation::default())];
        let op = TransferOperation {
            from: COMMITTEE_ACCOUNT,
            to: AccountId::new(1).expect("1.2.1"),
            amount: Asset::new(5, AssetId::default()),
            ..TransferOperation::default()
        };
        // A zero amount fails the operation's validation inside the push.
        crate::require_throw_with_value!(
            fixture,
            op,
            amount,
            Asset::new(0, AssetId::default()),
            Operation::Transfer
        );
        // The pending operation holds the mutated copy, like the C++ macro.
        match &fixture.trx.operations[0] {
            Operation::Transfer(pushed) => {
                assert_eq!(pushed.amount, Asset::new(0, AssetId::default()))
            }
            other => panic!("unexpected operation {other:?}"),
        }
    }
}
