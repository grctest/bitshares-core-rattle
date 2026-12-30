//! Shared helpers for the chain tests.
//!
//! The C++ tests use `std::mt19937_64` seeded from the clock for their random
//! loops. The workspace's fixture already replaces random keys with
//! deterministic ones (see `parity_vectors::keys`), and a fixed seed makes a
//! failure reproducible, so [`TestRng`] is a small deterministic 64-bit
//! generator with the same ranges. The tests only check invariants on its
//! output, so the exact sequence does not matter.
//!
//! The rest are ports of `database_fixture` helpers that the fixture crate
//! does not provide yet (see the deferred list in
//! `parity_vectors::database_fixture`): creating a limit order, funding a fee
//! pool and reading a market-fee reward, publishing feeds, borrowing and
//! bidding collateral, and the credit offer and credit deal helpers
//! (`create_credit_offer`, `borrow_from_credit_offer`, `repay_credit_deal`,
//! ...) that `credit_offer_tests` uses.

use app_core::application::Application;
use app_core::plugin::AbstractPlugin;
use chain_core::hardfork::hardfork_480_time;
use chain_core::market::{
    CallOrderObject, ForceSettlementObject, LimitOrderObject,
};
use fc_base::safe::Safe;
use parity_vectors::database_fixture::{object_id_from_result, DatabaseFixture};
use parity_vectors::options::{OptionValue, OptionsMap as FixtureOptionsMap};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::asset::asset_ops::{
    AssetCreateOperation, AssetFundFeePoolOperation, AssetPublishFeedOperation, AssetSettleOperation,
    AssetUpdateBitassetOperation, AssetUpdateFeedProducersOperation, BitassetOptions,
};
use protocol::asset::market::{BidCollateralOperation, CallOrderUpdateOperation, LimitOrderCreateOperation};
use protocol::auth::account::AccountUpdateOperation;
use chain_core::database::ChainError;
use parity_vectors::{check, require, require_eq};
use protocol::auth::compat::FlatSet;
use protocol::core::base::{ExtendableOperationResultDtl, OperationResult, TimePointSec};
use protocol::ops::credit::{
    BorrowersMap, CollateralMap, CreditDealRepayOperation, CreditDealUpdateOperation,
    CreditOfferAcceptOperation, CreditOfferCreateOperation, CreditOfferDeleteOperation,
    CreditOfferUpdateOperation,
};
use protocol::types::config::FEE_RATE_DENOM;
use protocol::types::ids::{CreditDealId, CreditOfferId};
use protocol::core::operations::{Operation, OpWrapper};
use protocol::core::proposal::ProposalCreateOperation;
use protocol::ops::governance::{
    BurnWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
};
use protocol::types::config::MAX_SHARE_SUPPLY;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::IssuerPermissions;
use util_misc::program_options::{parse_tokens, OptionSpec, OptionsDescription};

/// The `market_history` plugin harness: the plugin's indexes are registered on
/// the fixture's database and every applied block is fed to it after the fact.
///
/// The C++ fixture's application always loads `market_history`, whose
/// `applied_block` signal handler processes each block. chain-core has no
/// signal and keeps a block's operations in
/// `Database::get_last_applied_operations`; `Database::restore_applied_operations`
/// puts them where the plugin reads them, and the plugin is driven afterwards.
pub struct MarketHistoryHarness {
    plugin: plugin_market_history::plugin::MarketHistoryPlugin,
    _app: Application,
}

impl MarketHistoryHarness {
    /// Register the plugin's indexes on `fixture`'s database and initialize
    /// it, as the C++ fixture's application has it loaded.
    pub fn start(fixture: &mut DatabaseFixture) -> Self {
        use app_core::config_util::OptionsMap;

        let app = Application::new();
        let mut plugin = plugin_market_history::plugin::MarketHistoryPlugin::new(&app);
        app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
            .expect("the application owns a database handle");
        plugin
            .plugin_initialize(&OptionsMap::new())
            .expect("the market history options have defaults");
        plugin.plugin_startup().expect("market history starts");
        app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
            .expect("the application owns a database handle");
        MarketHistoryHarness { plugin, _app: app }
    }

    /// Feed one already-applied block to the plugin.
    pub fn apply_block(&mut self, fixture: &mut DatabaseFixture, block: &protocol::core::block::SignedBlock) {
        fixture.db.restore_applied_operations();
        self.plugin
            .update_market_histories(&mut fixture.db, block)
            .unwrap();
    }

    /// `generate_block()` followed by the plugin's `applied_block` processing.
    pub fn generate_block(&mut self, fixture: &mut DatabaseFixture) {
        let block = fixture.generate_block();
        self.apply_block(fixture, &block);
    }

    /// `generate_blocks( timestamp, miss_intermediate_blocks = true, skip = ~0 )`
    /// followed by the plugin's processing of each block.
    pub fn generate_until(
        &mut self,
        fixture: &mut DatabaseFixture,
        timestamp: protocol::core::base::TimePointSec,
    ) {
        self.generate_block(fixture);
        let slots_to_miss = fixture.db.get_slot_at_time(timestamp).unwrap();
        if slots_to_miss <= 1 {
            return;
        }
        let key = fixture.init_account_priv_key.clone();
        let block = fixture.generate_block_with(
            parity_vectors::database_fixture::SKIP_ALL,
            &key,
            slots_to_miss - 1,
        );
        self.apply_block(fixture, &block);
    }

    /// `get_market_order_history(a, b)` of the C++ fixture: the order history
    /// records of the market, in key order.
    pub fn market_order_history(
        &self,
        fixture: &DatabaseFixture,
        a: protocol::types::ids::AssetId,
        b: protocol::types::ids::AssetId,
    ) -> Vec<plugin_market_history::market_objects::OrderHistoryObject> {
        let (a, b) = if a > b { (b, a) } else { (a, b) };
        let index = fixture
            .db
            .get_index_type::<plugin_market_history::market_objects::HistoryIndex>()
            .unwrap();
        index
            .indices()
            .by_key
            .iter()
            .filter(|(key, _)| key.base == a && key.quote == b)
            .map(|(_, id)| index.indices().get(*id).unwrap().clone())
            .collect()
    }
}

/// A deterministic 64-bit generator (SplitMix64).
///
/// It replaces `std::mt19937_64` in the C++ tests, with the same
/// inclusive-range helpers as `std::uniform_int_distribution`.
#[derive(Clone, Debug)]
pub struct TestRng {
    state: u64,
}

impl TestRng {
    /// A generator with an explicit seed.
    pub fn new(seed: u64) -> Self {
        TestRng { state: seed }
    }

    /// A generator seeded from a name, so each test gets its own sequence.
    pub fn from_name(name: &str) -> Self {
        // FNV-1a, for a stable seed across runs and platforms.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        TestRng::new(hash)
    }

    /// The next 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// `std::uniform_int_distribution<i64>(low, high)`: inclusive.
    pub fn uniform_i64(&mut self, low: i64, high: i64) -> i64 {
        assert!(low <= high, "an empty distribution range");
        let span = (high as i128 - low as i128 + 1) as u128;
        (low as i128 + (u128::from(self.next_u64()) % span) as i128) as i64
    }

    /// `std::uniform_int_distribution<u16>(low, high)`: inclusive.
    pub fn uniform_u16(&mut self, low: u16, high: u16) -> u16 {
        assert!(low <= high, "an empty distribution range");
        let span = u32::from(high) - u32::from(low) + 1;
        (u32::from(low) + (self.next_u64() % u64::from(span)) as u32) as u16
    }

    /// `std::uniform_int_distribution<i16>(low, high)`: inclusive.
    pub fn uniform_i16(&mut self, low: i16, high: i16) -> i16 {
        self.uniform_i64(i64::from(low), i64::from(high)) as i16
    }
}

/// `create_bitasset(name, issuer)` with the C++ fixture's defaults: 1% market
/// fee, `charge_market_fee`, precision 2, the core asset as backing, the
/// maximum share supply, and no initial collateral ratio or margin-call fee
/// ratio.
pub fn create_bitasset_default(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
) -> AssetId {
    fixture
        .create_bitasset(
            name,
            issuer,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap_or_else(|error| panic!("cannot create bitasset {name}: {error}"))
}

/// `create_bitasset(name)`: the C++ default issuer is the witness account.
pub fn create_bitasset_cpp_defaults(fixture: &mut DatabaseFixture, name: &str) -> AssetId {
    create_bitasset_default(fixture, name, protocol::types::config::WITNESS_ACCOUNT)
}

/// `create_user_issued_asset(name, issuer, flags)` with the C++ defaults: the
/// default core exchange rate, precision 2, no market fee and no extra
/// options.
pub fn create_uia(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
    flags: u16,
) -> Result<AssetId, chain_core::database::ChainError> {
    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    fixture.create_user_issued_asset_with(
        name,
        issuer,
        flags,
        cer,
        2,
        0,
        parity_vectors::database_fixture::AdditionalAssetOptions::default(),
    )
}

/// `create_sell_order(user, amount, recv, order_expiration,
/// fee_core_exchange_rate)` of the C++ fixture: push one limit order and return
/// the created order's id, or `None` when it was filled immediately (the C++
/// returns the `limit_order_object*`).
pub fn create_sell_order(
    fixture: &mut DatabaseFixture,
    user: AccountId,
    amount: Asset,
    recv: Asset,
    order_expiration: TimePointSec,
    fee_core_exchange_rate: Price,
) -> Option<protocol::types::object_id::ObjectIdType> {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let op = LimitOrderCreateOperation {
        seller: user,
        amount_to_sell: amount,
        min_to_receive: recv,
        expiration: order_expiration.0,
        ..LimitOrderCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::LimitOrderCreate(op));
    let schedule = fixture.db.current_fee_schedule().clone();
    for op in &mut fixture.trx.operations {
        schedule
            .set_fee_operation(op, &fee_core_exchange_rate)
            .unwrap();
    }
    fixture.validate().unwrap();
    let processed = fixture.push_transaction().unwrap();
    fixture.trx.operations.clear();
    // The C++ helper always verifies the supplies; the fixture flag lets a test
    // turn it off while the fixture's fee-pool accounting is incomplete.
    if fixture.verify_supplies_on_block {
        fixture.verify_asset_supplies().unwrap();
    }
    // The C++ returns the `limit_order_object*` of the created order, which is
    // null when the order was filled immediately, so the id is looked up now.
    match processed.operation_results.first() {
        Some(protocol::core::base::OperationResult::ObjectId(id)) => {
            if fixture.db.find::<LimitOrderObject>(*id).unwrap().is_some() {
                Some(*id)
            } else {
                None
            }
        }
        Some(other) => panic!("limit order create returned {other:?}"),
        None => None,
    }
}

/// `fund_fee_pool(from, asset_to_fund, amount)` of the C++ fixture.
pub fn fund_fee_pool(
    fixture: &mut DatabaseFixture,
    from: AccountId,
    asset_to_fund: AssetId,
    amount: i64,
) {
    let op = AssetFundFeePoolOperation {
        from_account: from,
        asset_id: asset_to_fund,
        amount: Safe::new(amount),
        ..AssetFundFeePoolOperation::default()
    };
    fixture
        .push_operation_void(Operation::AssetFundFeePool(op))
        .unwrap();
}

/// `get_market_fee_reward(account, asset)` of the C++ fixture: the account's
/// market-fee vesting balance, 0 when it has none.
pub fn get_market_fee_reward(fixture: &DatabaseFixture, account: AccountId, asset: AssetId) -> i64 {
    fixture
        .db
        .get_market_fee_vesting_balance(account, asset)
        .unwrap()
        .amount
        .get()
}

/// `publish_feed(mia, by, f, icr)` of the C++ fixture.
///
/// A null core exchange rate is replaced by the settlement price, and after
/// core-480 its quote asset becomes the core asset.
pub fn publish_feed(
    fixture: &mut DatabaseFixture,
    mia: AssetId,
    by: AccountId,
    feed: &PriceFeed,
    icr: Option<u16>,
) {
    fixture.set_expiration();
    fixture.trx.operations.clear();

    let mut op = AssetPublishFeedOperation {
        publisher: by,
        asset_id: mia,
        feed: feed.clone(),
        ..AssetPublishFeedOperation::default()
    };
    if op.feed.core_exchange_rate.is_null() {
        op.feed.core_exchange_rate = op.feed.settlement_price;
        if fixture.db.head_block_time() > hardfork_480_time() {
            op.feed.core_exchange_rate.quote.asset_id = AssetId::default();
        }
    }
    op.extensions.value.initial_collateral_ratio = icr;
    fixture
        .trx
        .operations
        .push(Operation::AssetPublishFeed(op));

    fixture.set_fees();
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies().unwrap();
}

/// `publish_feed(publisher, asset1, amount1, asset2, amount2, core_id, icr)`
/// of the C++ fixture: publish the inverted prices and generate a block.
///
/// The C++ builds `~price(a1.amount(amount1), a2.amount(amount2))` for the
/// settlement price and `~price(core.amount(amount1), a2.amount(amount2))`
/// for the core exchange rate, where `~` swaps base and quote.
pub fn publish_feed_prices(
    fixture: &mut DatabaseFixture,
    publisher: AccountId,
    asset1: AssetId,
    amount1: i64,
    asset2: AssetId,
    amount2: i64,
    core_id: AssetId,
    icr: Option<u16>,
) {
    let a1 = fixture.asset(asset1).unwrap().amount(amount1);
    let a2 = fixture.asset(asset2).unwrap().amount(amount2);
    let core = fixture.asset(core_id).unwrap().amount(amount1);

    let mut op = AssetPublishFeedOperation {
        publisher,
        asset_id: asset2,
        feed: PriceFeed {
            settlement_price: Price::new(a2, a1),
            core_exchange_rate: Price::new(a2, core),
            ..PriceFeed::default()
        },
        ..AssetPublishFeedOperation::default()
    };
    op.extensions.value.initial_collateral_ratio = icr;

    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::AssetPublishFeed(op));
    fixture.set_fees();
    fixture.set_expiration();
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();
    fixture.verify_asset_supplies().unwrap();
    fixture.generate_block();
    fixture.trx_clear();
}

/// `update_feed_producers(mia, producers)` of the C++ fixture.
pub fn update_feed_producers(
    fixture: &mut DatabaseFixture,
    mia: AssetId,
    producers: &[AccountId],
) {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let mut new_feed_producers = protocol::asset::asset_ops::IdSet::new();
    for producer in producers {
        new_feed_producers.insert(*producer);
    }
    let op = AssetUpdateFeedProducersOperation {
        asset_to_update: mia,
        issuer: fixture.asset(mia).unwrap().issuer,
        new_feed_producers,
        ..AssetUpdateFeedProducersOperation::default()
    };
    fixture.trx.operations = vec![Operation::AssetUpdateFeedProducers(op)];

    fixture.set_fees();
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies().unwrap();
}

/// `borrow(who, what, collateral, target_cr)` of the C++ fixture, with the
/// error kept: the C++ tests expect some borrows to throw.
///
/// Returns the account's call order when one was left.
pub fn try_borrow(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
    collateral: Asset,
) -> Result<Option<chain_core::market::CallOrderObject>, chain_core::database::ChainError> {
    try_borrow_with_target(fixture, who, what, collateral, None)
}

/// [`try_borrow`] with the `target_cr` extension of the C++ fixture: the call
/// order update's `target_collateral_ratio` (BSIP38).
pub fn try_borrow_with_target(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
    collateral: Asset,
    target_cr: Option<u16>,
) -> Result<Option<chain_core::market::CallOrderObject>, chain_core::database::ChainError> {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let mut update = CallOrderUpdateOperation {
        funding_account: who,
        delta_collateral: collateral,
        delta_debt: what,
        ..CallOrderUpdateOperation::default()
    };
    update.extensions.value.target_collateral_ratio = target_cr;
    fixture.trx.operations.push(Operation::CallOrderUpdate(update));
    fixture.set_fees();
    fixture.validate()?;
    fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies().unwrap();

    let call_idx = fixture
        .db
        .get_index_type::<chain_core::market::CallOrderIndex>()
        .unwrap();
    Ok(call_idx
        .indices()
        .by_account
        .find(&(who, what.asset_id))
        .and_then(|id| call_idx.indices().get(*id).cloned()))
}

/// `borrow(who, what, collateral, target_cr)` of the C++ fixture, returning
/// the account's call order when one was left.
pub fn borrow(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
    collateral: Asset,
) -> Option<chain_core::market::CallOrderObject> {
    try_borrow(fixture, who, what, collateral).unwrap()
}

/// `borrow(who, what, collateral, target_cr)` with a target collateral ratio.
pub fn borrow_with_cr(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
    collateral: Asset,
    target_cr: u16,
) -> Option<chain_core::market::CallOrderObject> {
    try_borrow_with_target(fixture, who, what, collateral, Some(target_cr)).unwrap()
}

/// `cover(who, what, collateral)` of the C++ fixture: repay debt and take
/// collateral back with a negative call order update.
pub fn cover(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
    collateral: Asset,
) {
    try_cover(fixture, who, what, collateral).unwrap()
}

/// [`cover`] with the error kept: the C++ tests expect some covers to throw.
pub fn try_cover(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
    collateral: Asset,
) -> Result<(), chain_core::database::ChainError> {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let update = CallOrderUpdateOperation {
        funding_account: who,
        delta_collateral: -collateral,
        delta_debt: -what,
        ..CallOrderUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::CallOrderUpdate(update));
    fixture.set_fees();
    fixture.validate()?;
    fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    Ok(())
}

/// `force_settle(who, what)` of the C++ fixture: push an `asset_settle`
/// operation and return its operation result.
///
/// The pending transaction is only cleared on success, as in the C++.
pub fn force_settle(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    what: Asset,
) -> Result<OperationResult, ChainError> {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let op = AssetSettleOperation {
        account: who,
        amount: what,
        ..AssetSettleOperation::default()
    };
    fixture.trx.operations.push(Operation::AssetSettle(op));
    fixture.set_fees();
    fixture.validate()?;
    let processed = fixture.push_transaction()?;
    let result = processed
        .operation_results
        .first()
        .cloned()
        .expect("asset settle has a result");
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies().unwrap();
    Ok(result)
}

/// `db.find(id)` for a call order.
pub fn call_order(
    fixture: &DatabaseFixture,
    id: protocol::types::ids::CallOrderId,
) -> Option<CallOrderObject> {
    fixture
        .db
        .find::<CallOrderObject>(id.to_object_id())
        .unwrap()
        .cloned()
}

/// `db.find(id)` for a limit order.
pub fn limit_order(
    fixture: &DatabaseFixture,
    id: protocol::types::object_id::ObjectIdType,
) -> Option<LimitOrderObject> {
    fixture
        .db
        .find::<LimitOrderObject>(id)
        .unwrap()
        .cloned()
}

/// `db.find(id)` for a force settlement order.
pub fn settle_order(
    fixture: &DatabaseFixture,
    id: protocol::types::ids::ForceSettlementId,
) -> Option<ForceSettlementObject> {
    fixture
        .db
        .find::<ForceSettlementObject>(id.to_object_id())
        .unwrap()
        .cloned()
}

/// The first new object of an extendable operation result, as the C++ tests
/// read `result.get<extendable_operation_result>().value.new_objects->begin()`.
pub fn first_new_object(result: &OperationResult) -> protocol::types::object_id::ObjectIdType {
    match result {
        OperationResult::Extendable(extension) => extension
            .value
            .new_objects
            .as_ref()
            .expect("the result has new objects")
            .as_slice()[0],
        other => panic!("expected an extendable operation result, got {other:?}"),
    }
}

/// [`create_bitasset_cpp_defaults`] with the C++ `create_smart_asset`
/// parameters: market fee 1%, precision 2, core backing, maximum supply, a
/// force-settlement offset and an optional BSIP87 force-settlement fee.
pub fn make_smart_asset_op(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
    force_settlement_offset_percent: u16,
    force_settle_fee_percent: Option<u16>,
) -> AssetCreateOperation {
    let mut op = fixture.make_bitasset(
        name,
        issuer,
        100,
        IssuerPermissions::CHARGE_MARKET_FEE,
        2,
        AssetId::default(),
        Safe::new(MAX_SHARE_SUPPLY),
        None,
        None,
    );
    let bitasset = op.bitasset_opts.as_mut().expect("a bitasset has options");
    bitasset.force_settlement_offset_percent = force_settlement_offset_percent;
    bitasset.extensions.value.force_settle_fee_percent = force_settle_fee_percent;
    op
}

/// `create_smart_asset(name, issuer, offset, fee)` of the force-settle fee
/// tests: push the asset create and return the new asset's id.
pub fn create_smart_asset(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
    force_settlement_offset_percent: u16,
    force_settle_fee_percent: Option<u16>,
) -> Result<AssetId, ChainError> {
    let op = make_smart_asset_op(
        fixture,
        name,
        issuer,
        force_settlement_offset_percent,
        force_settle_fee_percent,
    );
    fixture.trx.operations = vec![Operation::AssetCreate(op)];
    fixture.validate()?;
    let processed = fixture.push_transaction()?;
    fixture.trx_clear();
    object_id_from_result(
        processed
            .operation_results
            .first()
            .cloned()
            .expect("asset create has a result"),
    )
    .and_then(|id| {
        AssetId::from_object_id(id).map_err(|error| ChainError::Chain(error.to_string()))
    })
}

/// `force_global_settle(what, p)` of the C++ fixture: push an
/// `asset_global_settle` operation.
pub fn force_global_settle(fixture: &mut DatabaseFixture, what: AssetId, price: Price) {
    try_force_global_settle(fixture, what, price).unwrap()
}

/// [`force_global_settle`] with the error kept.
pub fn try_force_global_settle(
    fixture: &mut DatabaseFixture,
    what: AssetId,
    price: Price,
) -> Result<(), chain_core::database::ChainError> {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let op = protocol::asset::asset_ops::AssetGlobalSettleOperation {
        issuer: fixture.asset(what).unwrap().issuer,
        asset_to_settle: what,
        settle_price: price,
        ..protocol::asset::asset_ops::AssetGlobalSettleOperation::default()
    };
    fixture.trx.operations.push(Operation::AssetGlobalSettle(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    Ok(())
}

/// The `asset_update_bitasset` operation of an owner changing `asset_id`'s
/// options: `change` edits a copy of the asset's current bitasset options.
pub fn make_bitasset_update_op(
    fixture: &DatabaseFixture,
    asset_id: AssetId,
    change: impl FnOnce(&mut BitassetOptions),
) -> AssetUpdateBitassetOperation {
    let asset = fixture.asset(asset_id).unwrap();
    let mut new_options = asset
        .bitasset_data(&fixture.db)
        .unwrap()
        .options
        .clone();
    change(&mut new_options);
    AssetUpdateBitassetOperation {
        issuer: asset.issuer,
        asset_to_update: asset_id,
        new_options,
        ..AssetUpdateBitassetOperation::default()
    }
}

/// `bid_collateral(who, to_bid, to_cover)` of the C++ fixture.
pub fn bid_collateral(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    to_bid: Asset,
    to_cover: Asset,
) {
    try_bid_collateral(fixture, who, to_bid, to_cover).unwrap()
}

/// [`bid_collateral`] with the error kept: the C++ tests expect some bids to
/// throw.
pub fn try_bid_collateral(
    fixture: &mut DatabaseFixture,
    who: AccountId,
    to_bid: Asset,
    to_cover: Asset,
) -> Result<(), chain_core::database::ChainError> {
    fixture.set_expiration();
    fixture.trx.operations.clear();
    let bid = BidCollateralOperation {
        bidder: who,
        additional_collateral: to_bid,
        debt_covered: to_cover,
        ..BidCollateralOperation::default()
    };
    fixture.trx.operations.push(Operation::BidCollateral(bid));
    fixture.set_fees();
    fixture.validate()?;
    fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    Ok(())
}

/// `propose(op, proposer, timeout)` of the C++ fixture, with the error kept:
/// the C++ tests expect some proposals to throw.
///
/// The pending transaction is only cleared on success, as in the C++.
pub fn try_propose(
    fixture: &mut DatabaseFixture,
    op: Operation,
    proposer: AccountId,
) -> Result<protocol::types::ids::ProposalId, chain_core::database::ChainError> {
    let mut cop = ProposalCreateOperation {
        fee_paying_account: proposer,
        expiration_time: TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 300,
        ),
        ..ProposalCreateOperation::default()
    };
    cop.proposed_ops.push(OpWrapper { op });
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::ProposalCreate(cop));

    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    let processed = fixture.push_transaction()?;
    let result = processed
        .operation_results
        .first()
        .cloned()
        .expect("proposal create has a result");
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies().unwrap();
    let id = object_id_from_result(result).unwrap();
    Ok(protocol::types::ids::ProposalId::from_object_id(id).unwrap())
}

/// `propose(op, proposer, timeout)` of the C++ fixture: wrap the operation in
/// a proposal and push it, returning the proposal id.
pub fn propose(
    fixture: &mut DatabaseFixture,
    op: Operation,
    proposer: AccountId,
) -> protocol::types::ids::ProposalId {
    try_propose(fixture, op, proposer).unwrap()
}

pub fn make_credit_offer_create_op(
    account: AccountId,
    asset_type: AssetId,
    balance: i64,
    fee_rate: u32,
    max_duration: u32,
    min_amount: i64,
    enabled: bool,
    disable_time: TimePointSec,
    acceptable_collateral: CollateralMap,
    acceptable_borrowers: BorrowersMap,
) -> CreditOfferCreateOperation {
    CreditOfferCreateOperation {
        owner_account: account,
        asset_type,
        balance: Safe::new(balance),
        fee_rate,
        max_duration_seconds: max_duration,
        min_deal_amount: Safe::new(min_amount),
        enabled,
        auto_disable_time: disable_time,
        acceptable_collateral,
        acceptable_borrowers,
        ..CreditOfferCreateOperation::default()
    }
}

/// `create_credit_offer(..)` of the C++ fixture: push the operation and return
/// the new offer's id (the C++ returns the object reference).
#[allow(clippy::too_many_arguments)]
pub fn create_credit_offer(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    asset_type: AssetId,
    balance: i64,
    fee_rate: u32,
    max_duration: u32,
    min_amount: i64,
    enabled: bool,
    disable_time: TimePointSec,
    acceptable_collateral: CollateralMap,
    acceptable_borrowers: BorrowersMap,
) -> Result<CreditOfferId, ChainError> {
    let op = make_credit_offer_create_op(
        account,
        asset_type,
        balance,
        fee_rate,
        max_duration,
        min_amount,
        enabled,
        disable_time,
        acceptable_collateral,
        acceptable_borrowers,
    );
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditOfferCreate(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    let processed = fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    let id = object_id_from_result(
        processed
            .operation_results
            .first()
            .cloned()
            .expect("credit offer create has a result"),
    )?;
    CreditOfferId::from_object_id(id).map_err(|error| ChainError::Chain(error.to_string()))
}

/// `make_credit_offer_delete_op(account, offer_id)`.
pub fn make_credit_offer_delete_op(
    account: AccountId,
    offer_id: CreditOfferId,
) -> CreditOfferDeleteOperation {
    CreditOfferDeleteOperation {
        owner_account: account,
        offer_id,
        ..CreditOfferDeleteOperation::default()
    }
}

/// `delete_credit_offer(account, offer_id)`: push and return the released
/// asset.
pub fn delete_credit_offer(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    offer_id: CreditOfferId,
) -> Result<Asset, ChainError> {
    let op = make_credit_offer_delete_op(account, offer_id);
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditOfferDelete(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    let processed = fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    match processed.operation_results.first().cloned() {
        Some(OperationResult::Asset(released)) => Ok(released),
        other => Err(ChainError::Chain(format!(
            "credit offer delete returned {other:?}"
        ))),
    }
}

/// `make_credit_offer_update_op(..)`: every optional field is `None` when the
/// C++ passes `{}`.
#[allow(clippy::too_many_arguments)]
pub fn make_credit_offer_update_op(
    account: AccountId,
    offer_id: CreditOfferId,
    delta_amount: Option<Asset>,
    new_fee_rate: Option<u32>,
    max_duration_seconds: Option<u32>,
    min_deal_amount: Option<i64>,
    enabled: Option<bool>,
    auto_disable_time: Option<TimePointSec>,
    acceptable_collateral: Option<CollateralMap>,
    acceptable_borrowers: Option<BorrowersMap>,
) -> CreditOfferUpdateOperation {
    CreditOfferUpdateOperation {
        owner_account: account,
        offer_id,
        delta_amount,
        fee_rate: new_fee_rate,
        max_duration_seconds,
        min_deal_amount: min_deal_amount.map(Safe::new),
        enabled,
        auto_disable_time,
        acceptable_collateral,
        acceptable_borrowers,
        ..CreditOfferUpdateOperation::default()
    }
}

/// `update_credit_offer(..)` of the C++ fixture.
#[allow(clippy::too_many_arguments)]
pub fn update_credit_offer(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    offer_id: CreditOfferId,
    delta_amount: Option<Asset>,
    new_fee_rate: Option<u32>,
    max_duration_seconds: Option<u32>,
    min_deal_amount: Option<i64>,
    enabled: Option<bool>,
    auto_disable_time: Option<TimePointSec>,
    acceptable_collateral: Option<CollateralMap>,
    acceptable_borrowers: Option<BorrowersMap>,
) -> Result<(), ChainError> {
    let op = make_credit_offer_update_op(
        account,
        offer_id,
        delta_amount,
        new_fee_rate,
        max_duration_seconds,
        min_deal_amount,
        enabled,
        auto_disable_time,
        acceptable_collateral,
        acceptable_borrowers,
    );
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditOfferUpdate(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()
}

/// `make_credit_offer_accept_op(..)`.
#[allow(clippy::too_many_arguments)]
pub fn make_credit_offer_accept_op(
    account: AccountId,
    offer_id: CreditOfferId,
    borrow_amount: Asset,
    collateral: Asset,
    max_fee_rate: u32,
    min_duration: u32,
    auto_repay: Option<u8>,
) -> CreditOfferAcceptOperation {
    let mut op = CreditOfferAcceptOperation {
        borrower: account,
        offer_id,
        borrow_amount,
        collateral,
        max_fee_rate,
        min_duration_seconds: min_duration,
        ..CreditOfferAcceptOperation::default()
    };
    op.extensions.value.auto_repay = auto_repay;
    op
}

/// `borrow_from_credit_offer(account, offer_id, borrow_amount, collateral)`
/// with the C++ defaults `max_fee_rate = GRAPHENE_FEE_RATE_DENOM`,
/// `min_duration = 0`, `auto_repay = {}`.
pub fn borrow_from_credit_offer(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    offer_id: CreditOfferId,
    borrow_amount: Asset,
    collateral: Asset,
) -> Result<CreditDealId, ChainError> {
    borrow_from_credit_offer_with(
        fixture,
        account,
        offer_id,
        borrow_amount,
        collateral,
        FEE_RATE_DENOM,
        0,
        None,
    )
}

/// `borrow_from_credit_offer(..)` of the C++ fixture: push the accept and
/// return the new deal's id (the C++ returns the object reference), checking
/// the operation result like the C++ helper does.
#[allow(clippy::too_many_arguments)]
pub fn borrow_from_credit_offer_with(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    offer_id: CreditOfferId,
    borrow_amount: Asset,
    collateral: Asset,
    max_fee_rate: u32,
    min_duration: u32,
    auto_repay: Option<u8>,
) -> Result<CreditDealId, ChainError> {
    let op = make_credit_offer_accept_op(
        account,
        offer_id,
        borrow_amount,
        collateral,
        max_fee_rate,
        min_duration,
        auto_repay,
    );
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditOfferAccept(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    let processed = fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    let Some(OperationResult::Extendable(result)) = processed.operation_results.first() else {
        return Err(ChainError::Chain(
            "credit offer accept returned no extendable result".to_string(),
        ));
    };
    let result = &result.value;
    let owner = fixture
        .db
        .get::<chain_core::defi::CreditOfferObject>(offer_id.to_object_id())?
        .owner_account;
    let mut expected_accounts = FlatSet::new();
    expected_accounts.insert(owner);
    require!(result.impacted_accounts.is_some());
    check!(
        result.impacted_accounts.clone().unwrap() == expected_accounts,
        "impacted accounts of the accept"
    );
    require!(result.new_objects.is_some());
    let new_objects = result.new_objects.clone().unwrap();
    require_eq!(new_objects.len(), 1usize);
    CreditDealId::from_object_id(new_objects.as_slice()[0])
        .map_err(|error| ChainError::Chain(error.to_string()))
}

/// `make_credit_deal_repay_op(account, deal_id, repay_amount, credit_fee)`.
pub fn make_credit_deal_repay_op(
    account: AccountId,
    deal_id: CreditDealId,
    repay_amount: Asset,
    credit_fee: Asset,
) -> CreditDealRepayOperation {
    CreditDealRepayOperation {
        account,
        deal_id,
        repay_amount,
        credit_fee,
        ..CreditDealRepayOperation::default()
    }
}

/// `repay_credit_deal(account, deal_id, repay_amount, credit_fee)`: push and
/// return the extendable result's details.
pub fn repay_credit_deal(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    deal_id: CreditDealId,
    repay_amount: Asset,
    credit_fee: Asset,
) -> Result<ExtendableOperationResultDtl, ChainError> {
    let op = make_credit_deal_repay_op(account, deal_id, repay_amount, credit_fee);
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditDealRepay(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    let processed = fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()?;
    match processed.operation_results.first().cloned() {
        Some(OperationResult::Extendable(result)) => Ok(result.value),
        other => Err(ChainError::Chain(format!(
            "credit deal repay returned {other:?}"
        ))),
    }
}

/// `make_credit_deal_update_op(account, deal_id, auto_repay)`.
pub fn make_credit_deal_update_op(
    account: AccountId,
    deal_id: CreditDealId,
    auto_repay: u8,
) -> CreditDealUpdateOperation {
    CreditDealUpdateOperation {
        account,
        deal_id,
        auto_repay,
        ..CreditDealUpdateOperation::default()
    }
}

/// `update_credit_deal(account, deal_id, auto_repay)`.
pub fn update_credit_deal(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    deal_id: CreditDealId,
    auto_repay: u8,
) -> Result<(), ChainError> {
    let op = make_credit_deal_update_op(account, deal_id, auto_repay);
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditDealUpdate(op));
    fixture.set_fees();
    fixture.validate()?;
    fixture.set_expiration();
    fixture.push_transaction()?;
    fixture.trx.operations.clear();
    fixture.verify_asset_supplies()
}

/// `create_worker(owner, daily_pay, duration)` of the C++ fixture.
pub fn create_worker(
    fixture: &mut DatabaseFixture,
    owner: AccountId,
    daily_pay: i64,
    duration_secs: u32,
) -> protocol::types::ids::WorkerId {
    let begin = fixture.db.head_block_time();
    let op = WorkerCreateOperation {
        owner,
        daily_pay: Safe::new(daily_pay),
        initializer: WorkerInitializer::Burn(BurnWorkerInitializer {}),
        work_begin_date: begin,
        work_end_date: TimePointSec::new(begin.sec_since_epoch() + duration_secs),
        ..WorkerCreateOperation::default()
    };
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::WorkerCreate(op));
    fixture.validate().unwrap();
    let processed = fixture.push_transaction().unwrap();
    fixture.trx.operations.clear();
    let id = object_id_from_result(
        processed
            .operation_results
            .first()
            .cloned()
            .expect("worker create has a result"),
    )
    .unwrap();
    protocol::types::ids::WorkerId::from_object_id(id).unwrap()
}

/// `vote_for_committee_and_witnesses(num_committee, num_witness)` of the C++
/// fixture: init0 votes for the first members and witnesses by id.
pub fn vote_for_committee_and_witnesses(
    fixture: &mut DatabaseFixture,
    num_committee: u16,
    num_witness: u16,
) {
    let init0 = fixture.get_account("init0").unwrap();
    fixture
        .fund(
            init0,
            Asset::new(
                10,
                AssetId::default(),
            ),
        )
        .unwrap();

    let mut votes: protocol::auth::compat::FlatSet<protocol::auth::vote::VoteIdType> =
        protocol::auth::compat::FlatSet::new();

    let witness_index = fixture
        .db
        .get_index_type::<chain_core::governance::WitnessIndex>()
        .unwrap();
    let witness_count = witness_index.indices().by_id.iter().count() as u16;
    let num_witness = num_witness.min(witness_count);
    for (_, id) in witness_index.indices().by_id.iter().take(num_witness as usize) {
        votes.insert(witness_index.indices().get(*id).unwrap().vote_id);
    }

    let committee_index = fixture
        .db
        .get_index_type::<chain_core::governance::CommitteeMemberIndex>()
        .unwrap();
    let committee_count = committee_index.indices().by_id.iter().count() as u16;
    let num_committee = num_committee.min(committee_count);
    for (_, id) in committee_index
        .indices()
        .by_id
        .iter()
        .take(num_committee as usize)
    {
        votes.insert(committee_index.indices().get(*id).unwrap().vote_id);
    }

    let mut op = AccountUpdateOperation {
        account: init0,
        new_options: Some(fixture.account(init0).unwrap().options.clone()),
        ..AccountUpdateOperation::default()
    };
    let options = op.new_options.as_mut().unwrap();
    options.votes = votes;
    options.num_witness = num_witness;
    options.num_committee = num_committee;

    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::AccountUpdate(op));
    fixture.set_fees();
    fixture.validate().unwrap();
    fixture.push_transaction().unwrap();
    fixture.trx.operations.clear();
}

/// Convert the fixture's [`FixtureOptionsMap`] into the application's option
/// map, so [`Application::initialize`] sees the same settings as the C++
/// `database_fixture` application.
///
/// The application's map is two `boost::program_options::variables_map`
/// layers, and a `VariablesMap` is only built by `store` from a parsed command
/// line. Each fixture option becomes a one-option description with the value
/// as its default, so storing an empty command line yields exactly the
/// fixture's map. List options are skipped: no case in this batch reads one
/// through the application (the fixture keeps them for the plugin waves).
pub(crate) fn application_options(fixture_options: &FixtureOptionsMap) -> app_core::config_util::OptionsMap {
    let mut description = OptionsDescription::new("chain-tests fixture");
    for name in fixture_options.names() {
        let spec = match fixture_options.get(name).expect("iterated name") {
            OptionValue::Bool(value) => OptionSpec::value(name).default_value(if *value {
                "true"
            } else {
                "false"
            }),
            OptionValue::U32(value) => OptionSpec::value(name).default_value(&value.to_string()),
            OptionValue::U64(value) => OptionSpec::value(name).default_value(&value.to_string()),
            OptionValue::I64(value) => OptionSpec::value(name).default_value(&value.to_string()),
            OptionValue::String(value) | OptionValue::Path(value) => {
                OptionSpec::value(name).default_value(value)
            }
            OptionValue::Strings(_) => continue,
        };
        description = description.add_option(spec);
    }
    let variables = parse_tokens(&[], &description)
        .expect("empty command line")
        .store(&description)
        .expect("defaults of the description");
    app_core::config_util::OptionsMap::with_command_line(variables)
}

/// A [`DatabaseFixture`] together with the application APIs of the C++
/// fixture.
///
/// The C++ `database_fixture` owns a started `graphene::app::application`; the
/// port's fixture drives the chain database directly, so the application is a
/// separate object. [`with_app`](Self::with_app) lends the fixture's database
/// to the application for the duration of an API call (by swapping the two
/// `chain_core::Database` values), so the APIs read exactly the chain state
/// the fixture built. The application itself is initialized with the test's
/// options, which is all the API objects read besides the database.
pub struct AppFixture {
    /// The chain fixture.
    pub fixture: DatabaseFixture,
    /// The application whose APIs are called.
    pub app: Application,
}

impl AppFixture {
    /// The fixture and application of a test case.
    pub fn for_test(test_name: &str, suite_name: &str) -> Self {
        let fixture = parity_vectors::database_fixture::DatabaseFixture::for_test(
            test_name, suite_name,
        );
        AppFixture::with_fixture(fixture)
    }

    /// [`for_test`](Self::for_test) around an already-built fixture, for a
    /// test that sets up the chain before it needs the application APIs.
    pub fn with_fixture(fixture: DatabaseFixture) -> Self {
        let app = Application::new();
        // The C++ fixture's application always loads the api_helper_indexes
        // plugin, which registers the secondary indexes that
        // get_full_accounts reads (balances by account, proposal approvals,
        // ...) and sets has_api_helper_indexes_plugin in the app options.
        // Register it before initialize so the options see it, then start it
        // on the fixture's database (the plugin's own tests do the same).
        app.add_available_plugin(Box::new(
            plugin_api_helper_indexes::plugin::ApiHelperIndexesPlugin::new(&app),
        ));
        app.enable_plugin("api_helper_indexes")
            .unwrap_or_else(|error| panic!("cannot enable api_helper_indexes: {error}"));
        app.initialize(&fixture.data_dir, application_options(&fixture.options.options))
            .unwrap_or_else(|error| panic!("cannot initialize the application: {error}"));
        let mut fixture = fixture;
        app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
            .expect("the application always owns a database handle");
        app.with_plugin_as::<plugin_api_helper_indexes::plugin::ApiHelperIndexesPlugin, _>(
            "api_helper_indexes",
            |plugin| plugin.plugin_startup(),
        )
        .unwrap_or_else(|error| panic!("cannot start api_helper_indexes: {error}"))
        .unwrap_or_else(|error| panic!("cannot start api_helper_indexes: {error}"));
        app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
            .expect("the application always owns a database handle");
        AppFixture { fixture, app }
    }

    /// Run `f` with the fixture's database installed in the application.
    ///
    /// The application starts with its own empty database; it is swapped with
    /// the fixture's for the call and swapped back afterwards.
    pub fn with_app<R>(&mut self, f: impl FnOnce(&Application) -> R) -> R {
        let AppFixture { fixture, app } = self;
        app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
            .expect("the application always owns a database handle");
        let result = f(app);
        app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
            .expect("the application always owns a database handle");
        result
    }
}

#[cfg(test)]
#[test]
fn pending_transaction_not_double_applied_with_skip_dupe_check() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut f = DatabaseFixture::for_test("pending_check", "pending_check");
    actors!(f, alice, bob);
    f.fund(alice.id, Asset::new(100_000, AssetId::default())).unwrap();
    let before = f.get_balance(bob.id, AssetId::default());
    f.transfer(alice.id, bob.id, Asset::new(1234, AssetId::default())).unwrap();
    assert_eq!(f.get_balance(bob.id, AssetId::default()), before + 1234);
    let skip = SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK;
    f.generate_block_with(skip, &keys::null_private_key(), 0);
    assert_eq!(f.get_balance(bob.id, AssetId::default()), before + 1234, "double application after block");
    f.generate_block_with(skip, &keys::null_private_key(), 0);
    assert_eq!(f.get_balance(bob.id, AssetId::default()), before + 1234, "double application on next block");
    // Same with skip_transaction_dupe_check enabled (C++ `~0` fixture skip mask).
    f.transfer(alice.id, bob.id, Asset::new(4321, AssetId::default())).unwrap();
    f.generate_block();
    assert_eq!(f.get_balance(bob.id, AssetId::default()), before + 1234 + 4321,
        "double application with skip_dupe_check");
}

mod tests {
    use super::*;

    #[test]
    fn ranges_are_inclusive_and_deterministic() {
        let mut first = TestRng::from_name("ranges");
        let mut second = TestRng::from_name("ranges");
        for _ in 0..1000 {
            let value = first.uniform_i64(1, 3);
            assert!((1..=3).contains(&value));
            assert_eq!(value, second.uniform_i64(1, 3));
        }
        assert_eq!(first.uniform_u16(0, 65535), second.uniform_u16(0, 65535));
        assert_eq!(
            first.uniform_i16(1001, 32767),
            second.uniform_i16(1001, 32767)
        );
    }

    #[test]
    fn a_single_value_range_is_that_value() {
        let mut rng = TestRng::new(7);
        assert_eq!(rng.uniform_i64(42, 42), 42);
        assert_eq!(rng.uniform_u16(9, 9), 9);
    }
}

/// `create_account_2_keys(name, active, owner)`: an account whose active and
/// owner authorities are one key each.
pub fn create_account_2_keys(
    fixture: &mut DatabaseFixture,
    name: &str,
    active: &platform_crypto::ecc::PrivateKey,
    owner: &platform_crypto::ecc::PrivateKey,
) -> AccountId {
    use protocol::auth::authority::Authority;

    let mut op = fixture.make_account(name, parity_vectors::keys::public_key_of(owner));
    op.active = Authority::with_threshold(1);
    op.active.add_key_authority(parity_vectors::keys::public_key_of(active), 1);
    op.owner = Authority::with_threshold(1);
    op.owner.add_key_authority(parity_vectors::keys::public_key_of(owner), 1);
    fixture.trx.operations = vec![protocol::core::operations::Operation::AccountCreate(op)];
    fixture.set_fees();
    fixture.set_expiration();
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
    parity_vectors::genesis::account_by_name(&fixture.db, name).unwrap()
}

/// `upgrade_to_lifetime_member(account_id)`.
pub fn upgrade_to_lifetime_member(fixture: &mut DatabaseFixture, account: AccountId) {
    let mut op = protocol::auth::account::AccountUpgradeOperation {
        account_to_upgrade: account,
        upgrade_to_lifetime_member: true,
        ..protocol::auth::account::AccountUpgradeOperation::default()
    };
    let fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_operation(&protocol::core::operations::Operation::AccountUpgrade(op.clone()))
        .unwrap();
    op.fee = protocol::auth::compat::Asset::new(fee.amount.get(), fee.asset_id);
    fixture
        .push_operation_void(protocol::core::operations::Operation::AccountUpgrade(op))
        .unwrap();
}

/// `set_icr_for_asset(aid, icr)` of the C++ fixture: update the bitasset
/// options' initial collateral ratio.
pub fn set_icr_for_asset(fixture: &mut DatabaseFixture, asset_id: AssetId, icr: Option<u16>) {
    try_set_icr_for_asset(fixture, asset_id, icr).unwrap()
}

/// [`set_icr_for_asset`] with the error kept.
pub fn try_set_icr_for_asset(
    fixture: &mut DatabaseFixture,
    asset_id: AssetId,
    icr: Option<u16>,
) -> Result<(), chain_core::database::ChainError> {
    let asset = fixture
        .db
        .get::<chain_core::asset::AssetObject>(asset_id.to_object_id())
        .expect("the asset exists")
        .clone();
    let bitasset_id = asset.bitasset_data_id.expect("a market-issued asset");
    let bitasset = fixture
        .db
        .get::<chain_core::asset::AssetBitassetDataObject>(bitasset_id.to_object_id())
        .expect("the bitasset data exists")
        .clone();
    let mut options = bitasset.options.clone();
    options.extensions.value.initial_collateral_ratio = icr;
    let op = protocol::asset::asset_ops::AssetUpdateBitassetOperation {
        issuer: asset.issuer,
        asset_to_update: asset_id,
        new_options: options,
        ..protocol::asset::asset_ops::AssetUpdateBitassetOperation::default()
    };
    fixture
        .push_operation_void(protocol::core::operations::Operation::AssetUpdateBitasset(op))
}

/// `create_vesting_balance_object(account, balance_type)`: create the object
/// directly, as the C++ fixture does (the type is set by the system, not by
/// an operation).
pub fn create_vesting_balance_object(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    balance_type: chain_core::vesting::VestingBalanceType,
) -> Result<chain_core::prelude::ObjectIdType, chain_core::database::ChainError> {
    Ok(fixture
        .db
        .create::<chain_core::vesting::VestingBalanceObject, _>(|vbo| {
            vbo.owner = account;
            vbo.balance = Asset::default();
            vbo.policy = chain_core::vesting::VestingPolicy::default();
            vbo.balance_type = balance_type;
        })?)
}

/// `asset_update_blacklist_authority(issuer, asset, authority, key)`.
pub fn asset_update_blacklist_authority(
    fixture: &mut DatabaseFixture,
    issuer: AccountId,
    asset: AssetId,
    authority: AccountId,
) {
    let object = fixture
        .db
        .get::<chain_core::asset::AssetObject>(asset.to_object_id())
        .unwrap()
        .clone();
    let mut options = object.options.clone();
    options.blacklist_authorities.insert(authority);
    fixture
        .push_operation_void(protocol::core::operations::Operation::AssetUpdate(
            protocol::asset::asset_ops::AssetUpdateOperation {
                issuer,
                asset_to_update: asset,
                new_options: options,
                ..protocol::asset::asset_ops::AssetUpdateOperation::default()
            },
        ))
        .unwrap();
}

/// `add_account_to_blacklist(authority, account, key)`.
pub fn add_account_to_blacklist(
    fixture: &mut DatabaseFixture,
    authority: AccountId,
    account: AccountId,
) {
    fixture
        .push_operation_void(protocol::core::operations::Operation::AccountWhitelist(
            protocol::auth::account::AccountWhitelistOperation {
                authorizing_account: authority,
                account_to_list: account,
                new_listing: protocol::auth::account::AccountListing::BlackListed as u8,
                ..protocol::auth::account::AccountWhitelistOperation::default()
            },
        ))
        .unwrap();
}
