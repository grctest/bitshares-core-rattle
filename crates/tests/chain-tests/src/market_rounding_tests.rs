//! Port of `tests/tests/market_rounding_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE(market_rounding_tests,
//! database_fixture)`. Every case builds the same small USD bitasset market and
//! checks exact balances and order remainders across the limit/call matching
//! paths, before and after the hard forks the C++ gates them on.
//!
//! `trade_amount_equals_zero` and `trade_amount_equals_zero_after_hf_184` read
//! the `market_history` plugin's order-history index, as the C++ helper
//! `get_market_order_history` does. The plugin is not started by
//! [`AppFixture`](crate::helpers::AppFixture), so the port initializes it on the
//! fixture database and feeds it each applied block after the fact (chain-core
//! keeps the block's operations for an embedder that dispatches the signal
//! afterwards; see `Database::restore_applied_operations`).

use chain_core::hardfork::{hardfork_555_time, hardfork_core_184_time, hardfork_core_342_time};
use chain_core::market::{CallOrderObject, LimitOrderObject};
use chain_core::prelude::AbstractObject;
use parity_vectors::actors::Actor;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL, maximum_time};
use parity_vectors::{actor, actors, check, check_eq};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::core::base::TimePointSec;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{
    borrow, create_bitasset_default, create_sell_order, publish_feed, update_feed_producers,
    MarketHistoryHarness,
};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `asset_object::amount(n)`: an amount of the asset.
fn amount(fixture: &DatabaseFixture, asset: AssetId, value: i64) -> Asset {
    fixture.asset(asset).unwrap().amount(value)
}

/// `create_sell_order(user, amount, recv)` with the C++ defaults.
fn sell(
    fixture: &mut DatabaseFixture,
    user: AccountId,
    amount: Asset,
    recv: Asset,
) -> Option<ObjectIdType> {
    create_sell_order(
        fixture,
        user,
        amount,
        recv,
        maximum_time(),
        Price::unit_price(AssetId::default()),
    )
}

/// [`sell`] with its arguments evaluated before the fixture is borrowed
/// mutably.
macro_rules! sell {
    ($fixture:expr, $user:expr, $amount:expr, $recv:expr $(,)?) => {{
        let user = $user;
        let amount = $amount;
        let recv = $recv;
        sell(&mut $fixture, user, amount, recv)
    }};
}

/// [`borrow`] with its arguments evaluated before the fixture is borrowed
/// mutably.
macro_rules! borrow {
    ($fixture:expr, $who:expr, $what:expr, $collateral:expr $(,)?) => {{
        let who = $who;
        let what = $what;
        let collateral = $collateral;
        borrow(&mut $fixture, who, what, collateral)
    }};
}

fn advance(fixture: &mut DatabaseFixture, timestamp: TimePointSec) {
    fixture
        .generate_blocks_until(timestamp, true, SKIP_ALL)
        .unwrap();
}

/// `generate_blocks( time )` at a hard fork: the C++ first stops just before
/// it, then generates up to the next maintenance time.
fn advance_to_hardfork(fixture: &mut DatabaseFixture, hardfork: TimePointSec) {
    let mi = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    advance(fixture, TimePointSec::new(hardfork.sec_since_epoch() - mi));
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    advance(fixture, next_maintenance);
    fixture.set_expiration();
}

/// Anything that names a chain object: a raw id or a typed one.
trait ToObjectId {
    fn object_id(self) -> ObjectIdType;
}

impl ToObjectId for ObjectIdType {
    fn object_id(self) -> ObjectIdType {
        self
    }
}

impl<K: chain_core::prelude::ObjectIdKind> ToObjectId
    for protocol::types::object_id::TypedObjectId<K>
{
    fn object_id(self) -> ObjectIdType {
        self.to_object_id()
    }
}

fn call_exists(fixture: &DatabaseFixture, id: impl ToObjectId) -> bool {
    let id = id.object_id();
    fixture.db.find::<CallOrderObject>(id).unwrap().is_some()
}

fn order_exists(fixture: &DatabaseFixture, id: impl ToObjectId) -> bool {
    let id = id.object_id();
    fixture.db.find::<LimitOrderObject>(id).unwrap().is_some()
}

fn call(fixture: &DatabaseFixture, id: impl ToObjectId) -> CallOrderObject {
    let id = id.object_id();
    fixture.db.get::<CallOrderObject>(id).unwrap().clone()
}

fn order(fixture: &DatabaseFixture, id: impl ToObjectId) -> LimitOrderObject {
    let id = id.object_id();
    fixture.db.get::<LimitOrderObject>(id).unwrap().clone()
}

/// `bitusd.amount(n) / core.amount(m)`: the feed price.
fn feed_price(
    fixture: &DatabaseFixture,
    bitusd: AssetId,
    bit_amount: i64,
    core_amount: i64,
) -> Price {
    &amount(fixture, bitusd, bit_amount) / &core(core_amount)
}

/// The market setup shared by the bitasset cases: the actors, the `USDBIT`
/// asset fed by `feedproducer`, and the core funding of the borrowers.
struct MarketSetup {
    bitusd: AssetId,
    core_id: AssetId,
    buyer: Actor,
    seller: Actor,
    borrower: Actor,
    borrower2: Actor,
    borrower3: Actor,
    borrower4: Actor,
    feedproducer: Actor,
}

fn market_setup(fixture: &mut DatabaseFixture) -> MarketSetup {
    actors!(
        *fixture, buyer, seller, borrower, borrower2, borrower3, borrower4, feedproducer
    );
    let bitusd = create_bitasset_default(fixture, "USDBIT", feedproducer.id);
    update_feed_producers(fixture, bitusd, &[feedproducer.id]);
    let core_id = AssetId::default();

    let init_balance = 1000000i64;
    for account in [
        buyer.id,
        borrower.id,
        borrower2.id,
        borrower3.id,
        borrower4.id,
    ] {
        fixture
            .transfer(AccountId::default(), account, core(init_balance))
            .unwrap();
    }
    MarketSetup {
        bitusd,
        core_id,
        buyer,
        seller,
        borrower,
        borrower2,
        borrower3,
        borrower4,
        feedproducer,
    }
}

/// `publish_feed( bitusd, feedproducer, current_feed )` with MCR 1750 and MSSR
/// 1100, as every market-rounding case sets them.
fn publish_market_feed(
    fixture: &mut DatabaseFixture,
    bitusd: AssetId,
    feedproducer: AccountId,
    bit_amount: i64,
    core_amount: i64,
) {
    let settlement_price = feed_price(fixture, bitusd, bit_amount, core_amount);
    let feed = PriceFeed {
        settlement_price,
        maintenance_collateral_ratio: 1750,
        maximum_short_squeeze_ratio: 1100,
        ..PriceFeed::default()
    };
    publish_feed(fixture, bitusd, feedproducer, &feed, None);
}

/// `market_rounding_tests/trade_amount_equals_zero`.
#[test]
fn trade_amount_equals_zero() {
    let mut fixture = fixture_for("trade_amount_equals_zero", "market_rounding_tests");
    advance(&mut fixture, hardfork_555_time());
    fixture.generate_block();
    fixture.set_expiration();

    let test_id = fixture.create_user_issued_asset("UIATEST").unwrap();
    let core_id = AssetId::default();
    actor!(fixture, seller1);
    actor!(fixture, buyer1);

    fixture
        .transfer(AccountId::default(), seller1.id, core(100000000))
        .unwrap();
    fixture
        .issue_uia(buyer1.id, amount(&fixture, test_id, 10000000))
        .unwrap();

    check_eq!(fixture.get_balance(buyer1.id, core_id), 0);
    check_eq!(fixture.get_balance(buyer1.id, test_id), 10000000);
    check_eq!(fixture.get_balance(seller1.id, test_id), 0);
    check_eq!(fixture.get_balance(seller1.id, core_id), 100000000);

    sell!(fixture, seller1.id, core(1), amount(&fixture, test_id, 2));
    sell!(fixture, seller1.id, core(1), amount(&fixture, test_id, 2));
    sell!(fixture, buyer1.id, amount(&fixture, test_id, 3), core(1));

    check_eq!(fixture.get_balance(buyer1.id, core_id), 1);
    check_eq!(fixture.get_balance(buyer1.id, test_id), 9999997);
    check_eq!(fixture.get_balance(seller1.id, core_id), 99999998);
    check_eq!(fixture.get_balance(seller1.id, test_id), 3);

    let mut harness = MarketHistoryHarness::start(&mut fixture);
    harness.generate_block(&mut fixture);

    let result = harness.market_order_history(&fixture, core_id, test_id);
    check_eq!(result.len(), 4usize);
    check!(result[0].op.pays == amount(&fixture, core_id, 0));
    check!(result[0].op.receives == amount(&fixture, test_id, 1));
    check!(result[1].op.pays == amount(&fixture, test_id, 1));
    check!(result[1].op.receives == amount(&fixture, core_id, 0));
    check!(result[2].op.pays == amount(&fixture, core_id, 1));
    check!(result[2].op.receives == amount(&fixture, test_id, 2));
    check!(result[3].op.pays == amount(&fixture, test_id, 2));
    check!(result[3].op.receives == amount(&fixture, core_id, 1));
}

/// `market_rounding_tests/trade_amount_equals_zero_after_hf_184`: the
/// something-for-nothing bug is fixed after the hard fork.
#[test]
fn trade_amount_equals_zero_after_hf_184() {
    let mut fixture = fixture_for(
        "trade_amount_equals_zero_after_hf_184",
        "market_rounding_tests",
    );
    advance_to_hardfork(&mut fixture, hardfork_core_184_time());

    let test_id = fixture.create_user_issued_asset("UIATEST").unwrap();
    let core_id = AssetId::default();
    actor!(fixture, seller1);
    actor!(fixture, buyer1);

    fixture
        .transfer(AccountId::default(), seller1.id, core(100000000))
        .unwrap();
    fixture
        .issue_uia(buyer1.id, amount(&fixture, test_id, 10000000))
        .unwrap();

    check_eq!(fixture.get_balance(buyer1.id, core_id), 0);
    check_eq!(fixture.get_balance(buyer1.id, test_id), 10000000);
    check_eq!(fixture.get_balance(seller1.id, test_id), 0);
    check_eq!(fixture.get_balance(seller1.id, core_id), 100000000);

    sell!(fixture, seller1.id, core(1), amount(&fixture, test_id, 2));
    sell!(fixture, seller1.id, core(1), amount(&fixture, test_id, 2));
    sell!(fixture, buyer1.id, amount(&fixture, test_id, 3), core(1));

    check_eq!(fixture.get_balance(buyer1.id, core_id), 1);
    check_eq!(fixture.get_balance(buyer1.id, test_id), 9999998);
    check_eq!(fixture.get_balance(seller1.id, core_id), 99999998);
    check_eq!(fixture.get_balance(seller1.id, test_id), 2);

    let mut harness = MarketHistoryHarness::start(&mut fixture);
    harness.generate_block(&mut fixture);

    let result = harness.market_order_history(&fixture, core_id, test_id);
    check_eq!(result.len(), 2usize);
    check!(result[0].op.pays == amount(&fixture, core_id, 1));
    check!(result[0].op.receives == amount(&fixture, test_id, 2));
    check!(result[1].op.pays == amount(&fixture, test_id, 2));
    check!(result[1].op.receives == amount(&fixture, core_id, 1));
}

/// `market_rounding_tests/limit_limit_rounding_test1`.
#[test]
fn limit_limit_rounding_test1() {
    let mut fixture = fixture_for("limit_limit_rounding_test1", "market_rounding_tests");
    advance(&mut fixture, hardfork_555_time());
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, seller, buyer);
    let test_id = fixture.create_user_issued_asset("UIATEST").unwrap();
    let core_id = AssetId::default();

    fixture
        .transfer(AccountId::default(), seller.id, core(100000000))
        .unwrap();
    fixture
        .issue_uia(buyer.id, amount(&fixture, test_id, 10000000))
        .unwrap();

    check_eq!(fixture.get_balance(buyer.id, core_id), 0);
    check_eq!(fixture.get_balance(buyer.id, test_id), 10000000);
    check_eq!(fixture.get_balance(seller.id, test_id), 0);
    check_eq!(fixture.get_balance(seller.id, core_id), 100000000);

    // Seller sells 3 core for 31 test, price 10.33 test per core.
    let sell_id = sell!(fixture,
        seller.id,
        core(3),
        amount(&fixture, test_id, 31),
    )
    .expect("the sell order is not matched yet");

    // Buyer buys 2 core with 25 test, price 12.5 test per core; the order is
    // filled immediately.
    check!(
        sell!(fixture, buyer.id, amount(&fixture, test_id, 25), core(2)).is_none()
    );

    check_eq!(order(&fixture, sell_id).for_sale, 1); // 2 core sold, 1 remaining
    check_eq!(fixture.get_balance(seller.id, core_id), 99999997);
    check_eq!(fixture.get_balance(seller.id, test_id), 25); // seller got 25 test
    check_eq!(fixture.get_balance(buyer.id, core_id), 2); // buyer got 2 core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999975); // buyer paid 25 test

    fixture.generate_block();

    // Buyer buys 2 core with 25 test, price 12.5 test per core.
    let buy_id = sell!(fixture, buyer.id, amount(&fixture, test_id, 25), core(2))
        .expect("the buy order has a remainder");

    fixture.generate_block();

    check!(!order_exists(&fixture, sell_id)); // sell order is filled
    check_eq!(order(&fixture, buy_id).for_sale, 15); // 10 test sold, 15 remaining
    check_eq!(fixture.get_balance(seller.id, core_id), 99999997);
    check_eq!(fixture.get_balance(seller.id, test_id), 35); // seller got 10 more
    check_eq!(fixture.get_balance(buyer.id, core_id), 3); // buyer got 1 more core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999950);
}

/// `market_rounding_tests/limit_limit_rounding_test1_after_hf_342`.
#[test]
fn limit_limit_rounding_test1_after_hf_342() {
    let mut fixture = fixture_for(
        "limit_limit_rounding_test1_after_hf_342",
        "market_rounding_tests",
    );
    advance_to_hardfork(&mut fixture, hardfork_core_342_time());

    actors!(fixture, seller, buyer);
    let test_id = fixture.create_user_issued_asset("UIATEST").unwrap();
    let core_id = AssetId::default();

    fixture
        .transfer(AccountId::default(), seller.id, core(100000000))
        .unwrap();
    fixture
        .issue_uia(buyer.id, amount(&fixture, test_id, 10000000))
        .unwrap();

    check_eq!(fixture.get_balance(buyer.id, core_id), 0);
    check_eq!(fixture.get_balance(buyer.id, test_id), 10000000);
    check_eq!(fixture.get_balance(seller.id, test_id), 0);
    check_eq!(fixture.get_balance(seller.id, core_id), 100000000);

    let sell_id = sell!(fixture,
        seller.id,
        core(3),
        amount(&fixture, test_id, 31),
    )
    .expect("the sell order is not matched yet");

    check!(
        sell!(fixture, buyer.id, amount(&fixture, test_id, 25), core(2)).is_none()
    );

    check_eq!(order(&fixture, sell_id).for_sale, 1); // 2 core sold, 1 remaining
    check_eq!(fixture.get_balance(buyer.id, core_id), 2); // buyer got 2 core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999979); // paid 21 test
    check_eq!(fixture.get_balance(seller.id, core_id), 99999997);
    check_eq!(fixture.get_balance(seller.id, test_id), 21); // seller got 21 test

    fixture.generate_block();
    fixture.set_expiration();

    let buy_id = sell!(fixture, buyer.id, amount(&fixture, test_id, 25), core(2))
        .expect("the buy order has a remainder");

    fixture.generate_block();

    check!(!order_exists(&fixture, sell_id)); // sell order is filled
    check_eq!(order(&fixture, buy_id).for_sale, 15); // 10 test sold, 15 remaining
    check_eq!(fixture.get_balance(buyer.id, core_id), 3); // buyer got 1 more core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999954);
    check_eq!(fixture.get_balance(seller.id, core_id), 99999997);
    check_eq!(fixture.get_balance(seller.id, test_id), 31); // 10 more, 31 in total
}

/// `market_rounding_tests/limit_limit_rounding_test2`.
#[test]
fn limit_limit_rounding_test2() {
    let mut fixture = fixture_for("limit_limit_rounding_test2", "market_rounding_tests");
    advance(&mut fixture, hardfork_555_time());
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, seller, buyer);
    let test_id = fixture.create_user_issued_asset("UIATEST").unwrap();
    let core_id = AssetId::default();

    fixture
        .transfer(AccountId::default(), seller.id, core(100000000))
        .unwrap();
    fixture
        .issue_uia(buyer.id, amount(&fixture, test_id, 10000000))
        .unwrap();

    check_eq!(fixture.get_balance(buyer.id, core_id), 0);
    check_eq!(fixture.get_balance(buyer.id, test_id), 10000000);
    check_eq!(fixture.get_balance(seller.id, test_id), 0);
    check_eq!(fixture.get_balance(seller.id, core_id), 100000000);

    // Buyer buys 17 core with 3 test, price 3/17 = 0.176 test per core.
    let tmp_buy_id = sell!(fixture, buyer.id, amount(&fixture, test_id, 3), core(17))
        .expect("the buy order is not matched yet");
    // Seller sells 33 core for 5 test, price 5/33 = 0.1515 test per core.
    let sell_id = sell!(fixture, seller.id, core(33), amount(&fixture, test_id, 5))
        .expect("the sell order is not matched yet");

    check!(!order_exists(&fixture, tmp_buy_id)); // buy order is filled
    check_eq!(order(&fixture, sell_id).for_sale, 16); // 17 core sold, 16 remaining
    check_eq!(fixture.get_balance(seller.id, core_id), 99999967);
    check_eq!(fixture.get_balance(seller.id, test_id), 3); // seller got 3 test
    check_eq!(fixture.get_balance(buyer.id, core_id), 17); // buyer got 17 core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999997); // buyer paid 3 test

    fixture.generate_block();
    fixture.set_expiration();

    // Buyer buys 15 core with 3 test, price 3/15 = 0.2 test per core. Even
    // 15 < 16, since it is the taker the maker's price is checked first, and
    // then the buy order turns out to be bigger.
    let buy_id = sell!(fixture, buyer.id, amount(&fixture, test_id, 3), core(15))
        .expect("the buy order has a remainder");

    fixture.generate_block();

    check!(!order_exists(&fixture, sell_id)); // sell order is filled
    check_eq!(order(&fixture, buy_id).for_sale, 1); // 2 test sold, 1 remaining
    check_eq!(fixture.get_balance(seller.id, core_id), 99999967);
    check_eq!(fixture.get_balance(seller.id, test_id), 5); // 2 more, 5 in total
    check_eq!(fixture.get_balance(buyer.id, core_id), 33); // buyer got 16 more core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999994);
}

/// `market_rounding_tests/limit_limit_rounding_test2_after_hf_342`.
#[test]
fn limit_limit_rounding_test2_after_hf_342() {
    let mut fixture = fixture_for(
        "limit_limit_rounding_test2_after_hf_342",
        "market_rounding_tests",
    );
    advance_to_hardfork(&mut fixture, hardfork_core_342_time());

    actors!(fixture, seller, buyer);
    let test_id = fixture.create_user_issued_asset("UIATEST").unwrap();
    let core_id = AssetId::default();

    fixture
        .transfer(AccountId::default(), seller.id, core(100000000))
        .unwrap();
    fixture
        .issue_uia(buyer.id, amount(&fixture, test_id, 10000000))
        .unwrap();

    check_eq!(fixture.get_balance(buyer.id, core_id), 0);
    check_eq!(fixture.get_balance(buyer.id, test_id), 10000000);
    check_eq!(fixture.get_balance(seller.id, test_id), 0);
    check_eq!(fixture.get_balance(seller.id, core_id), 100000000);

    let tmp_buy_id = sell!(fixture, buyer.id, amount(&fixture, test_id, 3), core(17))
        .expect("the buy order is not matched yet");
    let sell_id = sell!(fixture, seller.id, core(33), amount(&fixture, test_id, 5))
        .expect("the sell order is not matched yet");

    check!(!order_exists(&fixture, tmp_buy_id)); // buy order is filled
    check_eq!(order(&fixture, sell_id).for_sale, 16); // 17 core sold, 16 remaining
    check_eq!(fixture.get_balance(seller.id, core_id), 99999967);
    check_eq!(fixture.get_balance(seller.id, test_id), 3); // seller got 3 test
    check_eq!(fixture.get_balance(buyer.id, core_id), 17); // buyer got 17 core
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999997); // buyer paid 3 test

    fixture.generate_block();
    fixture.set_expiration();

    let buy_id = sell!(fixture, buyer.id, amount(&fixture, test_id, 3), core(15))
        .expect("the buy order has a remainder");

    fixture.generate_block();

    check!(!order_exists(&fixture, sell_id)); // sell order is filled
    check_eq!(order(&fixture, buy_id).for_sale, 1); // 2 test sold, 1 remaining
    check_eq!(fixture.get_balance(buyer.id, core_id), 31); // 14 more core at 0.1515
    check_eq!(fixture.get_balance(buyer.id, test_id), 9999994);
    check_eq!(fixture.get_balance(seller.id, core_id), 99999967 + 16 - 14); // refunded 2
    check_eq!(fixture.get_balance(seller.id, test_id), 5); // 2 more test
}

/// The opening of the bitasset cases: advance to `hardfork` (or HF 555), then
/// build the market.
fn start_bitasset_case(
    fixture: &mut DatabaseFixture,
    hardfork: Option<TimePointSec>,
) -> MarketSetup {
    match hardfork {
        Some(hardfork) => advance_to_hardfork(fixture, hardfork),
        None => {
            advance(fixture, hardfork_555_time());
            fixture.generate_block();
            fixture.set_expiration();
        }
    }
    market_setup(fixture)
}

/// `market_rounding_tests/issue_132_limit_and_call_test1`: matching a limit
/// order with a call order, the something-for-nothing bug of issue #132.
#[test]
fn issue_132_limit_and_call_test1() {
    let mut fixture = fixture_for("issue_132_limit_and_call_test1", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    // Start out with 200% collateral, call price is 10/175 CORE/USD.
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 10), core(1))
        .unwrap();
    let call_id = call1.get_id();
    // Another position with 310% collateral.
    let call2 = borrow!(fixture,
        m.borrower2.id,
        amount(&fixture, m.bitusd, 100000),
        core(15500),
    )
    .unwrap();
    // Yet another position with 350% collateral.
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 10))
        .unwrap();
    fixture
        .transfer(m.borrower2.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 10);
    check_eq!(call(&fixture, call_id).collateral, 1);
    check_eq!(call(&fixture, call2.get_id()).debt, 100000);
    check_eq!(call(&fixture, call2.get_id()).collateral, 15500);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 200010);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    // Adjust the price feed to get the call order into margin-call territory.
    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    // This would match with the call at price 11 USD / 1 CORE, but the call
    // only owes 10 USD, so the seller pays 10 USD and gets nothing. The
    // remaining 1 USD is too little to get any CORE, so the limit order is
    // cancelled.
    check!(sell!(fixture, m.seller.id, amount(&fixture, m.bitusd, 11), core(1)).is_none());
    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 200000); // paid 10 USD
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0); // got nothing
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000);

    fixture.generate_block();
}

/// `market_rounding_tests/issue_132_limit_and_call_test2`: the limit order is
/// the taker.
#[test]
fn issue_132_limit_and_call_test2() {
    let mut fixture = fixture_for("issue_132_limit_and_call_test2", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 10), core(1))
        .unwrap();
    let call_id = call1.get_id();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 10))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 10);
    check_eq!(call(&fixture, call_id).collateral, 1);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    // The seller pays 33 USD but the call only owes 10 USD; the remaining USD
    // is left in the order on the market.
    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order has a remainder");
    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0); // got nothing
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 10);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000);

    fixture.generate_block();
}

/// `market_rounding_tests/issue_132_limit_and_call_test3`: the limit order is
/// the maker.
#[test]
fn issue_132_limit_and_call_test3() {
    let mut fixture = fixture_for("issue_132_limit_and_call_test3", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 10), core(1))
        .unwrap();
    let call_id = call1.get_id();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 10))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 10);
    check_eq!(call(&fixture, call_id).collateral, 1);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    // Create a limit order which is matched later.
    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order is not matched yet");
    check_eq!(order(&fixture, sell_id).for_sale, 33);
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);

    fixture.generate_block();

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 10);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000);

    fixture.generate_block();
}

/// `market_rounding_tests/issue_132_limit_and_call_test1_after_hardfork`.
#[test]
fn issue_132_limit_and_call_test1_after_hardfork() {
    let mut fixture = fixture_for(
        "issue_132_limit_and_call_test1_after_hardfork",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_184_time()));
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 10), core(1))
        .unwrap();
    let call_id = call1.get_id();
    let call2 = borrow!(fixture,
        m.borrower2.id,
        amount(&fixture, m.bitusd, 100000),
        core(15500),
    )
    .unwrap();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 10))
        .unwrap();
    fixture
        .transfer(m.borrower2.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 10);
    check_eq!(call(&fixture, call_id).collateral, 1);
    check_eq!(call(&fixture, call2.get_id()).debt, 100000);
    check_eq!(call(&fixture, call2.get_id()).collateral, 15500);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 200010);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    // The call pays off all its debt, so it pays 1 CORE from collateral.
    check!(sell!(fixture, m.seller.id, amount(&fixture, m.bitusd, 11), core(1)).is_none());
    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 200000); // paid 10 USD
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1); // got 1 CORE
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    fixture.generate_block();
}

/// `market_rounding_tests/issue_132_limit_and_call_test2_after_hardfork`.
#[test]
fn issue_132_limit_and_call_test2_after_hardfork() {
    let mut fixture = fixture_for(
        "issue_132_limit_and_call_test2_after_hardfork",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_184_time()));
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 10), core(1))
        .unwrap();
    let call_id = call1.get_id();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 10))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 10);
    check_eq!(call(&fixture, call_id).collateral, 1);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order has a remainder");
    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1); // got 1 CORE
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 10);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    fixture.generate_block();
}

/// `market_rounding_tests/issue_132_limit_and_call_test3_after_hardfork`.
#[test]
fn issue_132_limit_and_call_test3_after_hardfork() {
    let mut fixture = fixture_for(
        "issue_132_limit_and_call_test3_after_hardfork",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_184_time()));
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 10), core(1))
        .unwrap();
    let call_id = call1.get_id();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 10))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 10);
    check_eq!(call(&fixture, call_id).collateral, 1);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order is not matched yet");
    check_eq!(order(&fixture, sell_id).for_sale, 33);
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);

    fixture.generate_block();

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100010 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1); // got 1 CORE
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 10);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    fixture.generate_block();
}

/// `market_rounding_tests/limit_call_rounding_test1`.
#[test]
fn limit_call_rounding_test1() {
    let mut fixture = fixture_for("limit_call_rounding_test1", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 20), core(2))
        .unwrap();
    let call_id = call1.get_id();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 20))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 20);
    check_eq!(call(&fixture, call_id).collateral, 2);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    // The call only owes 20 USD, so the seller pays the whole 20 USD and gets
    // 1 CORE.
    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order has a remainder");
    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1);
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 20);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    fixture.generate_block();
}

/// `market_rounding_tests/limit_call_rounding_test1_after_hf_342`.
#[test]
fn limit_call_rounding_test1_after_hf_342() {
    let mut fixture = fixture_for(
        "limit_call_rounding_test1_after_hf_342",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_342_time()));
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 20), core(2))
        .unwrap();
    let call_id = call1.get_id();
    let call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 20))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 20);
    check_eq!(call(&fixture, call_id).collateral, 2);
    check_eq!(call(&fixture, call3.get_id()).debt, 100000);
    check_eq!(call(&fixture, call3.get_id()).collateral, 17500);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order has a remainder");
    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 2);
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 20);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    fixture.generate_block();
}

/// `market_rounding_tests/limit_call_rounding_test2`.
#[test]
fn limit_call_rounding_test2() {
    let mut fixture = fixture_for("limit_call_rounding_test2", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 20), core(2))
        .unwrap();
    let call_id = call1.get_id();
    let _call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 20))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 20);
    check_eq!(call(&fixture, call_id).collateral, 2);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    // Matches at the limit order's price 15 USD / 1 CORE.
    check!(sell!(fixture, m.seller.id, amount(&fixture, m.bitusd, 15), core(1)).is_none());
    check!(call_exists(&fixture, call_id)); // the first call order is not filled
    check_eq!(call(&fixture, call_id).debt, 20 - 15); // paid 15 USD
    check_eq!(call(&fixture, call_id).collateral, 2 - 1); // got 1 CORE
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 15);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1); // got 1 CORE
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    fixture.generate_block();
}

/// `market_rounding_tests/limit_call_rounding_test2_after_hf_342`.
#[test]
fn limit_call_rounding_test2_after_hf_342() {
    let mut fixture = fixture_for(
        "limit_call_rounding_test2_after_hf_342",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_342_time()));
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 20), core(2))
        .unwrap();
    let call_id = call1.get_id();
    let _call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 20))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 20);
    check_eq!(call(&fixture, call_id).collateral, 2);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(sell!(fixture, m.seller.id, amount(&fixture, m.bitusd, 15), core(1)).is_none());
    check!(call_exists(&fixture, call_id)); // the first call order is not filled
    check_eq!(call(&fixture, call_id).debt, 20 - 11); // paid 11 USD
    check_eq!(call(&fixture, call_id).collateral, 2 - 1); // got 1 CORE
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 11);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1); // got 1 CORE
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    fixture.generate_block();
}

/// `market_rounding_tests/call_limit_rounding_test1`.
#[test]
fn call_limit_rounding_test1() {
    let mut fixture = fixture_for("call_limit_rounding_test1", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 20), core(2))
        .unwrap();
    let call_id = call1.get_id();
    let _call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 20))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 20);
    check_eq!(call(&fixture, call_id).collateral, 2);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    // Create a limit order which is matched later.
    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order is not matched yet");
    check_eq!(order(&fixture, sell_id).for_sale, 33);
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);

    fixture.generate_block();

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1);
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 20);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 1);

    fixture.generate_block();
}

/// `market_rounding_tests/call_limit_rounding_test1_after_hf_342`.
#[test]
fn call_limit_rounding_test1_after_hf_342() {
    let mut fixture = fixture_for(
        "call_limit_rounding_test1_after_hf_342",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_342_time()));
    let core_id = m.core_id;

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 20), core(2))
        .unwrap();
    let call_id = call1.get_id();
    let _call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 20))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, m.seller.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 20);
    check_eq!(call(&fixture, call_id).collateral, 2);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 33),
        core(3),
    )
    .expect("the sell order is not matched yet");
    check_eq!(order(&fixture, sell_id).for_sale, 33);
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);

    fixture.generate_block();

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(!call_exists(&fixture, call_id)); // the first call order is filled
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 100020 - 33);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 2);
    check_eq!(order(&fixture, sell_id).for_sale, 33 - 20);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 2);

    fixture.generate_block();
}

/// `market_rounding_tests/call_limit_rounding_test2`.
#[test]
fn call_limit_rounding_test2() {
    let mut fixture = fixture_for("call_limit_rounding_test2", "market_rounding_tests");
    let m = start_bitasset_case(&mut fixture, None);
    let core_id = m.core_id;
    actor!(fixture, seller2);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 50), core(5))
        .unwrap();
    let call_id = call1.get_id();
    let _call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 50))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, seller2.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 50);
    check_eq!(call(&fixture, call_id).collateral, 5);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 50);
    check_eq!(fixture.get_balance(seller2.id, m.bitusd), 100000);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 5);

    // Create a buy order which is matched.
    let buy_id = sell!(fixture, m.buyer.id, core(1), amount(&fixture, m.bitusd, 10))
        .expect("the buy order is not matched yet");
    check_eq!(order(&fixture, buy_id).for_sale, 1);
    check_eq!(fixture.get_balance(m.buyer.id, core_id), 1000000 - 1);
    check_eq!(fixture.get_balance(m.buyer.id, m.bitusd), 0);

    // Create a limit order to fill the buy order; the remainder is matched
    // later.
    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 31),
        core(2),
    )
    .expect("the sell order has a remainder");
    check!(!order_exists(&fixture, buy_id)); // the buy order is filled
    check_eq!(fixture.get_balance(m.buyer.id, core_id), 1000000 - 1);
    check_eq!(fixture.get_balance(m.buyer.id, m.bitusd), 10); // buyer got 10 USD
    check_eq!(order(&fixture, sell_id).for_sale, 21); // 21 remaining
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 50 - 31);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1); // seller got 1 core

    // Create another limit order which is matched later.
    let sell_id2 = sell!(fixture,
        seller2.id,
        amount(&fixture, m.bitusd, 14),
        core(1),
    )
    .expect("the sell order is not matched yet");
    check_eq!(order(&fixture, sell_id2).for_sale, 14);
    check_eq!(fixture.get_balance(seller2.id, m.bitusd), 100000 - 14);
    check_eq!(fixture.get_balance(seller2.id, core_id), 0);

    fixture.generate_block();

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(!order_exists(&fixture, sell_id)); // the sell order is filled
    check!(!order_exists(&fixture, sell_id2)); // the other sell order is filled
    check!(call_exists(&fixture, call_id)); // the first call order is not filled
    check_eq!(call(&fixture, call_id).debt, 50 - 14 - 21); // paid 14 and 21 USD
    check_eq!(call(&fixture, call_id).collateral, 5 - 1 - 1); // got 1 and 1 CORE
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 50 - 31);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1 + 1);
    check_eq!(fixture.get_balance(seller2.id, m.bitusd), 100000 - 14);
    check_eq!(fixture.get_balance(seller2.id, core_id), 1);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 5);

    fixture.generate_block();
}

/// `market_rounding_tests/call_limit_rounding_test2_after_hf_342`.
#[test]
fn call_limit_rounding_test2_after_hf_342() {
    let mut fixture = fixture_for(
        "call_limit_rounding_test2_after_hf_342",
        "market_rounding_tests",
    );
    let m = start_bitasset_case(&mut fixture, Some(hardfork_core_342_time()));
    let core_id = m.core_id;
    actor!(fixture, seller2);

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        100,
        5,
    );
    let call1 = borrow!(fixture, m.borrower.id, amount(&fixture, m.bitusd, 50), core(5))
        .unwrap();
    let call_id = call1.get_id();
    let _call3 = borrow!(fixture,
        m.borrower3.id,
        amount(&fixture, m.bitusd, 100000),
        core(17500),
    )
    .unwrap();
    fixture
        .transfer(m.borrower.id, m.seller.id, amount(&fixture, m.bitusd, 50))
        .unwrap();
    fixture
        .transfer(m.borrower3.id, seller2.id, amount(&fixture, m.bitusd, 100000))
        .unwrap();

    check_eq!(call(&fixture, call_id).debt, 50);
    check_eq!(call(&fixture, call_id).collateral, 5);

    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 50);
    check_eq!(fixture.get_balance(seller2.id, m.bitusd), 100000);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 0);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 5);

    let buy_id = sell!(fixture, m.buyer.id, core(1), amount(&fixture, m.bitusd, 10))
        .expect("the buy order is not matched yet");
    check_eq!(order(&fixture, buy_id).for_sale, 1);
    check_eq!(fixture.get_balance(m.buyer.id, core_id), 1000000 - 1);
    check_eq!(fixture.get_balance(m.buyer.id, m.bitusd), 0);

    let sell_id = sell!(fixture,
        m.seller.id,
        amount(&fixture, m.bitusd, 31),
        core(2),
    )
    .expect("the sell order has a remainder");
    check!(!order_exists(&fixture, buy_id)); // the buy order is filled
    check_eq!(fixture.get_balance(m.buyer.id, core_id), 1000000 - 1);
    check_eq!(fixture.get_balance(m.buyer.id, m.bitusd), 10); // buyer got 10 USD
    check_eq!(order(&fixture, sell_id).for_sale, 21); // 21 remaining
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 50 - 31);
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1);

    let sell_id2 = sell!(fixture,
        seller2.id,
        amount(&fixture, m.bitusd, 14),
        core(1),
    )
    .expect("the sell order is not matched yet");
    check_eq!(order(&fixture, sell_id2).for_sale, 14);
    check_eq!(fixture.get_balance(seller2.id, m.bitusd), 100000 - 14);
    check_eq!(fixture.get_balance(seller2.id, core_id), 0);

    fixture.generate_block();

    publish_market_feed(
        &mut fixture,
        m.bitusd,
        m.feedproducer.id,
        120,
        10,
    );

    check!(!order_exists(&fixture, sell_id)); // the sell order is filled
    check!(!order_exists(&fixture, sell_id2)); // the other sell order is filled
    check!(call_exists(&fixture, call_id)); // the first call order is not filled
    check_eq!(call(&fixture, call_id).debt, 50 - 14 - 16); // paid 14 and 16 USD
    check_eq!(call(&fixture, call_id).collateral, 5 - 1 - 1); // got 1 and 1 CORE
    check_eq!(fixture.get_balance(m.seller.id, m.bitusd), 50 - 31 + (21 - 16)); // refunded 5
    check_eq!(fixture.get_balance(m.seller.id, core_id), 1 + 1);
    check_eq!(fixture.get_balance(seller2.id, m.bitusd), 100000 - 14);
    check_eq!(fixture.get_balance(seller2.id, core_id), 1);
    check_eq!(fixture.get_balance(m.borrower.id, m.bitusd), 0);
    check_eq!(fixture.get_balance(m.borrower.id, core_id), 1000000 - 5);

    fixture.generate_block();
}
